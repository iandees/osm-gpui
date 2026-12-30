//! Modal dialog to search vendored iD tagging schema presets and apply one to
//! the selected features, deliberately changing their type.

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
use crate::feature_filters::{FeatureFilterSet, FilterRole};
use crate::preset_recents::{self, Section};
use crate::presets::{AreaKeys, Geometry, Preset};
use crate::tr;
use crate::ui::modal;
use crate::ui::picker_list::{PickerEntry, PickerList};
use crate::ui::style::hint;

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

/// What the picker knows about the feature being changed, to tell which
/// presets would move it into a hidden Map Features filter. Given only while
/// a filter is hidden.
#[derive(Debug, Clone)]
pub struct HiddenTypes {
    /// The filters in use.
    pub filters: std::sync::Arc<FeatureFilterSet>,
    /// Their display names, aligned with `filters.filters()`.
    pub names: Vec<gpui::SharedString>,
    /// How the filters classify the feature (`OsmLayer::filter_role`).
    pub role: FilterRole,
    /// The feature's tags now.
    pub existing: Tags,
}

/// Index into `check.filters` of the hidden filter that switching the
/// feature from `old` (the preset it matches now, if any) to `new` would
/// move it into; `None` when the switch leaves it shown, or in the hidden
/// filter it is in already. Judges the tags the switch leaves on the feature
/// (as `MapViewer::apply_preset` writes them), not the preset's own.
pub fn hidden_filter_after(
    check: &HiddenTypes,
    old: Option<&Preset>,
    new: &Preset,
    area_keys: &AreaKeys,
) -> Option<usize> {
    let closed = matches!(check.role, FilterRole::Way { closed: true, .. });
    let changes =
        crate::presets::preset_switch_changes(old, new, &check.existing, closed, area_keys);
    let after = crate::presets::apply_tag_changes(&check.existing, &changes);
    check
        .filters
        .hidden_by_retag(&check.role, &check.existing, &after)
}

/// Index into `check.filters` of the hidden filter that setting `added` on
/// the feature (over the tags it has, nothing removed: how an NSI brand
/// applies) would move it into; `None` as for [`hidden_filter_after`].
pub fn hidden_filter_after_adding(check: &HiddenTypes, added: &Tags) -> Option<usize> {
    let mut after = check.existing.clone();
    after.extend(added.iter().map(|(k, v)| (k.clone(), v.clone())));
    check
        .filters
        .hidden_by_retag(&check.role, &check.existing, &after)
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
    /// The imported JOSM preset file this preset came from, if any.
    source: Option<String>,
    /// Name of the hidden filter that keeps this row from being chosen.
    blocked: Option<gpui::SharedString>,
}

impl PickerRow {
    fn from_preset(
        p: &Preset,
        catalogue: &Catalogue,
        section: Option<Section>,
        blocked: Option<gpui::SharedString>,
    ) -> Self {
        Self {
            id: p.id.clone(),
            name: catalogue.preset_name(p).to_string(),
            tags: p.tags.clone(),
            geometry: p.geometry.clone(),
            icon: p.icon.clone(),
            section,
            source: p.source.clone(),
            blocked,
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
    /// Each selected feature's candidate geometries; only presets fitting
    /// all of them are offered (see [`crate::presets::fits_all`]).
    required: Vec<Vec<Geometry>>,
    /// Filled while a Map Features filter is hidden: per feature, what is
    /// needed to tell which presets would move it into one, and the preset
    /// it matches now, whose tags a switch strips.
    hidden_types: Vec<(HiddenTypes, Option<&'static Preset>)>,
    /// `blocked_by` per preset id: the answer never changes while the dialog
    /// is open, and every render, key press and Enter asks it for each row.
    blocked_cache:
        std::cell::RefCell<std::collections::HashMap<String, Option<gpui::SharedString>>>,
    list: PickerList,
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
            required: Vec::new(),
            hidden_types: Vec::new(),
            blocked_cache: Default::default(),
            list: PickerList::new(),
            focus_handle,
        }
    }

    /// Offer only presets that fit every one of the selected features.
    pub fn requiring(mut self, required: Vec<Vec<Geometry>>) -> Self {
        self.required = required;
        self
    }

    /// Disable the presets that would move a feature into a hidden Map
    /// Features filter (see [`hidden_filter_after`]). Each check comes with
    /// its feature's candidate geometries.
    pub fn with_hidden_types(mut self, checks: Vec<(HiddenTypes, Vec<Geometry>)>) -> Self {
        let index = crate::presets::preset_index();
        self.hidden_types = checks
            .into_iter()
            .map(|(check, geometries)| {
                let current = geometries
                    .iter()
                    .find_map(|g| index.match_feature(&check.existing, *g));
                (check, current)
            })
            .collect();
        self
    }

    /// Name of the hidden filter that choosing `preset` would move a
    /// feature into, if any.
    fn blocked_by(&self, preset: &Preset) -> Option<gpui::SharedString> {
        if self.hidden_types.is_empty() {
            return None;
        }
        self.blocked_cache
            .borrow_mut()
            .entry(preset.id.clone())
            .or_insert_with(|| {
                self.hidden_types.iter().find_map(|(check, current)| {
                    let filter =
                        hidden_filter_after(check, *current, preset, crate::presets::area_keys())?;
                    Some(check.names.get(filter).cloned().unwrap_or_default())
                })
            })
            .clone()
    }

    /// Whether each of `results` can be picked, in order.
    fn enabled(results: &[PickerRow]) -> Vec<bool> {
        results.iter().map(|row| row.blocked.is_none()).collect()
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
                .filter(|(_, p)| crate::presets::fits_all(p, &self.required))
                .take(MAX_RESULTS)
                .map(|(section, p)| {
                    PickerRow::from_preset(p, &catalogue, Some(section), self.blocked_by(p))
                })
                .collect();
        }
        catalogue
            // Uncapped here: the cap applies to what fits the selection.
            .search_presets(&text, &self.geometries, &suggested, &frequent, usize::MAX)
            .into_iter()
            .filter(|p| crate::presets::fits_all(p, &self.required))
            .take(MAX_RESULTS)
            .map(|p| PickerRow::from_preset(p, &catalogue, None, self.blocked_by(p)))
            .collect()
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        cx.emit(DialogEvent::Cancelled);
    }

