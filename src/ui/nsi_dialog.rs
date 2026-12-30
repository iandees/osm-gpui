//! Modal dialog to search NSI brand presets and apply the matched tags to
//! the single currently-selected feature.

use crate::tags::Tags;
use gpui::{
    prelude::*, App, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyDownEvent, Window,
};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    input::{Input, InputState},
    label::Label,
    v_flex, ActiveTheme as _, IconName, Sizable as _,
};

use crate::catalogue::Catalogue;
use crate::nsi::NsiEntry;
use crate::tr;
use crate::ui::modal;
use crate::ui::picker_list::{PickerEntry, PickerList};
use crate::ui::preset_picker_dialog::{hidden_filter_after_adding, HiddenTypes};
use crate::ui::style::hint;

const MAX_RESULTS: usize = 30;
const PREVIEW_TAG_COUNT: usize = 3;

/// Build the compact tag preview shown in a result row, e.g.
/// "amenity=cafe, brand=Starbucks, name=Starbucks" — up to
/// `PREVIEW_TAG_COUNT` tags, sorted by key for determinism.
pub fn format_tag_preview(entry: &NsiEntry) -> String {
    let mut kv: Vec<(&String, &String)> = entry.tags.iter().collect();
    kv.sort_by(|a, b| a.0.cmp(b.0));
    kv.into_iter()
        .take(PREVIEW_TAG_COUNT)
        .map(|(k, v)| format!("{}={}", k, v))
        .collect::<Vec<_>>()
        .join(", ")
}

pub enum DialogEvent {
    Submitted(Tags),
    Cancelled,
}

pub struct NsiPresetDialog {
    query: Entity<InputState>,
    /// Filled while a Map Features filter is hidden: per selected feature,
    /// what is needed to tell which brands would move it into one.
    hidden_types: Vec<HiddenTypes>,
    list: PickerList,
    focus_handle: FocusHandle,
}

/// A search result and, when choosing it is not allowed, the name of the
/// hidden Map Features filter that stops it.
struct BrandRow {
    entry: NsiEntry,
    blocked: Option<gpui::SharedString>,
}

impl EventEmitter<DialogEvent> for NsiPresetDialog {}

impl NsiPresetDialog {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!("dialog.nsi.search_placeholder"))
        });
        let focus_handle = cx.focus_handle();
        query.update(cx, |state, cx| state.focus(window, cx));
        Self {
            query,
            hidden_types: Vec::new(),
            list: PickerList::new(),
            focus_handle,
        }
    }

    /// Disable the brands whose tags would move a feature into a hidden
    /// Map Features filter (see [`hidden_filter_after_adding`]).
    pub fn with_hidden_types(mut self, checks: Vec<HiddenTypes>) -> Self {
        self.hidden_types = checks;
        self
    }

    /// Search results for the query box, cloned so the dialog doesn't hold
    /// the global index's borrow across renders.
    fn results(&self, cx: &Context<Self>) -> Vec<BrandRow> {
        let text = self.query.read(cx).value().to_string();
        Catalogue::bundled()
            .search_brands(&text, MAX_RESULTS)
            .into_iter()
            .map(|entry| {
                let blocked = self.hidden_types.iter().find_map(|check| {
                    let filter = hidden_filter_after_adding(check, &entry.tags)?;
                    Some(check.names.get(filter).cloned().unwrap_or_default())
                });
                BrandRow { entry, blocked }
            })
            .collect()
    }

    /// Whether each of `results` can be picked, in order.
    fn enabled(results: &[BrandRow]) -> Vec<bool> {
        results.iter().map(|r| r.blocked.is_none()).collect()
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        cx.emit(DialogEvent::Cancelled);
    }

    fn submit_selected(&mut self, cx: &mut Context<Self>) {
        let results = self.results(cx);
        let picked = results
            .get(self.list.selected())
            .filter(|r| r.blocked.is_none());
        if let Some(result) = picked {
            cx.emit(DialogEvent::Submitted(result.entry.tags.clone()));
        }
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        match modal::classify_key(ev) {
            modal::ModalKey::Escape => self.cancel(cx),
            modal::ModalKey::Enter => self.submit_selected(cx),
            modal::ModalKey::Other => {
                let key = ev.keystroke.key.as_str();
                if matches!(key, "up" | "down") {
                    let enabled = Self::enabled(&self.results(cx));
                    if self.list.handle_key_over(key, &enabled) {
                        cx.notify();
                    }
                }
            }
        }
    }
}

