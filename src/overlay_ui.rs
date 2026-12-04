//! Map overlays in the window (`osm_gpui::map_overlay` holds the overlays):
//! View > Overlay turns one on, the map is redrawn in its colours with a
//! legend in the corner, clicks only select the features it asks about, and
//! a click on one opens a small popup beside it to set the answer, by mouse
//! or by number key.
//!
//! Overlays from files are loaded from the overlays folder at startup and on
//! View > Overlay > Reload Overlays; a file that does not load is named in
//! the status bar with what is wrong with it.

use std::collections::HashMap;
use std::sync::Arc;

use gpui::{actions, div, prelude::*, px, AnyElement, Context, Hsla, MouseButton, Window};
use gpui_component::{h_flex, v_flex, ActiveTheme as _};
use schemars::JsonSchema;
use serde::Deserialize;

use osm_gpui::coordinates::LatLon;
use osm_gpui::ids::WayId;
use osm_gpui::layers::LayerId;
use osm_gpui::map_overlay::{self, Coloring, Editor, Overlay, Side};
use osm_gpui::selection::{FeatureKind, FeatureRef};
use osm_gpui::tags::Tags;
use osm_gpui::tr;
use osm_gpui::ui::style::muted_text_size;

use crate::MapViewer;

/// Turn a map overlay on by id (`lit`, `sidewalks`, `surface`, or
/// `file:<name>` for one from the overlays folder), or off with none: View >
/// Overlay, and `action SetOverlay {"overlay":"lit"}` in scripts.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, gpui::Action)]
#[action(namespace = osm_gpui)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetOverlay {
    #[serde(default)]
    pub overlay: Option<String>,
}

actions!(osm_gpui, [OpenOverlaysFolder, ReloadOverlays]);

/// The open answer popup: the feature it edits and where it was clicked.
#[derive(Clone, Copy, Debug)]
pub(crate) struct OverlayPopup {
    target: FeatureRef,
    at: LatLon,
}

/// Overlay state the viewer keeps.
#[derive(Default)]
pub(crate) struct OverlayState {
    /// The answer popup, while open.
    popup: Option<OverlayPopup>,
    /// The layers' change counters when a key-coloured overlay's values were
    /// last counted.
    values_seen_at: Vec<(LayerId, u64)>,
}

const POPUP_GAP: f32 = 14.0;

/// How an answer button looks: its label, its colour, and whether it is the
/// feature's current answer.
struct AnswerLook {
    label: gpui::SharedString,
    rgb: u32,
    current: bool,
}

fn color(rgb: u32) -> Hsla {
    gpui::rgb(rgb).into()
}

impl MapViewer {
    pub(crate) fn on_set_overlay(
        &mut self,
        action: &SetOverlay,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        map_overlay::set_active(action.overlay.as_deref());
        self.overlay.popup = None;
        self.overlay.values_seen_at.clear();
        self.refresh_overlay_values();
        match map_overlay::active() {
            Some(o) => self.set_status(tr!("overlay.status.on", name = o.name.get())),
            None => self.set_status(tr!("overlay.status.off")),
        }
        self.apply_map_style(cx);
        self.rebuild_menus_now(cx);
    }

    fn rebuild_menus_now(&mut self, cx: &mut Context<Self>) {
        let (center, state) = self.imagery_menu_context();
        crate::menu::rebuild_menus(&mut *cx, center, state, self.menu_toggles());
    }

    /// Load the overlays folder's files again (at startup, and View >
    /// Overlay > Reload Overlays). Scripted runs only read a folder named by
    /// `OSM_GPUI_OVERLAYS_DIR`, so the user's own files never change them.
    pub(crate) fn reload_overlays(&mut self, cx: &mut Context<Self>) {
        let named = std::env::var_os("OSM_GPUI_OVERLAYS_DIR").is_some();
        if crate::script_harness::script_mode() && !named {
            return;
        }
        let Some(dir) = map_overlay::custom_dir() else {
            return;
        };
        let (overlays, errors) = map_overlay::load_dir(&dir);
        let count = overlays.len();
        map_overlay::set_custom(overlays);
        self.overlay.values_seen_at.clear();
        self.refresh_overlay_values();
        if let Some(first) = errors.first() {
            for e in &errors {
                eprintln!("overlay file not loaded: {e}");
            }
            self.set_status(tr!(
                "overlay.status.load_errors",
                count = errors.len(),
                first = first
            ));
        } else if count > 0 {
            self.set_status(tr!("overlay.status.loaded", count = count));
        }
        self.apply_map_style(cx);
        self.rebuild_menus_now(cx);
    }

