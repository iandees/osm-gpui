//! The app side of feature filters (see `osm_gpui::feature_filters`): the
//! Map Features section of the side panel, which hides and shows groups of
//! features, and keeping the choice in settings.

use std::sync::Arc;

use gpui::{div, prelude::*, px, Context, MouseDownEvent, Window};
use gpui_component::{ActiveTheme, Icon, IconName, Sizable};

use osm_gpui::feature_filters::{CustomFilterDef, FeatureFilterSet, FilterOrigin};
use osm_gpui::layers::MapLayer as _;
use osm_gpui::settings_store;
use osm_gpui::ui::feature_filter_dialog::{DialogEvent, FeatureFilterDialog};
use osm_gpui::ui::style::{muted_text_size, panel_row};
use osm_gpui::{i18n, tr, tr_count};

use crate::MapViewer;

/// The filters the settings ask for.
pub(crate) fn filters_from_settings() -> Arc<FeatureFilterSet> {
    let s = settings_store::snapshot();
    Arc::new(FeatureFilterSet::new(
        &s.custom_feature_filters,
        &s.hidden_feature_filters,
    ))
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

impl MapViewer {
    /// Use `set` everywhere and keep its hidden filters in settings. A
    /// selected feature the filters now hide is deselected.
    fn apply_feature_filters(&mut self, set: FeatureFilterSet, cx: &mut Context<Self>) {
        let hidden = set.hidden_keys();
        settings_store::update(true, |s| s.hidden_feature_filters = hidden);
        self.layer_manager.set_feature_filters(Arc::new(set));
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

    /// Hide the filter `key` if shown, show it if hidden.
    pub(crate) fn toggle_feature_filter(&mut self, key: &str, cx: &mut Context<Self>) {
        let mut set = (**self.layer_manager.feature_filters()).clone();
        let hidden = set.filters().iter().any(|f| f.key == key && f.hidden);
        if set.set_hidden(key, !hidden) {
            self.apply_feature_filters(set, cx);
        }
    }

    /// Show every feature again.
    pub(crate) fn show_all_features(&mut self, cx: &mut Context<Self>) {
        let mut set = (**self.layer_manager.feature_filters()).clone();
        if set.show_all() {
            self.apply_feature_filters(set, cx);
        }
    }

    /// Save a new custom filter and use it.
    pub(crate) fn add_custom_feature_filter(
        &mut self,
        def: CustomFilterDef,
        cx: &mut Context<Self>,
    ) {
        settings_store::update(true, |s| s.custom_feature_filters.push(def));
        self.reload_feature_filters(cx);
    }

    /// Forget the custom filter at `index` of the user's list.
    pub(crate) fn remove_custom_feature_filter(&mut self, index: usize, cx: &mut Context<Self>) {
        settings_store::update(true, |s| {
            if index < s.custom_feature_filters.len() {
                let gone = s.custom_feature_filters.remove(index);
                let key = osm_gpui::feature_filters::custom_key(&gone.name);
                s.hidden_feature_filters.retain(|k| *k != key);
            }
        });
        self.reload_feature_filters(cx);
    }

    fn reload_feature_filters(&mut self, cx: &mut Context<Self>) {
        let set = (*filters_from_settings()).clone();
        self.apply_feature_filters(set, cx);
    }

    /// Open "Add Map Feature Filter…".
    pub(crate) fn open_feature_filter_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialogs.feature_filter_dialog.is_some() {
            return;
        }
        let taken: Vec<String> = settings_store::snapshot()
            .custom_feature_filters
            .into_iter()
            .map(|d| d.name)
            .collect();
        let dialog = cx.new(|cx| FeatureFilterDialog::new(taken, window, cx));
        cx.subscribe(&dialog, |this, _entity, event: &DialogEvent, cx| {
            this.dialogs.feature_filter_dialog = None;
            match event {
                DialogEvent::Cancelled => cx.notify(),
                DialogEvent::Submitted(def) => this.add_custom_feature_filter(def.clone(), cx),
            }
        })
        .detach();
        self.dialogs.feature_filter_dialog = Some(dialog);
        cx.notify();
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
        let n = self
            .layer_manager
            .feature_filters()
            .filters()
            .iter()
            .filter(|f| f.hidden)
            .count();
        (n > 0).then(|| tr_count!("panel.features.hidden_kinds", n).to_string())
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
        let danger = cx.theme().danger;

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
            let count = div()
                .flex_shrink_0()
                .text_size(muted_text_size())
                .text_color(muted)
                .child(counts[i].to_string());
            let remove = custom.map(|idx| {
                div()
                    .id(("feature-filter-remove", i))
                    .flex_shrink_0()
                    .cursor_pointer()
                    .child(Icon::new(IconName::Close).xsmall().text_color(muted))
                    .hover(move |d| d.text_color(danger))
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, _ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.remove_custom_feature_filter(idx, cx);
                        }),
                    )
            });
            panel_row(("feature-filter-row", i))
                .gap_2()
                .cursor_pointer()
                .hover(|d| d.bg(cx.theme().accent))
                .child(eye)
                .child(name)
                .child(count)
                .children(remove)
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, _ev: &MouseDownEvent, _, cx| {
                        this.toggle_feature_filter(&key, cx);
                    }),
                )
        });

        let link = |id: &'static str, label: gpui::SharedString| {
            div()
                .id(id)
                .cursor_pointer()
                .text_size(muted_text_size())
                .text_color(cx.theme().link)
                .hover(|d| d.underline())
                .child(label)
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
                div()
                    .flex_1()
                    .text_size(muted_text_size())
                    .text_color(muted)
                    .child(tr_count!("panel.features.hidden_count", hidden_total))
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
            .children(rows)
            .child(footer)
            .into_any_element()
    }
}
