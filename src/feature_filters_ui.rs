//! The app side of feature filters (see `osm_gpui::feature_filters`): the
//! Map Features section of the side panel, which hides and shows groups of
//! features, and keeping the choice in settings.

use std::sync::Arc;

use gpui::{div, prelude::*, px, Context, MouseDownEvent, Window};
use gpui_component::{menu::ContextMenuExt, ActiveTheme, Icon, IconName, Sizable};
use schemars::JsonSchema;
use serde::Deserialize;

use osm_gpui::feature_filters::{
    CustomFilterDef, FeatureFilter, FeatureFilterSet, FilterOrigin, FilterSettings,
};
use osm_gpui::layers::MapLayer as _;
use osm_gpui::settings_store;
use osm_gpui::ui::date_range_dialog::{DateRangeDialog, DialogEvent as DateRangeEvent};
use osm_gpui::ui::feature_filter_dialog::{DialogEvent, DialogMode, FeatureFilterDialog};
use osm_gpui::ui::style::{hint, interactive_row, muted_text_size, remove_button};
use osm_gpui::{i18n, tr, tr_count};

use crate::MapViewer;

/// Map Features row menu: hide or show the filter `key`.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, gpui::Action)]
#[action(namespace = feature_filters)]
#[serde(deny_unknown_fields)]
pub(crate) struct ToggleFeatureFilter {
    pub(crate) key: String,
}

/// Map Features row menu: show only the filter `key`, hiding every other one.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, gpui::Action)]
#[action(namespace = feature_filters)]
#[serde(deny_unknown_fields)]
pub(crate) struct HideOtherFeatureFilters {
    pub(crate) key: String,
}

/// Map Features row menu: change the filter `key`'s name or selectors.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, gpui::Action)]
#[action(namespace = feature_filters)]
#[serde(deny_unknown_fields)]
pub(crate) struct EditFeatureFilter {
    pub(crate) key: String,
}

/// Map Features row menu: take the filter `key` off the list.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, gpui::Action)]
#[action(namespace = feature_filters)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemoveFeatureFilter {
    pub(crate) key: String,
}

/// Map Features row menu: give the built-in filter `key` its shipped
/// selectors back.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, gpui::Action)]
#[action(namespace = feature_filters)]
#[serde(deny_unknown_fields)]
pub(crate) struct ResetFeatureFilter {
    pub(crate) key: String,
}

/// The filters the settings ask for.
pub(crate) fn filters_from_settings() -> Arc<FeatureFilterSet> {
    Arc::new(FeatureFilterSet::from_settings(
        &settings_store::snapshot().feature_filters,
    ))
}

/// The right-click menu of a Map Features row.
fn row_menu(
    menu: gpui_component::menu::PopupMenu,
    filter: &FeatureFilter,
) -> gpui_component::menu::PopupMenu {
    let key = filter.key.clone();
    let mut menu = menu.menu(
        if filter.hidden {
            tr!("panel.features.menu.show")
        } else {
            tr!("panel.features.menu.hide")
        },
        Box::new(ToggleFeatureFilter { key: key.clone() }),
    );
    menu = menu.menu(
        tr!("panel.features.menu.hide_all_others"),
        Box::new(HideOtherFeatureFilters { key: key.clone() }),
    );
    // "Others" is whatever no other filter takes: nothing to edit or remove.
    if filter.is_others() {
        return menu;
    }
    menu = menu.separator().menu(
        tr!("panel.features.menu.edit"),
        Box::new(EditFeatureFilter { key: key.clone() }),
    );
    if filter.edited {
        menu = menu.menu(
            tr!("panel.features.menu.reset"),
            Box::new(ResetFeatureFilter { key: key.clone() }),
        );
    }
    menu.separator().menu(
        tr!("panel.features.menu.remove"),
        Box::new(RemoveFeatureFilter { key }),
    )
}