    fn submit_selected(&mut self, cx: &mut Context<Self>) {
        let results = self.results(cx);
        let picked = results
            .get(self.list.selected())
            .filter(|row| row.blocked.is_none());
        if let Some(row) = picked {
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
                    let enabled = Self::enabled(&self.results(cx));
                    if self.list.handle_key_over(key, &enabled) {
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

crate::focusable_dialog!(PresetPickerDialog);

impl Render for PresetPickerDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let results = self.results(cx);
        self.list.clamp(results.len());
        // A list that opens (or a query that lands) on a type that cannot be
        // chosen starts on the first one that can.
        self.list.settle(&Self::enabled(&results));

        // Rows without an icon of their own show the first (best)
        // geometry's generic icon.
        let fallback_geometry = self.geometries.first().copied().unwrap_or(Geometry::Point);
        let mut entries: Vec<PickerEntry> = Vec::new();
        for (i, row) in results.iter().enumerate() {
            // A heading (not selectable, not a row) starts each group.
            if row.section.is_some() && (i == 0 || results[i - 1].section != row.section) {
                entries.push(PickerEntry::Heading(match row.section {
                    Some(Section::Suggested) => tr!("dialog.preset_picker.suggested"),
                    Some(Section::Recent) => tr!("dialog.preset_picker.recent"),
                    _ => tr!("dialog.preset_picker.common"),
                }));
            }
            let icon = icon_for_preset(row.icon.as_deref(), fallback_geometry);
            let blocked = row.blocked.is_some();
            // A blocked row names the filter that hides the type on its
            // second line, where the other rows preview their tags; its
            // tooltip has the full sentence.
            let (second_line, tip) = match &row.blocked {
                Some(filter) => (
                    tr!("dialog.preset_picker.hidden_type", filter = filter),
                    Some(tr!("dialog.preset_picker.hidden_type_tip", filter = filter)),
                ),
                None => (
                    match &row.source {
                        Some(source) => {
                            format!("{} · {source}", format_tag_preview(&row.tags)).into()
                        }
                        None => format_tag_preview(&row.tags).into(),
                    },
                    None,
                ),
            };
            let content = div()
                .id(("preset-picker-row", i))
                .debug_selector(move || format!("preset-picker-row-{i}"))
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                // The icon slot is reserved even without an icon so names
                // line up down the list.
                .child(
                    div()
                        .size(gpui::px(ROW_ICON_SIZE))
                        .flex_shrink_0()
                        .when(blocked, |slot| slot.opacity(0.5))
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
                        .child(Label::new(row.name.clone()).when(blocked, |l| l.text_color(muted)))
                        // One line, ellipsised: a wrapping preview makes the
                        // search input collapse.
                        .child(
                            hint(second_line, cx)
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis(),
                        ),
                )
                .when_some(tip, |el, tip| {
                    el.tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                    })
                });
            if blocked {
                entries.push(PickerEntry::disabled_row(content));
                continue;
            }
            let (click_tags, click_geometry, click_id) =
                (row.tags.clone(), row.geometry.clone(), row.id.clone());
            entries.push(PickerEntry::row(
                content,
                cx.listener(move |_this, _ev, _, cx| {
                    cx.emit(DialogEvent::Submitted {
                        tags: click_tags.clone(),
                        geometry: click_geometry.clone(),
                        preset_id: click_id.clone(),
                    });
                }),
            ));
        }
        let list = self.list.render("preset-picker-results", entries, cx);

        // Explicit full widths: without them the input shrinks to its
        // sibling's intrinsic width (e.g. the short "no matches" label).
        let body = v_flex()
            .w_full()
            .gap_3()
            .child(Input::new(&self.query).w_full())
            .child(list);

        let frame = modal::card(
            cx,
            gpui::px(modal::WIDTH_M),
            tr!("dialog.preset_picker.title"),
            body,
        )
        .header_end(
            Button::new("preset-picker-close")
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

    fn way(closed: bool) -> FilterRole {
        FilterRole::Way {
            closed,
            area_relation: None,
        }
    }

    /// A feature in `role` tagged `existing` while the default filters keyed
    /// `hidden` are hidden. The filters are named by their keys.
    fn feature(hidden: &[&str], role: FilterRole, existing: &[(&str, &str)]) -> HiddenTypes {
        let hidden: Vec<String> = hidden.iter().map(|k| k.to_string()).collect();
        let filters = std::sync::Arc::new(FeatureFilterSet::new(&[], &hidden));
        let names = filters
            .filters()
            .iter()
            .map(|f| f.key.clone().into())
            .collect();
        HiddenTypes {
            filters,
            names,
            role,
            existing: tags(existing),
        }
    }

    /// Key of the hidden filter that keeps the bundled preset `new` from
    /// being chosen for a feature matching the bundled preset `old`.
    fn blocked(check: &HiddenTypes, old: Option<&str>, new: &str) -> Option<String> {
        let index = crate::presets::preset_index();
        let preset = |id: &str| index.get(id).unwrap_or_else(|| panic!("no preset {id}"));
        hidden_filter_after(
            check,
            old.map(preset),
            preset(new),
            crate::presets::area_keys(),
        )
        .map(|i| check.names[i].to_string())
    }

    #[test]
    fn a_building_type_is_blocked_while_buildings_are_hidden() {
        let drawn = feature(&["buildings"], way(true), &[]);
        assert_eq!(
            blocked(&drawn, None, "building").as_deref(),
            Some("buildings")
        );
        assert_eq!(
            blocked(&drawn, None, "building/house").as_deref(),
            Some("buildings")
        );
        assert_eq!(blocked(&drawn, None, "leisure/park"), None);
    }

    #[test]
    fn the_tags_left_on_the_feature_are_judged_not_the_presets() {
        // The switch strips the building tag, so the park is all that is
        // left.
        let building = feature(
            &["landuse"],
            way(true),
            &[("building", "yes"), ("name", "X")],
        );
        assert_eq!(
            blocked(&building, Some("building"), "leisure/park").as_deref(),
            Some("landuse")
        );

        // A cafe in a building is still a building as a restaurant...
        let cafe = feature(
            &["landuse"],
            way(true),
            &[("building", "yes"), ("amenity", "cafe")],
        );
        assert_eq!(
            blocked(&cafe, Some("amenity/cafe"), "amenity/restaurant"),
            None
        );
        // ...while a bare outline becomes an area the land use filter takes.
        let drawn = feature(&["landuse"], way(true), &[]);
        assert_eq!(
            blocked(&drawn, None, "amenity/restaurant").as_deref(),
            Some("landuse")
        );
    }

    #[test]
    fn a_type_in_the_filter_the_feature_is_already_in_stays_available() {
        let building = feature(&["buildings"], way(true), &[("building", "yes")]);
        assert_eq!(blocked(&building, Some("building"), "building/house"), None);
        assert_eq!(blocked(&building, Some("building"), "building"), None);
    }

    #[test]
    fn a_brand_is_judged_by_the_tags_it_adds_over_the_features_own() {
        // A bare outline: a brand's building tag puts it among the buildings.
        let drawn = feature(&["buildings"], way(true), &[]);
        let index = |filter: Option<usize>| filter.map(|i| drawn.names[i].to_string());
        assert_eq!(
            index(hidden_filter_after_adding(
                &drawn,
                &tags(&[("building", "retail"), ("brand", "X")])
            ))
            .as_deref(),
            Some("buildings")
        );
        assert_eq!(
            index(hidden_filter_after_adding(
                &drawn,
                &tags(&[("shop", "bakery")])
            )),
            None
        );

        // A feature that is a building already keeps its brands...
        let building = feature(&["buildings"], way(true), &[("building", "yes")]);
        assert_eq!(
            hidden_filter_after_adding(&building, &tags(&[("building", "retail")])),
            None
        );
        // ...and the tags it has stay on it: a shop in a building is still in
        // the buildings filter, though no filter claims the shop.
        assert_eq!(
            hidden_filter_after_adding(&building, &tags(&[("shop", "bakery")])),
            None
        );
    }

    #[test]
    fn a_vertex_is_never_blocked() {
        let vertex = feature(&["points"], FilterRole::Unfiltered, &[]);
        assert_eq!(blocked(&vertex, None, "amenity/bench"), None);
        let lone = feature(&["points"], FilterRole::LoneNode, &[]);
        assert_eq!(
            blocked(&lone, None, "amenity/bench").as_deref(),
            Some("points")
        );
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