    pub(crate) fn on_reload_overlays(
        &mut self,
        _: &ReloadOverlays,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reload_overlays(cx);
        if map_overlay::all().iter().all(|o| o.source.is_none()) {
            self.set_status(tr!("overlay.status.none_found"));
        }
    }

    pub(crate) fn on_open_overlays_folder(
        &mut self,
        _: &OpenOverlaysFolder,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        let Some(dir) = map_overlay::custom_dir() else {
            return;
        };
        if let Err(e) = std::fs::create_dir_all(&dir) {
            self.set_status(tr!("overlay.status.folder_error", error = e));
            return;
        }
        if let Err(e) = open::that(&dir) {
            self.set_status(tr!("overlay.status.folder_error", error = e));
        }
    }

    /// Per-frame upkeep for a key-coloured overlay: when a layer's data
    /// changed, count the key's values again, and restyle the layers if the
    /// values that get their own colour changed.
    pub(crate) fn overlay_frame(&mut self) {
        let Some(overlay) = map_overlay::active() else {
            return;
        };
        if !matches!(overlay.coloring, Coloring::ByKey { .. }) {
            return;
        }
        if self.refresh_overlay_values() {
            let sheet = osm_gpui::style::custom::active_stylesheet();
            for layer in self
                .layer_manager
                .layers_mut()
                .iter_mut()
                .filter_map(|l| l.as_osm_mut())
            {
                layer.set_stylesheet(sheet.clone());
            }
            // Restyling bumps the counters; that is not a data change.
            self.overlay.values_seen_at = self.osm_revisions();
        }
    }

    fn osm_revisions(&self) -> Vec<(LayerId, u64)> {
        self.layer_manager
            .layers()
            .iter()
            .filter_map(|l| l.as_osm().map(|o| (l.id(), o.edit_revision())))
            .collect()
    }

    /// Count the active overlay's values again if any layer changed since
    /// the last count. Returns whether the stylesheet changed.
    fn refresh_overlay_values(&mut self) -> bool {
        let Some(overlay) = map_overlay::active() else {
            return false;
        };
        if !matches!(overlay.coloring, Coloring::ByKey { .. }) {
            return false;
        }
        let revisions = self.osm_revisions();
        if revisions == self.overlay.values_seen_at {
            return false;
        }
        self.overlay.values_seen_at = revisions;
        let data: Vec<Arc<osm_gpui::osm::OsmData>> = self
            .layer_manager
            .layers()
            .iter()
            .filter_map(|l| l.as_osm()?.get_osm_data())
            .collect();
        let features = data.iter().flat_map(|d| {
            d.nodes
                .values()
                .filter(|n| !n.tags.is_empty())
                .map(|n| (&n.tags, false, false))
                .chain(
                    d.ways
                        .values()
                        .filter(|w| !w.tags.is_empty())
                        .map(|w| (&w.tags, true, w.is_closed())),
                )
        });
        let values = map_overlay::count_values(&overlay, features);
        map_overlay::set_active_values(values)
    }

    /// The feature's tags and, for a way, whether it is closed.
    fn overlay_feature(&self, feature: &FeatureRef) -> Option<(Tags, bool)> {
        let editable = self
            .layer_manager
            .find_layer(feature.layer_id)?
            .as_editable()?;
        let tags = editable.feature_tags(feature)?;
        let closed = feature.kind == FeatureKind::Way
            && editable
                .way_node_ids(WayId(feature.id))
                .is_some_and(|n| n.len() > 2 && n.first() == n.last());
        Some((tags, closed))
    }