/// The saved date range as the panel shows it ("1850 – 1900", "from 1850",
/// "until 1900"); `None` when there is none.
fn date_range_label() -> Option<String> {
    let s = settings_store::snapshot().feature_filters;
    let (from, to) = (s.date_from.trim(), s.date_to.trim());
    match (from.is_empty(), to.is_empty()) {
        (true, true) => None,
        (false, false) if from == to => Some(from.to_string()),
        (false, false) => Some(format!("{from} – {to}")),
        (false, true) => Some(tr!("panel.features.dates.from", date = from).to_string()),
        (true, false) => Some(tr!("panel.features.dates.until", date = to).to_string()),
    }
}

/// A filter's name as the panel shows it.
fn display_name(filter: &osm_gpui::feature_filters::FeatureFilter) -> String {
    match filter.origin {
        FilterOrigin::Custom(_) => filter.name.clone(),
        FilterOrigin::BuiltIn => {
            i18n::tr_dynamic(&format!("panel.features.filter.{}", filter.key)).to_string()
        }
    }
}

/// The display names of `filters`, aligned with `filters.filters()`.
fn filter_names(filters: &FeatureFilterSet) -> Vec<gpui::SharedString> {
    filters
        .filters()
        .iter()
        .map(|f| display_name(f).into())
        .collect()
}

/// The display name of the hidden filter that switching from `old` to `new`
/// would move `check`'s feature into, if any (see
/// `preset_picker_dialog::hidden_filter_after`).
fn named_hidden_filter(
    check: &osm_gpui::ui::preset_picker_dialog::HiddenTypes,
    old: Option<&osm_gpui::presets::Preset>,
    new: &osm_gpui::presets::Preset,
) -> Option<gpui::SharedString> {
    let filter = osm_gpui::ui::preset_picker_dialog::hidden_filter_after(
        check,
        old,
        new,
        osm_gpui::presets::area_keys(),
    )?;
    Some(check.names.get(filter).cloned().unwrap_or_default())
}

impl MapViewer {
    /// Change the saved filter choices with `f`, then use them everywhere. A
    /// selected feature the filters now hide is deselected.
    fn update_feature_filters(
        &mut self,
        f: impl FnOnce(&mut FilterSettings),
        cx: &mut Context<Self>,
    ) {
        settings_store::update(true, |s| f(&mut s.feature_filters));
        self.apply_feature_filters(cx);
    }

    /// The date filter was turned on or off in Settings (which writes the
    /// store directly): use the filters it now implies. Cheap when nothing
    /// changed; called every frame.
    pub(crate) fn sync_date_filter_setting(&mut self, cx: &mut Context<Self>) {
        let wanted = settings_store::snapshot()
            .feature_filters
            .active_date_range();
        if self.layer_manager.feature_filters().date_range().copied() != wanted {
            self.apply_feature_filters(cx);
        }
    }

    /// Use the filters the settings ask for everywhere. A selected feature
    /// they now hide is deselected.
    fn apply_feature_filters(&mut self, cx: &mut Context<Self>) {
        self.layer_manager
            .set_feature_filters(filters_from_settings());
        let layers = &self.layer_manager;
        self.selected.retain(|f| {
            let Some(osm) = layers.find_layer(f.layer_id).and_then(|l| l.as_osm()) else {
                return true;
            };
            match f.kind {
                osm_gpui::selection::FeatureKind::Way => {
                    !osm.is_way_hidden(osm_gpui::ids::WayId(f.id))
                }
                osm_gpui::selection::FeatureKind::Node => {
                    !osm.is_node_hidden(osm_gpui::ids::NodeId(f.id))
                }
                osm_gpui::selection::FeatureKind::Relation => true,
            }
        });
        cx.notify();
    }

    /// `target` as the feature filters see it, for the Change Feature Type
    /// picker; `None` when no filter is hidden (nothing to grey out) or no OSM
    /// layer holds the feature.
    pub(crate) fn hidden_types_for(
        &self,
        target: &osm_gpui::selection::FeatureRef,
    ) -> Option<osm_gpui::ui::preset_picker_dialog::HiddenTypes> {
        let filters = self.layer_manager.feature_filters().clone();
        if !filters.any_hidden() {
            return None;
        }
        let layer = self.layer_manager.find_layer(target.layer_id)?;
        let role = layer.as_osm()?.filter_role(target)?;
        let existing = layer.as_editable()?.feature_tags(target)?;
        Some(osm_gpui::ui::preset_picker_dialog::HiddenTypes {
            names: filter_names(&filters),
            filters,
            role,
            existing,
        })
    }

