//! The app side of feature filters (see `osm_gpui::feature_filters`): the
//! Map Features section of the side panel, which hides and shows groups of
//! features, and keeping the choice in settings.

use std::sync::Arc;

use gpui::{div, prelude::*, px, Context, MouseDownEvent, SharedString, Window};
use gpui_component::{menu::ContextMenuExt, ActiveTheme, Icon, IconName, Sizable};
use schemars::JsonSchema;
use serde::Deserialize;

use osm_gpui::feature_filters::{
    CustomFilterDef, FeatureFilter, FeatureFilterSet, FilterOrigin, FilterSettings,
};
use osm_gpui::layers::LayerId;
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
    /// The layer whose filter it is (0: the layer being edited).
    #[serde(default)]
    pub(crate) layer: u64,
    pub(crate) key: String,
}

/// Map Features row menu: show only the filter `key`, hiding every other one.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, gpui::Action)]
#[action(namespace = feature_filters)]
#[serde(deny_unknown_fields)]
pub(crate) struct HideOtherFeatureFilters {
    #[serde(default)]
    pub(crate) layer: u64,
    pub(crate) key: String,
}

/// Map Features row menu: change the filter `key`'s name or selectors.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, gpui::Action)]
#[action(namespace = feature_filters)]
#[serde(deny_unknown_fields)]
pub(crate) struct EditFeatureFilter {
    #[serde(default)]
    pub(crate) layer: u64,
    pub(crate) key: String,
}

/// Map Features row menu: take the filter `key` off the list.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, gpui::Action)]
#[action(namespace = feature_filters)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemoveFeatureFilter {
    #[serde(default)]
    pub(crate) layer: u64,
    pub(crate) key: String,
}

/// Map Features row menu: give the built-in filter `key` its shipped
/// selectors back.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, gpui::Action)]
#[action(namespace = feature_filters)]
#[serde(deny_unknown_fields)]
pub(crate) struct ResetFeatureFilter {
    #[serde(default)]
    pub(crate) layer: u64,
    pub(crate) key: String,
}

/// The filters the settings ask for.
pub(crate) fn filters_from_settings() -> Arc<FeatureFilterSet> {
    Arc::new(FeatureFilterSet::from_settings(
        &settings_store::snapshot().feature_filters,
    ))
}

/// The right-click menu of a row of `layer`'s Map Features.
fn row_menu(
    menu: gpui_component::menu::PopupMenu,
    layer: LayerId,
    filter: &FeatureFilter,
) -> gpui_component::menu::PopupMenu {
    let key = filter.key.clone();
    let layer = layer.0;
    let mut menu = menu.menu(
        if filter.hidden {
            tr!("panel.features.menu.show")
        } else {
            tr!("panel.features.menu.hide")
        },
        Box::new(ToggleFeatureFilter {
            layer,
            key: key.clone(),
        }),
    );
    menu = menu.menu(
        tr!("panel.features.menu.hide_all_others"),
        Box::new(HideOtherFeatureFilters {
            layer,
            key: key.clone(),
        }),
    );
    // "Others" is whatever no other filter takes: nothing to edit or remove.
    if filter.is_others() {
        return menu;
    }
    menu = menu.separator().menu(
        tr!("panel.features.menu.edit"),
        Box::new(EditFeatureFilter {
            layer,
            key: key.clone(),
        }),
    );
    if filter.edited {
        menu = menu.menu(
            tr!("panel.features.menu.reset"),
            Box::new(ResetFeatureFilter {
                layer,
                key: key.clone(),
            }),
        );
    }
    menu.separator().menu(
        tr!("panel.features.menu.remove"),
        Box::new(RemoveFeatureFilter { layer, key }),
    )
}