    /// Whether a click may select `feature`: always with no overlay on,
    /// otherwise only when the overlay asks about it.
    pub(crate) fn overlay_allows(&self, feature: &FeatureRef) -> bool {
        let Some(overlay) = map_overlay::active() else {
            return true;
        };
        let Some((tags, closed)) = self.overlay_feature(feature) else {
            return false;
        };
        match feature.kind {
            FeatureKind::Way => overlay.applies_to_way(&tags, closed),
            FeatureKind::Node => overlay.applies_to_node(&tags),
            _ => false,
        }
    }

    /// After a Select-mode click: open the popup for a single feature the
    /// overlay asks about, close it otherwise.
    pub(crate) fn overlay_after_click(&mut self, at: gpui::Point<gpui::Pixels>) {
        self.overlay.popup = match self.selected.as_slice() {
            [one] if map_overlay::active().is_some() && self.overlay_allows(one) => {
                Some(OverlayPopup {
                    target: *one,
                    at: self.viewport.screen_to_geo(at),
                })
            }
            _ => None,
        };
    }

    /// The popup while it still belongs to the selection.
    fn live_overlay_popup(&self) -> Option<(Arc<Overlay>, OverlayPopup, Tags)> {
        let overlay = map_overlay::active()?;
        let popup = self.overlay.popup?;
        if self.selected.as_slice() != [popup.target] {
            return None;
        }
        let (tags, _) = self.overlay_feature(&popup.target)?;
        Some((overlay, popup, tags))
    }

    /// Write `values` to the popup's feature as one undo step.
    fn overlay_write(
        &mut self,
        target: FeatureRef,
        values: Vec<(String, Option<String>)>,
        cx: &mut Context<Self>,
    ) {
        let summary = values
            .iter()
            .filter_map(|(k, v)| v.as_ref().map(|v| format!("{k}={v}")))
            .collect::<Vec<_>>()
            .join(", ");
        let values: HashMap<String, Option<String>> = values.into_iter().collect();
        self.apply_tag_values(&target, values);
        if summary.is_empty() {
            self.set_status(tr!("overlay.status.cleared"));
        } else {
            self.set_status(tr!("overlay.status.set", tags = summary));
        }
        cx.notify();
    }

    fn overlay_choose(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some((overlay, popup, _)) = self.live_overlay_popup() else {
            return;
        };
        let Editor::Choices(choices) = &overlay.editor else {
            return;
        };
        let Some(choice) = choices.get(index) else {
            return;
        };
        self.overlay_write(popup.target, choice.tags.clone(), cx);
    }

    fn overlay_set_side(&mut self, left: bool, side: Side, cx: &mut Context<Self>) {
        let Some((overlay, popup, tags)) = self.live_overlay_popup() else {
            return;
        };
        let Editor::Sides { key } = &overlay.editor else {
            return;
        };
        let mut sides = map_overlay::read_sides(&tags, key);
        if left {
            sides.left = side;
        } else {
            sides.right = side;
        }
        self.overlay_write(popup.target, map_overlay::sides_tag_values(key, sides), cx);
    }

    /// Open the Tags section's editor on the popup's feature: on `key`'s
    /// value when it has one, else on a new row for `key` (or a blank row).
    fn overlay_edit_tags(&mut self, cx: &mut Context<Self>) {
        let Some((overlay, popup, tags)) = self.live_overlay_popup() else {
            return;
        };
        let Editor::Tags { key } = &overlay.editor else {
            return;
        };
        let key = key.clone().unwrap_or_default();
        let value = tags.get(&key).map(str::to_string);
        self.tag_edit.pending_tag_edit_open = Some(crate::PendingTagEditOpen {
            features: vec![popup.target],
            original_key: key.clone(),
            original_value: value.clone().unwrap_or_default(),
            select: if key.is_empty() {
                osm_gpui::ui::tag_edit::TagEditField::None
            } else {
                osm_gpui::ui::tag_edit::TagEditField::Value
            },
            is_add: value.is_none(),
        });
        self.overlay.popup = None;
        cx.notify();
    }