    /// Name of the hidden filter that changing `target` to `preset` would
    /// move it into, if any: what the Change Feature Type picker greys a row
    /// out for, asked for a type chosen elsewhere (the command palette).
    pub(crate) fn hidden_filter_for_type(
        &self,
        target: &osm_gpui::selection::FeatureRef,
        preset: &osm_gpui::presets::Preset,
    ) -> Option<gpui::SharedString> {
        let check = self.hidden_types_for(target)?;
        let editable = self
            .layer_manager
            .find_layer(target.layer_id)?
            .as_editable()?;
        // The preset the feature matches now, found as `apply_preset` does.
        let index = osm_gpui::presets::preset_index();
        let old = editable
            .feature_geometry_candidates(target, osm_gpui::presets::area_keys())
            .into_iter()
            .find_map(|g| index.match_feature(&check.existing, g));
        named_hidden_filter(&check, old, preset)
    }

    /// Name of the hidden filter a new point of type `preset` would belong
    /// to, if any.
    pub(crate) fn hidden_filter_for_new_point(
        &self,
        preset: &osm_gpui::presets::Preset,
    ) -> Option<gpui::SharedString> {
        let filters = self.layer_manager.feature_filters().clone();
        if !filters.any_hidden() {
            return None;
        }
        let check = osm_gpui::ui::preset_picker_dialog::HiddenTypes {
            names: filter_names(&filters),
            filters,
            role: osm_gpui::feature_filters::FilterRole::LoneNode,
            existing: osm_gpui::tags::Tags::default(),
        };
        named_hidden_filter(&check, None, preset)
    }

