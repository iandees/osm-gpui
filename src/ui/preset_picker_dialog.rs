//! Modal dialog to search vendored iD tagging schema presets and apply one to
//! the single selected feature, deliberately changing its type.

use crate::tags::Tags;
use gpui::{
    div, prelude::*, App, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyDownEvent,
    Window,
};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    input::{Input, InputState},
    label::Label,
    v_flex, ActiveTheme as _, IconName, Sizable as _,
};

use crate::catalogue::Catalogue;
use crate::preset_recents::{self, Section};
use crate::presets::{Geometry, Preset};
use crate::tr;
use crate::ui::modal;
use crate::ui::style::muted_text_size;

const MAX_RESULTS: usize = 30;
const PREVIEW_TAG_COUNT: usize = 3;
const ROW_ICON_SIZE: f32 = 20.0;

/// The icon asset for a result row: the preset's own icon, else the generic
/// icon for the geometry being edited.
fn icon_for_preset(icon_name: Option<&str>, geometry: Geometry) -> Option<gpui::SharedString> {
    crate::presets::icon_path_or_fallback(icon_name, geometry)
}

/// The compact tag preview shown in a result row, e.g.
/// "amenity=cafe, cuisine=coffee_shop": up to `PREVIEW_TAG_COUNT` tags,
/// sorted by key. (`nsi_dialog::format_tag_preview` is the `NsiEntry` twin.)
pub fn format_tag_preview(tags: &Tags) -> String {
    let mut kv: Vec<(&String, &String)> = tags.iter().collect();
    kv.sort_by(|a, b| a.0.cmp(b.0));
    kv.into_iter()
        .take(PREVIEW_TAG_COUNT)
        .map(|(k, v)| format!("{}={}", k, v))
        .collect::<Vec<_>>()
        .join(", ")
}

pub enum DialogEvent {
    /// The chosen preset's tags and the geometries it applies to (the
    /// caller needs the latter to keep a closed way's `area=yes` right).
    Submitted {
        tags: Tags,
        geometry: Vec<Geometry>,
        /// The chosen preset's schema id, remembered as a recent use.
        preset_id: String,
    },
    Cancelled,
}

/// One row of the picker: the preset's id, display name, tags, geometries
/// and icon name, plus the group heading it sits under (only in the default
/// list shown before the user types a search).
struct PickerRow {
    id: String,
    name: String,
    tags: Tags,
    geometry: Vec<Geometry>,
    icon: Option<String>,
    section: Option<Section>,
}

impl PickerRow {
    fn from_preset(p: &Preset, catalogue: &Catalogue, section: Option<Section>) -> Self {
        Self {
            id: p.id.clone(),
            name: catalogue.preset_name(p).to_string(),
            tags: p.tags.clone(),
            geometry: p.geometry.clone(),
            icon: p.icon.clone(),
            section,
        }
    }

    fn submitted(&self) -> DialogEvent {
        DialogEvent::Submitted {
            tags: self.tags.clone(),
            geometry: self.geometry.clone(),
            preset_id: self.id.clone(),
        }
    }
}

pub struct PresetPickerDialog {
    query: Entity<InputState>,
    /// Geometries to offer presets for, best first (a closed way gets both
    /// area and line).
    geometries: Vec<Geometry>,
    /// Ids of the presets to offer first, best first: for a vertex, the
    /// ones its parent ways expect (`Catalogue::expected_vertex_ids`).
    suggested: Vec<String>,
    selected_index: usize,
    focus_handle: FocusHandle,
}

impl EventEmitter<DialogEvent> for PresetPickerDialog {}

