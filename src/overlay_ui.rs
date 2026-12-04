//! Map overlays in the window (`osm_gpui::map_overlay` holds the overlays):
//! View > Overlay turns one on, the map is redrawn in its colours with a
//! legend in the corner, clicks only select the features it asks about, and
//! a click on one opens a small popup beside it to set the answer, by mouse
//! or by number key.

use std::collections::HashMap;

use gpui::{div, prelude::*, px, AnyElement, Context, Hsla, MouseButton, Window};
use gpui_component::{h_flex, v_flex, ActiveTheme as _};
use schemars::JsonSchema;
use serde::Deserialize;

use osm_gpui::coordinates::LatLon;
use osm_gpui::ids::WayId;
use osm_gpui::map_overlay::{self, Editor, Overlay, Side};
use osm_gpui::selection::{FeatureKind, FeatureRef};
use osm_gpui::tags::Tags;
use osm_gpui::tr;
use osm_gpui::ui::style::muted_text_size;

use crate::MapViewer;

/// Turn a map overlay on by id (`lit`, `sidewalks`, `surface`), or off with
/// none: View > Overlay, and `action SetOverlay {"overlay":"lit"}` in scripts.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, gpui::Action)]
#[action(namespace = osm_gpui)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetOverlay {
    #[serde(default)]
    pub overlay: Option<String>,
}

/// The open answer popup: the feature it edits and where it was clicked.
#[derive(Clone, Copy, Debug)]
pub(crate) struct OverlayPopup {
    target: FeatureRef,
    at: LatLon,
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
        self.overlay_popup = None;
        match map_overlay::active() {
            Some(o) => {
                let name = tr!(o.name);
                self.set_status(tr!("overlay.status.on", name = name));
            }
            None => self.set_status(tr!("overlay.status.off")),
        }
        self.apply_map_style(cx);
        let (center, state) = self.imagery_menu_context();
        crate::menu::rebuild_menus(&mut *cx, center, state, self.menu_toggles());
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
        self.overlay_popup = match self.selected.as_slice() {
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
    fn live_overlay_popup(&self) -> Option<(&'static Overlay, OverlayPopup, Tags)> {
        let overlay = map_overlay::active()?;
        let popup = self.overlay_popup?;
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
        let values = choice
            .tags
            .iter()
            .map(|(k, v)| (k.to_string(), v.map(str::to_string)))
            .collect();
        self.overlay_write(popup.target, values, cx);
    }

    fn overlay_set_side(&mut self, left: bool, side: Side, cx: &mut Context<Self>) {
        let Some((overlay, popup, tags)) = self.live_overlay_popup() else {
            return;
        };
        let Editor::Sides { key } = overlay.editor else {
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

    /// A bare number key while the popup is open picks an answer: 1–9 in a
    /// list; 1–4 for the left side and 5–8 for the right. Returns whether
    /// the key was used.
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
        match overlay.editor {
            Editor::Choices(choices) if n <= choices.len() => self.overlay_choose(n - 1, cx),
            Editor::Sides { .. } if n <= 8 => {
                let side = Side::ALL[(n - 1) % 4];
                self.overlay_set_side(n <= 4, side, cx);
            }
            _ => return false,
        }
        true
    }

    /// The legend in the map's top-left corner while an overlay is on.
    pub(crate) fn render_overlay_legend(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let overlay = map_overlay::active()?;
        let rows = overlay.legend().into_iter().map(|(label, rgb)| {
            h_flex()
                .gap_1p5()
                .items_center()
                .child(div().w(px(14.0)).h(px(4.0)).rounded_sm().bg(color(rgb)))
                .child(div().child(tr!(label)))
        });
        Some(
            v_flex()
                .id("overlay-legend")
                .absolute()
                .left(px(12.0))
                .top(px(12.0))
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
                        .child(tr!("overlay.legend.title", name = tr!(overlay.name))),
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

    /// The answer popup beside the clicked feature, if one is open.
    pub(crate) fn render_overlay_popup(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (overlay, popup, tags) = self.live_overlay_popup()?;
        let title = match tags.get("name") {
            Some(name) => name.to_string(),
            None => tags
                .get("highway")
                .map(|h| format!("highway={h}"))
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
                            label: tr!(choice.label),
                            rgb: choice.color,
                            current: choice.is_current(&tags),
                        },
                        cx,
                        move |this, cx| this.overlay_choose(i, cx),
                    )
                }))
                .into_any_element(),
            Editor::Sides { key } => {
                let sides = map_overlay::read_sides(&tags, key);
                let column = |left: bool, cx: &mut Context<Self>| {
                    let (now, first_key, heading) = if left {
                        (sides.left, 1, tr!("overlay.side.left"))
                    } else {
                        (sides.right, 5, tr!("overlay.side.right"))
                    };
                    v_flex()
                        .gap_1()
                        .child(
                            div()
                                .text_size(muted_text_size())
                                .text_color(cx.theme().muted_foreground)
                                .child(heading),
                        )
                        .children(Side::ALL.into_iter().enumerate().map(|(i, side)| {
                            self.overlay_button(
                                (
                                    if left {
                                        "overlay-left"
                                    } else {
                                        "overlay-right"
                                    },
                                    i,
                                ),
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
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_3()
                            .items_start()
                            .child(column(true, cx))
                            .child(column(false, cx)),
                    )
                    .child(
                        div()
                            .text_size(muted_text_size())
                            .text_color(cx.theme().muted_foreground)
                            .child(tr!("overlay.side.hint")),
                    )
                    .into_any_element()
            }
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
                                            .child(tr!(overlay.name)),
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