    /// A bare number key while the popup is open picks an answer: 1–9 in a
    /// list; 1–4 for the left side and 5–8 for the right; 1 opens the tag
    /// editor. Returns whether the key was used.
    pub(crate) fn overlay_key(
        &mut self,
        key: &str,
        modifiers: gpui::Modifiers,
        cx: &mut Context<Self>,
    ) -> bool {
        if modifiers.platform || modifiers.control || modifiers.alt || modifiers.shift {
            return false;
        }
        let Some(n) = key.parse::<usize>().ok().filter(|n| (1..=9).contains(n)) else {
            return false;
        };
        let Some((overlay, _, _)) = self.live_overlay_popup() else {
            return false;
        };
        match &overlay.editor {
            Editor::Choices(choices) if n <= choices.len() => self.overlay_choose(n - 1, cx),
            Editor::Sides { .. } if n <= 8 => {
                let side = Side::ALL[(n - 1) % 4];
                self.overlay_set_side(n <= 4, side, cx);
            }
            Editor::Tags { .. } if n == 1 => self.overlay_edit_tags(cx),
            _ => return false,
        }
        true
    }

    /// The legend in the map's top-left corner while an overlay is on.
    pub(crate) fn render_overlay_legend(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let overlay = map_overlay::active()?;
        let values = map_overlay::active_values();
        let rows = overlay.legend(&values).into_iter().map(|(label, rgb)| {
            h_flex()
                .gap_1p5()
                .items_center()
                .child(div().w(px(14.0)).h(px(4.0)).rounded_sm().bg(color(rgb)))
                .child(div().child(label))
        });
        Some(
            v_flex()
                .id("overlay-legend")
                .absolute()
                .left(px(12.0))
                .top(px(12.0))
                .max_h(px(420.0))
                .overflow_y_scroll()
                .p_2()
                .gap_0p5()
                .bg(cx.theme().popover.opacity(0.92))
                .border_1()
                .border_color(cx.theme().border)
                .rounded_md()
                .text_size(muted_text_size())
                .text_color(cx.theme().popover_foreground)
                .child(
                    div()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(overlay.name.get()),
                )
                .children(rows)
                .into_any_element(),
        )
    }

    /// One answer button: its number key, a swatch, the label; outlined in
    /// its colour when it is the current answer.
    fn overlay_button(
        &self,
        id: impl Into<gpui::ElementId>,
        key: usize,
        look: AnswerLook,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let AnswerLook {
            label,
            rgb,
            current,
        } = look;
        let theme = cx.theme().clone();
        h_flex()
            .id(id.into())
            .gap_2()
            .items_center()
            .px_2()
            .py_1()
            .min_w(px(132.0))
            .rounded_md()
            .border_1()
            .border_color(if current { color(rgb) } else { theme.border })
            .when(current, |d| d.bg(color(rgb).opacity(0.18)))
            .hover(|d| d.bg(theme.accent))
            .cursor_pointer()
            .child(
                div()
                    .w(px(16.0))
                    .text_size(muted_text_size())
                    .text_color(theme.muted_foreground)
                    .child(key.to_string()),
            )
            .child(div().size(px(10.0)).rounded_full().bg(color(rgb)))
            .child(div().child(label))
            .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
            .into_any_element()
    }