impl PresetPickerDialog {
    pub fn new(
        geometries: Vec<Geometry>,
        suggested: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!("dialog.preset_picker.search_placeholder"))
        });
        let focus_handle = cx.focus_handle();
        query.update(cx, |state, cx| state.focus(window, cx));
        Self {
            query,
            geometries,
            suggested,
            selected_index: 0,
            focus_handle,
        }
    }

    /// Current search results for whatever's typed in the query box, cloned
    /// out of the global index so the dialog doesn't hold onto a
    /// `&'static Preset` borrow across renders.
    fn results(&self, cx: &Context<Self>) -> Vec<PickerRow> {
        let text = self.query.read(cx).value().to_string();
        let catalogue = Catalogue::bundled();
        let recents = preset_recents::RecentsStore::load(&preset_recents::SettingsRecents);
        let frequent = preset_recents::frequent_ids(&recents.usage, preset_recents::now_secs());
        let suggested = preset_recents::boost_suggested(&self.suggested, &frequent);
        if text.trim().is_empty() {
            // Before any search: suggestions, frequent and recent presets,
            // then common presets.
            return catalogue
                .default_presets(&suggested, &frequent, &recents.ids, &self.geometries)
                .into_iter()
                .take(MAX_RESULTS)
                .map(|(section, p)| PickerRow::from_preset(p, &catalogue, Some(section)))
                .collect();
        }
        catalogue
            .search_presets(&text, &self.geometries, &suggested, &frequent, MAX_RESULTS)
            .into_iter()
            .map(|p| PickerRow::from_preset(p, &catalogue, None))
            .collect()
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        cx.emit(DialogEvent::Cancelled);
    }

    fn submit_selected(&mut self, cx: &mut Context<Self>) {
        let results = self.results(cx);
        if let Some(row) = results.get(self.selected_index) {
            cx.emit(row.submitted());
        }
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        match modal::classify_key(ev) {
            modal::ModalKey::Escape => self.cancel(cx),
            modal::ModalKey::Enter => self.submit_selected(cx),
            modal::ModalKey::Other => {
                let key = ev.keystroke.key.as_str();
                if matches!(key, "up" | "down") {
                    let count = self.results(cx).len();
                    if let Some(i) = modal::move_selection(self.selected_index, count, key) {
                        self.selected_index = i;
                        cx.notify();
                    }
                }
            }
        }
    }
}

impl crate::ui::modal::ModalDialog for PresetPickerDialog {
    fn initial_focus(&self, cx: &App) -> FocusHandle {
        self.query.read(cx).focus_handle(cx)
    }
}

impl Focusable for PresetPickerDialog {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for PresetPickerDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let results = self.results(cx);
        self.selected_index = if results.is_empty() {
            0
        } else {
            self.selected_index.min(results.len() - 1)
        };

        let list: gpui::AnyElement = if results.is_empty() {
            Label::new(tr!("dialog.no_matches"))
                .text_color(muted)
                .into_any_element()
        } else {
            let selected_index = self.selected_index;
            // Rows without an icon of their own show the first (best)
            // geometry's generic icon.
            let fallback_geometry = self.geometries.first().copied().unwrap_or(Geometry::Point);
            div()
                .id("preset-picker-results")
                .flex()
                .flex_col()
                .h(gpui::px(240.0))
                .overflow_y_scroll()
                .children(results.iter().enumerate().flat_map(|(i, row)| {
                    let mut items: Vec<gpui::AnyElement> = Vec::new();
                    // A heading (not selectable, not a row) starts each group.
                    if row.section.is_some() && (i == 0 || results[i - 1].section != row.section) {
                        let label = match row.section {
                            Some(Section::Suggested) => tr!("dialog.preset_picker.suggested"),
                            Some(Section::Recent) => tr!("dialog.preset_picker.recent"),
                            _ => tr!("dialog.preset_picker.common"),
                        };
                        items.push(
                            div()
                                .id(("preset-picker-heading", i))
                                .px_2()
                                .pt_2()
                                .pb_1()
                                .child(
                                    Label::new(label)
                                        .text_size(muted_text_size())
                                        .text_color(muted)
                                        .font_weight(gpui::FontWeight::BOLD),
                                )
                                .into_any_element(),
                        );
                    }
                    items.push({
                        let name = &row.name;
                        let tags = &row.tags;
                        let is_selected = i == selected_index;
                        let icon = icon_for_preset(row.icon.as_deref(), fallback_geometry);
                        let (click_tags, click_geometry, click_id) =
                            (row.tags.clone(), row.geometry.clone(), row.id.clone());
                        div()
                            .id(("preset-picker-result", i))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .px_2()
                            .py_1()
                            .cursor_pointer()
                            .when(is_selected, |el| el.bg(cx.theme().accent))
                            .hover(|el| el.bg(cx.theme().accent))
                            // The icon slot is reserved even without an
                            // icon so names line up down the list.
                            .child(
                                div()
                                    .size(gpui::px(ROW_ICON_SIZE))
                                    .flex_shrink_0()
                                    .children(icon.map(|path| {
                                        crate::presets::icon_element(
                                            path,
                                            ROW_ICON_SIZE,
                                            cx.theme().foreground,
                                            cx.theme().is_dark(),
                                        )
                                    })),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w(gpui::px(0.))
                                    .overflow_hidden()
                                    .child(Label::new(name.clone()))
                                    // One line, ellipsised: a wrapping preview
                                    // makes the search input collapse.
                                    .child(
                                        div()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .text_size(muted_text_size())
                                            .text_color(muted)
                                            .child(format_tag_preview(tags)),
                                    ),
                            )
                            .on_mouse_down(
                                gpui::MouseButton::Left,
                                cx.listener(move |_this, _ev, _, cx| {
                                    cx.emit(DialogEvent::Submitted {
                                        tags: click_tags.clone(),
                                        geometry: click_geometry.clone(),
                                        preset_id: click_id.clone(),
                                    });
                                }),
                            )
                            .into_any_element()
                    });
                    items
                }))
                .into_any_element()
        };