    /// Say so when an edit that is already done put features into a hidden
    /// Map Features filter. `before` holds the tags the edited features had
    /// beforehand; a feature that was in the filter already, or that no
    /// filter hides, is not reported. Unlike the pickers this cannot refuse:
    /// typed and pasted tags are applied as they come, so the status line
    /// tells the user where the feature went.
    pub(crate) fn warn_if_hidden_by_edit(
        &mut self,
        before: &[(osm_gpui::selection::FeatureRef, osm_gpui::tags::Tags)],
    ) {
        let filters = self.layer_manager.feature_filters().clone();
        if !filters.any_hidden() {
            return;
        }
        let mut names: Vec<String> = Vec::new();
        for (feature, was) in before {
            let Some(layer) = self.layer_manager.find_layer(feature.layer_id) else {
                continue;
            };
            let (Some(osm), Some(editable)) = (layer.as_osm(), layer.as_editable()) else {
                continue;
            };
            let (Some(role), Some(now)) =
                (osm.filter_role(feature), editable.feature_tags(feature))
            else {
                continue;
            };
            if let Some(i) = filters.hidden_by_retag(&role, was, &now) {
                let name = display_name(&filters.filters()[i]);
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        if !names.is_empty() {
            self.set_status(tr!("status.hidden_by_edit", filter = names.join(", ")));
        }
    }

    /// Say so on entering Building mode while the filter that holds new
    /// buildings is hidden: what is drawn is not shown once the filters next
    /// change, so the user may draw over buildings they cannot see.
    pub(crate) fn warn_if_buildings_hidden(&mut self) {
        let filters = self.layer_manager.feature_filters().clone();
        if !filters.any_hidden() {
            return;
        }
        let role = osm_gpui::feature_filters::FilterRole::Way {
            closed: true,
            area_relation: None,
        };
        let building = osm_gpui::tags::Tags::from([("building", "yes")]);
        if let Some(i) = filters.hidden_by_retag(&role, &osm_gpui::tags::Tags::new(), &building) {
            let filter = display_name(&filters.filters()[i]);
            self.set_status(tr!("status.building_mode_hidden", filter = filter));
        }
    }

    /// Refuse a feature type that `filter`, hidden in Map Features, would
    /// claim: true, with the status message saying so, when there is one.
    pub(crate) fn refuse_hidden_type(&mut self, filter: Option<gpui::SharedString>) -> bool {
        let Some(filter) = filter else {
            return false;
        };
        self.set_status(tr!("dialog.preset_picker.hidden_type_tip", filter = filter));
        true
    }

    /// Hide the filter `key` if shown, show it if hidden.
    pub(crate) fn toggle_feature_filter(&mut self, key: &str, cx: &mut Context<Self>) {
        let hidden = self
            .layer_manager
            .feature_filters()
            .filters()
            .iter()
            .any(|f| f.key == key && f.hidden);
        self.update_feature_filters(|s| s.set_hidden(key, !hidden), cx);
    }

    /// Show every feature again.
    pub(crate) fn show_all_features(&mut self, cx: &mut Context<Self>) {
        self.update_feature_filters(FilterSettings::show_all, cx);
    }

    /// Show only the filter `key`: hide every other one.
    pub(crate) fn hide_other_feature_filters(&mut self, key: &str, cx: &mut Context<Self>) {
        let all: Vec<String> = self
            .layer_manager
            .feature_filters()
            .filters()
            .iter()
            .map(|f| f.key.clone())
            .collect();
        self.update_feature_filters(|s| s.hide_all_but(&all, key), cx);
    }

    pub(crate) fn on_hide_other_feature_filters(
        &mut self,
        action: &HideOtherFeatureFilters,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hide_other_feature_filters(&action.key, cx);
    }

    /// Save a new custom filter and use it.
    pub(crate) fn add_custom_feature_filter(
        &mut self,
        def: CustomFilterDef,
        cx: &mut Context<Self>,
    ) {
        self.update_feature_filters(|s| s.add_custom(def), cx);
    }

    /// Take the filter `key` off the list (a built-in one can be restored).
    pub(crate) fn remove_feature_filter(&mut self, key: &str, cx: &mut Context<Self>) {
        self.update_feature_filters(|s| s.remove(key), cx);
    }

    /// Use `selector` for the built-in filter `key`.
    pub(crate) fn set_built_in_feature_filter(
        &mut self,
        key: &str,
        selector: &str,
        cx: &mut Context<Self>,
    ) {
        self.update_feature_filters(|s| s.edit_built_in(key, selector), cx);
    }

    /// Bring back the removed built-in filters and undo changes to them.
    pub(crate) fn restore_built_in_feature_filters(&mut self, cx: &mut Context<Self>) {
        self.update_feature_filters(FilterSettings::restore_built_ins, cx);
    }

    pub(crate) fn on_toggle_feature_filter(
        &mut self,
        action: &ToggleFeatureFilter,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_feature_filter(&action.key, cx);
    }

    pub(crate) fn on_remove_feature_filter(
        &mut self,
        action: &RemoveFeatureFilter,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.remove_feature_filter(&action.key, cx);
    }

    pub(crate) fn on_reset_feature_filter(
        &mut self,
        action: &ResetFeatureFilter,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.update_feature_filters(|s| s.reset_built_in(&action.key), cx);
    }

    pub(crate) fn on_edit_feature_filter(
        &mut self,
        action: &EditFeatureFilter,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_feature_filter(&action.key, window, cx);
    }

    /// Open the filter dialog to change the filter `key`.
    pub(crate) fn edit_feature_filter(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let set = self.layer_manager.feature_filters().clone();
        let Some(filter) = set.filters().iter().find(|f| f.key == key) else {
            return;
        };
        if filter.is_others() {
            return;
        }
        let mode = match filter.origin {
            FilterOrigin::Custom(i) => DialogMode::EditCustom(i),
            FilterOrigin::BuiltIn => DialogMode::EditBuiltIn {
                key: filter.key.clone(),
                name: display_name(filter),
            },
        };
        let initial = CustomFilterDef {
            name: filter.name.clone(),
            selector: filter.selector.clone(),
        };
        self.open_feature_filter_dialog_for(mode, Some(initial), window, cx);
    }

    /// Open "Add Map Feature Filter…".
    pub(crate) fn open_feature_filter_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_feature_filter_dialog_for(DialogMode::Add, None, window, cx);
    }

    fn open_feature_filter_dialog_for(
        &mut self,
        mode: DialogMode,
        initial: Option<CustomFilterDef>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialogs.feature_filter_dialog.is_some() {
            return;
        }
        // The names the filter may not take: every other custom filter's.
        let editing = match mode {
            DialogMode::EditCustom(i) => Some(i),
            _ => None,
        };
        let taken: Vec<String> = settings_store::snapshot()
            .feature_filters
            .custom
            .into_iter()
            .enumerate()
            .filter(|(i, _)| Some(*i) != editing)
            .map(|(_, d)| d.name)
            .collect();
        let dialog = cx.new(|cx| FeatureFilterDialog::new(mode, taken, initial, window, cx));
        self.open_dialog(
            |d| &mut d.feature_filter_dialog,
            dialog,
            |this, _entity, event: &DialogEvent, cx| {
                if let DialogEvent::Submitted { mode, def } = event {
                    let def = def.clone();
                    match mode.clone() {
                        DialogMode::Add => this.add_custom_feature_filter(def, cx),
                        DialogMode::EditCustom(i) => {
                            this.update_feature_filters(|s| s.edit_custom(i, def), cx)
                        }
                        DialogMode::EditBuiltIn { key, .. } => this
                            .update_feature_filters(|s| s.edit_built_in(&key, &def.selector), cx),
                    }
                }
                true
            },
            cx,
        );
    }

    /// Show dated features only from `from` to `to` (both empty: all dates).
    pub(crate) fn set_feature_date_range(&mut self, from: &str, to: &str, cx: &mut Context<Self>) {
        self.update_feature_filters(|s| s.set_date_range(from, to), cx);
    }

    /// Open the dialog that sets the date range.
    pub(crate) fn open_date_range_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialogs.date_range_dialog.is_some() {
            return;
        }
        let saved = settings_store::snapshot().feature_filters;
        let dialog =
            cx.new(|cx| DateRangeDialog::new(&saved.date_from, &saved.date_to, window, cx));
        self.open_dialog(
            |d| &mut d.date_range_dialog,
            dialog,
            |this, _entity, event: &DateRangeEvent, cx| {
                if let DateRangeEvent::Submitted { from, to } = event {
                    let (from, to) = (from.clone(), to.clone());
                    this.set_feature_date_range(&from, &to, cx);
                }
                true
            },
            cx,
        );
    }