    fn overlay_sides_body(&self, key: &str, tags: &Tags, cx: &mut Context<Self>) -> AnyElement {
        let sides = map_overlay::read_sides(tags, key);
        let column = |left: bool, cx: &mut Context<Self>| {
            let (now, first_key, heading, id) = if left {
                (sides.left, 1, tr!("overlay.side.left"), "overlay-left")
            } else {
                (sides.right, 5, tr!("overlay.side.right"), "overlay-right")
            };
            let muted = cx.theme().muted_foreground;
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_size(muted_text_size())
                        .text_color(muted)
                        .child(heading),
                )
                .children(Side::ALL.into_iter().enumerate().map(|(i, side)| {
                    self.overlay_button(
                        (id, i),
                        first_key + i,
                        AnswerLook {
                            label: tr!(side.label()),
                            rgb: side.color(),
                            current: now == side,
                        },
                        cx,
                        move |this, cx| this.overlay_set_side(left, side, cx),
                    )
                }))
        };
        let left = column(true, cx);
        let right = column(false, cx);
        v_flex()
            .gap_1()
            .child(h_flex().gap_3().items_start().child(left).child(right))
            .child(
                div()
                    .text_size(muted_text_size())
                    .text_color(cx.theme().muted_foreground)
                    .child(tr!("overlay.side.hint")),
            )
            .into_any_element()
    }

    /// The popup body of an overlay without answer buttons: the overlay
    /// key's value (or that it has none) and a button into the tag editor.
    fn overlay_tags_body(
        &self,
        overlay: &Overlay,
        key: Option<&str>,
        tags: &Tags,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (line, rgb, label) = match key {
            Some(key) => match tags.get(key) {
                Some(v) => (
                    format!("{key} = {v}"),
                    overlay.color_of(tags),
                    tr!("overlay.tags.edit_key", key = key),
                ),
                None => (
                    tr!("overlay.tags.not_set", key = key).to_string(),
                    Some(map_overlay::MISSING),
                    tr!("overlay.tags.add_key", key = key),
                ),
            },
            None => (String::new(), None, tr!("overlay.tags.edit")),
        };
        v_flex()
            .gap_1()
            .when(!line.is_empty(), |d| {
                d.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .children(rgb.map(|c| div().size(px(10.0)).rounded_full().bg(color(c))))
                        .child(div().font_family("monospace").child(line)),
                )
            })
            .child(self.overlay_button(
                "overlay-edit-tags",
                1,
                AnswerLook {
                    label,
                    rgb: 0x64d2ff,
                    current: false,
                },
                cx,
                |this, cx| this.overlay_edit_tags(cx),
            ))
            .into_any_element()
    }

    /// The answer popup beside the clicked feature, if one is open.
    pub(crate) fn render_overlay_popup(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (overlay, popup, tags) = self.live_overlay_popup()?;
        let title = match tags.get("name") {
            Some(name) => name.to_string(),
            None => tags
                .sorted()
                .into_iter()
                .find(|(k, _)| {
                    [
                        "highway", "amenity", "shop", "building", "leisure", "natural",
                    ]
                    .contains(&k.as_str())
                })
                .map(|(k, v)| format!("{k}={v}"))
                .unwrap_or_default(),
        };
        let body: AnyElement = match &overlay.editor {
            Editor::Choices(choices) => v_flex()
                .gap_1()
                .children(choices.iter().enumerate().map(|(i, choice)| {
                    self.overlay_button(
                        ("overlay-choice", i),
                        i + 1,
                        AnswerLook {
                            label: choice.label.get().into(),
                            rgb: choice.color,
                            current: choice.is_current(&tags),
                        },
                        cx,
                        move |this, cx| this.overlay_choose(i, cx),
                    )
                }))
                .into_any_element(),
            Editor::Sides { key } => self.overlay_sides_body(key, &tags, cx),
            Editor::Tags { key } => self.overlay_tags_body(&overlay, key.as_deref(), &tags, cx),
        };
        let theme = cx.theme();
        let screen = self.viewport.geo_to_screen(popup.at);
        let origin = self.map_origin_in_window();
        let position = gpui::point(
            origin.x + screen.x + px(POPUP_GAP),
            origin.y + screen.y + px(POPUP_GAP),
        );
        Some(
            gpui::deferred(
                gpui::anchored()
                    .position(position)
                    .snap_to_window_with_margin(px(8.0))
                    .child(
                        v_flex()
                            .id("overlay-popup")
                            .occlude()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .p_2()
                            .gap_2()
                            .bg(theme.popover)
                            .border_1()
                            .border_color(theme.border)
                            .rounded_lg()
                            .shadow_lg()
                            .text_color(theme.popover_foreground)
                            .child(
                                v_flex()
                                    .child(
                                        div()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .child(overlay.name.get()),
                                    )
                                    .child(
                                        div()
                                            .text_size(muted_text_size())
                                            .text_color(theme.muted_foreground)
                                            .child(title),
                                    ),
                            )
                            .child(body),
                    ),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }
}