        // Explicit full widths: without them the input shrinks to its
        // sibling's intrinsic width (e.g. the short "no matches" label).
        let body = v_flex()
            .w_full()
            .gap_3()
            .child(Input::new(&self.query).w_full())
            .child(list);

        let frame = modal::card(cx, gpui::px(420.0), tr!("dialog.preset_picker.title"), body)
            .header_end(
                Button::new("preset-picker-close")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Close)
                    .tooltip(tr!("dialog.preset_picker.close"))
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

    fn tags(pairs: &[(&str, &str)]) -> Tags {
        Tags::from(pairs)
    }

    #[test]
    fn preview_sorts_by_key_and_caps_at_three() {
        let t = tags(&[
            ("name", "Starbucks"),
            ("amenity", "cafe"),
            ("brand", "Starbucks"),
            ("brand:wikidata", "Q37158"),
        ]);
        assert_eq!(
            format_tag_preview(&t),
            "amenity=cafe, brand=Starbucks, brand:wikidata=Q37158"
        );
    }

    #[test]
    fn preview_empty_tags_is_empty_string() {
        assert_eq!(format_tag_preview(&tags(&[])), "");
    }

    #[gpui::test]
    fn clicking_outside_the_card_cancels_but_clicking_inside_does_not(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{point, px, size, AvailableSpace, Entity, VisualTestContext};
        use std::cell::Cell;
        use std::rc::Rc;

        cx.update(gpui_component::init);
        let window = cx.add_window(|window, cx| {
            let dialog = cx.new(|cx| PresetPickerDialog::new(vec![], vec![], window, cx));
            gpui_component::Root::new(dialog, window, cx)
        });
        let vcx = &mut VisualTestContext::from_window(window.into(), cx);
        let root = window.root(vcx).unwrap();
        let dialog: Entity<PresetPickerDialog> = root
            .read_with(vcx, |root, _| root.view().clone())
            .downcast()
            .unwrap();
        let cancelled = Rc::new(Cell::new(0));
        let seen = cancelled.clone();
        let _sub = vcx.update(|_, cx| {
            cx.subscribe(&dialog, move |_, event: &DialogEvent, _| {
                if matches!(event, DialogEvent::Cancelled) {
                    seen.set(seen.get() + 1);
                }
            })
        });
        vcx.draw(
            point(px(0.0), px(0.0)),
            size(
                AvailableSpace::Definite(px(1200.0)),
                AvailableSpace::Definite(px(800.0)),
            ),
            |_, _| gpui::AnyView::from(root.clone()),
        );

        // The card is centred horizontally, its top edge 96px down (see
        // `modal::top_aligned`).
        let on_card = vcx.update(|window, _| point(window.viewport_size().width / 2.0, px(140.0)));
        vcx.simulate_click(on_card, gpui::Modifiers::none());
        assert_eq!(cancelled.get(), 0, "a click on the card keeps it open");
        vcx.simulate_click(point(px(10.0), px(10.0)), gpui::Modifiers::none());
        assert_eq!(cancelled.get(), 1, "a click on the scrim closes it");
    }
}