    /// How many features the filters hide, across the data layers.
    pub(crate) fn hidden_feature_total(&self) -> usize {
        self.layer_manager
            .layers()
            .iter()
            .filter_map(|l| l.as_osm())
            .filter(|l| l.is_visible())
            .map(|l| l.hidden_feature_count())
            .sum()
    }

    /// The collapsed Map Features header's note: how many kinds of feature
    /// are hidden.
    pub(crate) fn feature_filters_summary(&self) -> Option<String> {
        let set = self.layer_manager.feature_filters();
        let n = set.filters().iter().filter(|f| f.hidden).count();
        let kinds = (n > 0).then(|| tr_count!("panel.features.hidden_kinds", n).to_string());
        let dates = set.date_range().and_then(|_| date_range_label());
        match (kinds, dates) {
            (Some(k), Some(d)) => Some(format!("{d} · {k}")),
            (k, d) => d.or(k),
        }
    }

    /// The Map Features section: one row per filter (eye toggle, name, how
    /// many loaded features it holds), custom ones removable; then Show All
    /// and Add Filter.
    pub(crate) fn render_feature_filters_section(
        &self,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let set = self.layer_manager.feature_filters().clone();
        let mut counts = vec![0usize; set.len()];
        for osm in self
            .layer_manager
            .layers()
            .iter()
            .filter_map(|l| l.as_osm())
        {
            for (c, n) in counts.iter_mut().zip(osm.feature_filter_counts()) {
                *c += n;
            }
        }
        let muted = cx.theme().muted_foreground;
        let foreground = cx.theme().foreground;

        let rows = set.filters().iter().enumerate().map(|(i, f)| {
            let key = f.key.clone();
            let shown = !f.hidden;
            let custom = match f.origin {
                FilterOrigin::Custom(idx) => Some(idx),
                FilterOrigin::BuiltIn => None,
            };
            let eye = div().flex_shrink_0().child(
                Icon::new(if shown {
                    IconName::Eye
                } else {
                    IconName::EyeOff
                })
                .small()
                .text_color(if shown { foreground } else { muted }),
            );
            let name = div()
                .flex_1()
                .min_w(px(0.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(if shown { foreground } else { muted })
                .when(custom.is_some(), |d| d.italic())
                .child(display_name(f));
            let edited = f
                .edited
                .then(|| hint(tr!("panel.features.edited"), cx).flex_shrink_0());
            let count = div().flex_shrink_0().child(hint(counts[i].to_string(), cx));
            let remove = custom.map(|_| {
                let key = key.clone();
                remove_button(("feature-filter-remove", i), cx).on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, _ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.remove_feature_filter(&key, cx);
                    }),
                )
            });
            let menu_filter = f.clone();
            interactive_row(("feature-filter-row", i), false, cx)
                .gap_2()
                .child(eye)
                .child(name)
                .children(edited)
                .child(count)
                .children(remove)
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, _ev: &MouseDownEvent, _, cx| {
                        this.toggle_feature_filter(&key, cx);
                    }),
                )
                .context_menu(move |menu, _, _| row_menu(menu, &menu_filter))
        });
        // The date range (when turned on in Settings): click to choose, × to
        // show every date again.
        let dates_enabled = settings_store::snapshot().feature_filters.dates_enabled;
        let date_label = set.date_range().and_then(|_| date_range_label());
        let date_active = date_label.is_some();
        let date_row = interactive_row("feature-filter-dates", false, cx)
            .gap_2()
            .child(
                div().flex_shrink_0().child(
                    Icon::new(IconName::Calendar)
                        .small()
                        .text_color(if date_active { foreground } else { muted }),
                ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(foreground)
                    .child(tr!("panel.features.dates.title")),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_right()
                    .text_size(muted_text_size())
                    .text_color(if date_active { foreground } else { muted })
                    .child(
                        date_label
                            .clone()
                            .unwrap_or_else(|| tr!("panel.features.dates.all").to_string()),
                    ),
            )
            .children(date_active.then(|| {
                remove_button("feature-filter-dates-clear", cx).on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.set_feature_date_range("", "", cx);
                    }),
                )
            }))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _ev: &MouseDownEvent, window, cx| {
                    this.open_date_range_dialog(window, cx)
                }),
            );

        let built_ins_changed = settings_store::snapshot()
            .feature_filters
            .built_ins_changed();

        let link = |id: &'static str, label: gpui::SharedString| {
            osm_gpui::ui::style::link(id, label, cx).text_size(muted_text_size())
        };
        let hidden_total = self.hidden_feature_total();
        let footer = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .px_2()
            .pt_1()
            .children((hidden_total > 0).then(|| {
                div().flex_1().child(hint(
                    tr_count!("panel.features.hidden_count", hidden_total),
                    cx,
                ))
            }))
            .when(hidden_total == 0, |d| d.child(div().flex_1()))
            .children(set.any_hidden().then(|| {
                link("feature-filters-show-all", tr!("panel.features.show_all")).on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _ev: &MouseDownEvent, _, cx| this.show_all_features(cx)),
                )
            }))
            .child(
                link("feature-filters-add", tr!("panel.features.add")).on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _ev: &MouseDownEvent, window, cx| {
                        this.open_feature_filter_dialog(window, cx)
                    }),
                ),
            );

        div()
            .id("feature-filters-list")
            .flex()
            .flex_col()
            .gap_0p5()
            .when(dates_enabled, |d| d.child(date_row))
            .children(rows)
            .child(footer)
            .children(built_ins_changed.then(|| {
                div().flex().flex_row().px_2().child(
                    link(
                        "feature-filters-restore",
                        tr!("panel.features.restore_built_in"),
                    )
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(|this, _ev: &MouseDownEvent, _, cx| {
                            this.restore_built_in_feature_filters(cx)
                        }),
                    ),
                )
            }))
            .into_any_element()
    }
}