impl crate::ui::modal::ModalDialog for NsiPresetDialog {
    fn initial_focus(&self, cx: &App) -> FocusHandle {
        self.query.read(cx).focus_handle(cx)
    }
}

crate::focusable_dialog!(NsiPresetDialog);

impl Render for NsiPresetDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let results = self.results(cx);
        self.list.clamp(results.len());
        self.list.settle(&Self::enabled(&results));

        let list: gpui::AnyElement = if !Catalogue::bundled().brands_loaded() {
            Label::new(tr!("dialog.nsi.downloading"))
                .text_color(muted)
                .into_any_element()
        } else {
            let entries = results
                .iter()
                .map(|BrandRow { entry, blocked }| {
                    let tags = entry.tags.clone();
                    // A blocked brand names the filter that hides it where
                    // the others preview their tags; its tooltip has the
                    // full sentence.
                    let second_line: gpui::SharedString = match blocked {
                        Some(filter) => tr!("dialog.preset_picker.hidden_type", filter = filter),
                        None => format_tag_preview(entry).into(),
                    };
                    let content = v_flex()
                        .id(entry.display_name.clone())
                        .child(
                            Label::new(entry.display_name.clone())
                                .when(blocked.is_some(), |l| l.text_color(muted)),
                        )
                        .child(
                            hint(second_line, cx)
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis(),
                        )
                        .when_some(blocked.clone(), |el, filter| {
                            let tip = tr!("dialog.preset_picker.hidden_type_tip", filter = filter);
                            el.tooltip(move |window, cx| {
                                gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                            })
                        });
                    if blocked.is_some() {
                        return PickerEntry::disabled_row(content);
                    }
                    PickerEntry::row(
                        content,
                        cx.listener(move |_, _ev, _, cx| {
                            cx.emit(DialogEvent::Submitted(tags.clone()))
                        }),
                    )
                })
                .collect();
            self.list.render("nsi-results", entries, cx)
        };

        let body = v_flex()
            .w_full()
            .gap_3()
            .child(Input::new(&self.query).w_full())
            .child(list);

        let frame = modal::card(cx, gpui::px(modal::WIDTH_M), tr!("dialog.nsi.title"), body)
            .header_end(
                Button::new("nsi-close")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Close)
                    .tooltip(tr!("dialog.close"))
                    .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
            )
            .build();

        modal::top_aligned(modal::scrim_dismissing(
            &self.focus_handle,
            cx.listener(Self::on_key_down),
            cx.listener(|this, _, _, cx| this.cancel(cx)),
            frame,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(tags: &[(&str, &str)]) -> NsiEntry {
        NsiEntry {
            display_name: "Test".to_string(),
            tags: tags
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            match_names: vec![],
        }
    }

    #[test]
    fn preview_sorts_by_key_and_caps_at_three() {
        let e = entry(&[
            ("name", "Starbucks"),
            ("amenity", "cafe"),
            ("brand", "Starbucks"),
            ("brand:wikidata", "Q37158"),
        ]);
        assert_eq!(
            format_tag_preview(&e),
            "amenity=cafe, brand=Starbucks, brand:wikidata=Q37158"
        );
    }

    #[test]
    fn preview_empty_tags_is_empty_string() {
        assert_eq!(format_tag_preview(&entry(&[])), "");
    }
}