/// The date range `settings` hold as the panel shows it ("1850 – 1900",
/// "from 1850", "until 1900"); `None` when there is none.
fn date_range_label(s: &FilterSettings) -> Option<String> {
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
    /// `layer`'s own feature filters; `None` when it is not an OSM layer.
    pub(crate) fn layer_feature_filters(&self, layer: LayerId) -> Option<&Arc<FeatureFilterSet>> {
        self.layer_manager
            .find_layer(layer)?
            .as_osm()
            .map(|o| o.feature_filters())
    }

    /// The layer a filter command without a layer applies to (scripts, the
    /// command palette): the one being edited, else the topmost OSM layer.
    pub(crate) fn filter_target_layer(&self) -> Option<LayerId> {
        self.active_layer
            .filter(|id| self.layer_feature_filters(*id).is_some())
            .or_else(|| {
                self.layer_manager
                    .top_first()
                    .find(|(_, l)| l.as_osm().is_some())
                    .map(|(_, l)| l.id())
            })
    }

    /// The layer an action names, 0 being the default target layer.
    fn action_layer(&self, layer: u64) -> Option<LayerId> {
        match layer {
            0 => self.filter_target_layer(),
            id => Some(LayerId(id)),
        }
    }

    /// Change `layer`'s filter choices with `f` and use them at once. The
    /// definitions (not what is hidden) are also kept in settings, for the
    /// layers added later to start from. A selected feature the filters now
    /// hide is deselected.
    fn update_feature_filters(
        &mut self,
        layer: LayerId,
        f: impl FnOnce(&mut FilterSettings),
        cx: &mut Context<Self>,
    ) {
        let Some(set) = self.layer_feature_filters(layer) else {
            return;
        };
        let mut settings = set.settings().clone();
        f(&mut settings);
        self.use_feature_filters(layer, settings, cx);
    }

    /// Give `layer` the filters `settings` describe.
    fn use_feature_filters(
        &mut self,
        layer: LayerId,
        mut settings: FilterSettings,
        cx: &mut Context<Self>,
    ) {
        // Whether dates are on offer is the one choice that is app-wide (it
        // is in Settings > Editing).
        settings.dates_enabled = settings_store::snapshot().feature_filters.dates_enabled;
        let definitions = settings.definitions();
        let set = Arc::new(FeatureFilterSet::from_settings(&settings));
        if let Some(osm) = self
            .layer_manager
            .find_layer_mut(layer)
            .and_then(|l| l.as_osm_mut())
        {
            osm.set_feature_filters(set);
        }
        if settings_store::snapshot().feature_filters != definitions {
            settings_store::update(true, |s| s.feature_filters = definitions);
        }
        self.layer_manager
            .set_default_feature_filters(filters_from_settings());
        self.deselect_hidden_features(cx);
    }

    /// The date filter was turned on or off in Settings (which writes the
    /// store directly): give every layer the filters that now implies. Cheap
    /// when nothing changed; called every frame.
    pub(crate) fn sync_date_filter_setting(&mut self, cx: &mut Context<Self>) {
        let enabled = settings_store::snapshot().feature_filters.dates_enabled;
        let stale: Vec<LayerId> = self
            .layer_manager
            .layers()
            .iter()
            .filter(|l| {
                l.as_osm()
                    .is_some_and(|o| o.feature_filters().settings().dates_enabled != enabled)
            })
            .map(|l| l.id())
            .collect();
        for id in stale {
            self.update_feature_filters(id, |_| {}, cx);
        }
    }

    /// Deselect the selected features the filters now hide.
    fn deselect_hidden_features(&mut self, cx: &mut Context<Self>) {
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
        let filters = self.layer_feature_filters(target.layer_id)?.clone();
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
    /// to in the layer being edited, if any.
    pub(crate) fn hidden_filter_for_new_point(
        &self,
        preset: &osm_gpui::presets::Preset,
    ) -> Option<gpui::SharedString> {
        let filters = self
            .layer_feature_filters(self.filter_target_layer()?)?
            .clone();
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
        let mut names: Vec<String> = Vec::new();
        for (feature, was) in before {
            let Some(layer) = self.layer_manager.find_layer(feature.layer_id) else {
                continue;
            };
            let (Some(osm), Some(editable)) = (layer.as_osm(), layer.as_editable()) else {
                continue;
            };
            // Each feature is judged by the filters of its own layer.
            let filters = osm.feature_filters();
            if !filters.any_hidden() {
                continue;
            }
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
    /// buildings is hidden in the layer being edited: what is drawn is not
    /// shown once the filters next change, so the user may draw over
    /// buildings they cannot see.
    pub(crate) fn warn_if_buildings_hidden(&mut self) {
        let Some(filters) = self
            .filter_target_layer()
            .and_then(|layer| self.layer_feature_filters(layer))
            .cloned()
        else {
            return;
        };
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

    /// Hide the filter `key` of `layer` if shown, show it if hidden.
    pub(crate) fn toggle_feature_filter(
        &mut self,
        layer: LayerId,
        key: &str,
        cx: &mut Context<Self>,
    ) {
        let hidden = self
            .layer_feature_filters(layer)
            .is_some_and(|set| set.filters().iter().any(|f| f.key == key && f.hidden));
        self.update_feature_filters(layer, |s| s.set_hidden(key, !hidden), cx);
    }

    /// Show every feature of `layer` again.
    pub(crate) fn show_all_features(&mut self, layer: LayerId, cx: &mut Context<Self>) {
        self.update_feature_filters(layer, FilterSettings::show_all, cx);
    }

    /// Show only the filter `key` of `layer`: hide every other one.
    pub(crate) fn hide_other_feature_filters(
        &mut self,
        layer: LayerId,
        key: &str,
        cx: &mut Context<Self>,
    ) {
        let all: Vec<String> = self
            .layer_feature_filters(layer)
            .map(|set| set.filters().iter().map(|f| f.key.clone()).collect())
            .unwrap_or_default();
        self.update_feature_filters(layer, |s| s.hide_all_but(&all, key), cx);
    }

    pub(crate) fn on_hide_other_feature_filters(
        &mut self,
        action: &HideOtherFeatureFilters,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(layer) = self.action_layer(action.layer) {
            self.hide_other_feature_filters(layer, &action.key, cx);
        }
    }

    /// Give `layer` a new custom filter.
    pub(crate) fn add_custom_feature_filter(
        &mut self,
        layer: LayerId,
        def: CustomFilterDef,
        cx: &mut Context<Self>,
    ) {
        self.update_feature_filters(layer, |s| s.add_custom(def), cx);
    }

    /// Take the filter `key` off `layer`'s list (a built-in one can be
    /// restored).
    pub(crate) fn remove_feature_filter(
        &mut self,
        layer: LayerId,
        key: &str,
        cx: &mut Context<Self>,
    ) {
        self.update_feature_filters(layer, |s| s.remove(key), cx);
    }

    /// Use `selector` for the built-in filter `key` of `layer`.
    pub(crate) fn set_built_in_feature_filter(
        &mut self,
        layer: LayerId,
        key: &str,
        selector: &str,
        cx: &mut Context<Self>,
    ) {
        self.update_feature_filters(layer, |s| s.edit_built_in(key, selector), cx);
    }

    /// Bring back `layer`'s removed built-in filters and undo changes to them.
    pub(crate) fn restore_built_in_feature_filters(
        &mut self,
        layer: LayerId,
        cx: &mut Context<Self>,
    ) {
        self.update_feature_filters(layer, FilterSettings::restore_built_ins, cx);
    }

    pub(crate) fn on_toggle_feature_filter(
        &mut self,
        action: &ToggleFeatureFilter,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(layer) = self.action_layer(action.layer) {
            self.toggle_feature_filter(layer, &action.key, cx);
        }
    }

    pub(crate) fn on_remove_feature_filter(
        &mut self,
        action: &RemoveFeatureFilter,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(layer) = self.action_layer(action.layer) {
            self.remove_feature_filter(layer, &action.key, cx);
        }
    }

    pub(crate) fn on_reset_feature_filter(
        &mut self,
        action: &ResetFeatureFilter,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(layer) = self.action_layer(action.layer) {
            self.update_feature_filters(layer, |s| s.reset_built_in(&action.key), cx);
        }
    }

    pub(crate) fn on_edit_feature_filter(
        &mut self,
        action: &EditFeatureFilter,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(layer) = self.action_layer(action.layer) {
            self.edit_feature_filter(layer, &action.key, window, cx);
        }
    }

    /// Open the filter dialog to change the filter `key` of `layer`.
    pub(crate) fn edit_feature_filter(
        &mut self,
        layer: LayerId,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(set) = self.layer_feature_filters(layer).cloned() else {
            return;
        };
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
        self.open_feature_filter_dialog_for(layer, mode, Some(initial), window, cx);
    }

    /// Open "Add Map Feature Filter…" for `layer`.
    pub(crate) fn open_feature_filter_dialog(
        &mut self,
        layer: LayerId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_feature_filter_dialog_for(layer, DialogMode::Add, None, window, cx);
    }

    fn open_feature_filter_dialog_for(
        &mut self,
        layer: LayerId,
        mode: DialogMode,
        initial: Option<CustomFilterDef>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialogs.feature_filter_dialog.is_some() {
            return;
        }
        let Some(set) = self.layer_feature_filters(layer) else {
            return;
        };
        // The names the filter may not take: every other custom filter's.
        let editing = match mode {
            DialogMode::EditCustom(i) => Some(i),
            _ => None,
        };
        let taken: Vec<String> = set
            .settings()
            .custom
            .iter()
            .cloned()
            .enumerate()
            .filter(|(i, _)| Some(*i) != editing)
            .map(|(_, d)| d.name)
            .collect();
        let dialog = cx.new(|cx| FeatureFilterDialog::new(mode, taken, initial, window, cx));
        self.open_dialog(
            |d| &mut d.feature_filter_dialog,
            dialog,
            move |this, _entity, event: &DialogEvent, cx| {
                if let DialogEvent::Submitted { mode, def } = event {
                    let def = def.clone();
                    match mode.clone() {
                        DialogMode::Add => this.add_custom_feature_filter(layer, def, cx),
                        DialogMode::EditCustom(i) => {
                            this.update_feature_filters(layer, |s| s.edit_custom(i, def), cx)
                        }
                        DialogMode::EditBuiltIn { key, .. } => this.update_feature_filters(
                            layer,
                            |s| s.edit_built_in(&key, &def.selector),
                            cx,
                        ),
                    }
                }
                true
            },
            cx,
        );
    }

    /// Show `layer`'s dated features only from `from` to `to` (both empty:
    /// all dates).
    pub(crate) fn set_feature_date_range(
        &mut self,
        layer: LayerId,
        from: &str,
        to: &str,
        cx: &mut Context<Self>,
    ) {
        self.update_feature_filters(layer, |s| s.set_date_range(from, to), cx);
    }

    /// Open the dialog that sets `layer`'s date range.
    pub(crate) fn open_date_range_dialog(
        &mut self,
        layer: LayerId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialogs.date_range_dialog.is_some() {
            return;
        }
        let Some(saved) = self
            .layer_feature_filters(layer)
            .map(|set| set.settings().clone())
        else {
            return;
        };
        let dialog =
            cx.new(|cx| DateRangeDialog::new(&saved.date_from, &saved.date_to, window, cx));
        self.open_dialog(
            |d| &mut d.date_range_dialog,
            dialog,
            move |this, _entity, event: &DateRangeEvent, cx| {
                if let DateRangeEvent::Submitted { from, to } = event {
                    let (from, to) = (from.clone(), to.clone());
                    this.set_feature_date_range(layer, &from, &to, cx);
                }
                true
            },
            cx,
        );
    }

    /// Run the scripted command `FeatureFilter:<arg>` (see `script_harness`)
    /// on the layer being edited, else the topmost OSM layer.
    pub(crate) fn run_feature_filter_script(
        &mut self,
        arg: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        // Settings > Editing > "Filter features by date": app-wide.
        if let "dates_on" | "dates_off" = arg {
            let on = arg == "dates_on";
            settings_store::update(true, |s| s.feature_filters.dates_enabled = on);
            self.sync_date_filter_setting(cx);
            return Ok(());
        }
        let Some(layer) = self.filter_target_layer() else {
            return Err(format!("FeatureFilter:{arg}: no OSM layer to filter"));
        };
        match arg {
            "open" => {
                self.layer_filters_open.insert(layer);
            }
            "close" => {
                self.layer_filters_open.remove(&layer);
            }
            "show_all" => self.show_all_features(layer, cx),
            "restore" => self.restore_built_in_feature_filters(layer, cx),
            // `dates` opens the date range dialog; `dates:1850..1900` (either
            // end may be empty) sets the range, `dates:` clears it.
            "dates" => self.open_date_range_dialog(layer, window, cx),
            _ if arg.starts_with("dates:") => {
                let range = &arg["dates:".len()..];
                let (from, to) = range.split_once("..").unwrap_or((range, range));
                self.set_feature_date_range(layer, from, to, cx);
            }
            _ if arg.starts_with("edit:") => {
                self.edit_feature_filter(layer, &arg["edit:".len()..], window, cx)
            }
            _ if arg.starts_with("only:") => {
                self.hide_other_feature_filters(layer, &arg["only:".len()..], cx)
            }
            _ if arg.starts_with("remove:") => {
                self.remove_feature_filter(layer, &arg["remove:".len()..], cx)
            }
            _ if arg.starts_with("set:") => match arg["set:".len()..].split_once('=') {
                Some((key, selector)) => self.set_built_in_feature_filter(layer, key, selector, cx),
                None => return Err(format!("FeatureFilter:{arg}: want set:key=selector")),
            },
            _ => match arg.strip_prefix("add:").map(|a| a.split_once('=')) {
                Some(Some((name, selector))) => self.add_custom_feature_filter(
                    layer,
                    CustomFilterDef {
                        name: name.to_string(),
                        selector: selector.to_string(),
                    },
                    cx,
                ),
                Some(None) => return Err(format!("FeatureFilter:{arg}: want add:Name=selector")),
                None => self.toggle_feature_filter(layer, arg, cx),
            },
        }
        Ok(())
    }

    /// `layer`'s Map Features note: the date range and how many kinds of
    /// feature are hidden; `None` when nothing is.
    pub(crate) fn feature_filters_summary(&self, layer: LayerId) -> Option<String> {
        let set = self.layer_feature_filters(layer)?;
        let n = set.filters().iter().filter(|f| f.hidden).count();
        let kinds = (n > 0).then(|| tr_count!("panel.features.hidden_kinds", n).to_string());
        let dates = set
            .date_range()
            .and_then(|_| date_range_label(set.settings()));
        match (kinds, dates) {
            (Some(k), Some(d)) => Some(format!("{d} · {k}")),
            (k, d) => d.or(k),
        }
    }

    /// How tall `layer`'s expanded Map Features list is about to be, for the
    /// side panel's layout.
    pub(crate) fn layer_filters_height(&self, layer: LayerId) -> f32 {
        let Some(set) = self.layer_feature_filters(layer) else {
            return 0.0;
        };
        let row = osm_gpui::ui::style::PANEL_ROW_HEIGHT + 2.0;
        // The filters, the date row (when on offer), and the link footer.
        let rows = set.len() + usize::from(set.settings().dates_enabled) + 2;
        rows as f32 * row
    }

    /// The Map Features list of the OSM layer `layer`, expanded under its
    /// Layers row: one row per filter (eye toggle, name, how many of the
    /// layer's features it holds), custom ones removable; then Show All and
    /// Add Filter.
    pub(crate) fn render_feature_filters_section(
        &self,
        layer: LayerId,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let Some(set) = self.layer_feature_filters(layer).cloned() else {
            return div().into_any_element();
        };
        let osm = self
            .layer_manager
            .find_layer(layer)
            .and_then(|l| l.as_osm());
        let counts: Vec<usize> = (0..set.len())
            .map(|i| {
                osm.and_then(|o| o.feature_filter_counts().get(i).copied())
                    .unwrap_or(0)
            })
            .collect();
        // Rows of different layers need ids of their own.
        let id = |name: &str, i: usize| (SharedString::from(format!("{name}-{}", layer.0)), i);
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
                remove_button(id("feature-filter-remove", i), cx).on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, _ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.remove_feature_filter(layer, &key, cx);
                    }),
                )
            });
            let menu_filter = f.clone();
            interactive_row(id("feature-filter-row", i), false, cx)
                .gap_2()
                .child(eye)
                .child(name)
                .children(edited)
                .child(count)
                .children(remove)
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, _ev: &MouseDownEvent, _, cx| {
                        this.toggle_feature_filter(layer, &key, cx);
                    }),
                )
                .context_menu(move |menu, _, _| row_menu(menu, layer, &menu_filter))
        });
        // The date range (when turned on in Settings): click to choose, × to
        // show every date again.
        let dates_enabled = set.settings().dates_enabled;
        let date_label = set
            .date_range()
            .and_then(|_| date_range_label(set.settings()));
        let date_active = date_label.is_some();
        let date_row = interactive_row(id("feature-filter-dates", 0), false, cx)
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
                remove_button(id("feature-filter-dates-clear", 0), cx).on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, _ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.set_feature_date_range(layer, "", "", cx);
                    }),
                )
            }))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, _ev: &MouseDownEvent, window, cx| {
                    this.open_date_range_dialog(layer, window, cx)
                }),
            );

        let built_ins_changed = set.settings().built_ins_changed();

        let link = |name: &'static str, label: gpui::SharedString| {
            osm_gpui::ui::style::link(id(name, 0), label, cx).text_size(muted_text_size())
        };
        let hidden_total = osm.map_or(0, |o| o.hidden_feature_count());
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
                    cx.listener(move |this, _ev: &MouseDownEvent, _, cx| {
                        this.show_all_features(layer, cx)
                    }),
                )
            }))
            .child(
                link("feature-filters-add", tr!("panel.features.add")).on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, _ev: &MouseDownEvent, window, cx| {
                        this.open_feature_filter_dialog(layer, window, cx)
                    }),
                ),
            );

        div()
            .id(id("feature-filters-list", 0))
            .flex()
            .flex_col()
            .gap_0p5()
            // Set in under the layer row it belongs to.
            .pl_4()
            .pb_1()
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
                        cx.listener(move |this, _ev: &MouseDownEvent, _, cx| {
                            this.restore_built_in_feature_filters(layer, cx)
                        }),
                    ),
                )
            }))
            .into_any_element()
    }
}
