//! The building-part tools of the tilted map, as in the `building-3d`
//! extension, armed from the side panel with a building or part selected:
//!
//! - **Split across**: click two points on its roof; the line through them
//!   cuts it in two parts.
//! - **Split at height**: click one of its walls; it is cut into a lower
//!   and an upper part at the height clicked.
//! - **Add part**: click two opposite corners, on a roof or on the ground;
//!   a 3 m part is drawn there, lined up with the selected building.
//!
//! A tool is used up by its edit (one undo step); Escape drops it. While it
//! is armed it takes left clicks on the map, so nothing else is selected.

use gpui::{Pixels, Point, Window};
use osm_gpui::coordinates::lat_lon_to_mercator;
use osm_gpui::ids::WayId;
use osm_gpui::interaction::DRAG_THRESHOLD;
use osm_gpui::layers::LayerId;
use osm_gpui::map3d::buildings::{Face, SolidId};
use osm_gpui::map3d::edit::{dominant_angle, format_height, rectangle, Pt};
use osm_gpui::map3d::part_ops::{self, PartError};
use osm_gpui::selection::{FeatureKind, FeatureRef};
use osm_gpui::tr;

use super::preview::{blue, line_width, stroke_polyline, PreviewFrame};
use crate::selection_actions::record_edit;
use crate::undo::{EditLabel, UndoableAction};
use crate::MapViewer;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PartToolKind {
    SplitAcross,
    SplitHeight,
    AddPart,
}

/// An armed part tool.
pub(crate) struct PartTool {
    layer_id: LayerId,
    /// The selected building or part it works on.
    way: i64,
    kind: PartToolKind,
    /// The first click so far: Mercator x, y and height in Mercator
    /// meters; for Add part, with the way it stands on (if any).
    first: Option<([f64; 3], Option<i64>)>,
    /// Where the left button went down, while it is down.
    down: Option<Point<Pixels>>,
}

/// Where the ray through screen point `pt` meets the level plane at height
/// `z` (Mercator meters).
fn on_plane(view: &MapViewer, pt: Point<Pixels>, z: f64) -> Option<Pt> {
    let (o, d) = view.viewport.projector().ray(pt.x.as_f32(), pt.y.as_f32());
    if d[2].abs() < 1e-12 {
        return None;
    }
    let t = (z - o[2]) / d[2];
    (t > 0.0).then(|| (o[0] + d[0] * t, o[1] + d[1] * t))
}

fn error_text(e: PartError) -> String {
    match e {
        PartError::NotAClosedWay => tr!("parts.not_closed").to_string(),
        PartError::SplitMisses => tr!("parts.split_misses").to_string(),
        PartError::SplitTooMany => tr!("parts.split_too_many").to_string(),
        PartError::HeightOutside => tr!("parts.split_height_outside").to_string(),
        PartError::Refused(m) => m,
    }
}

impl MapViewer {
    /// The selected building or part a part tool would work on: the one
    /// selected way of the active layer, drawn as a solid on the tilted map.
    pub(crate) fn part_tool_target(&self) -> Option<(LayerId, i64)> {
        if !self.viewport.is_perspective() || self.selected.len() != 1 {
            return None;
        }
        let f = self.selected[0];
        let layer_id = self.active_layer?;
        if f.layer_id != layer_id || f.kind != FeatureKind::Way {
            return None;
        }
        let osm = self.layer_manager.find_layer(layer_id)?.as_osm()?;
        osm.building_heights(SolidId::way(f.id))
            .map(|_| (layer_id, f.id))
    }

    /// Arm `kind` on the selected building or part.
    pub(crate) fn arm_part_tool(&mut self, kind: PartToolKind) {
        let Some((layer_id, way)) = self.part_tool_target() else {
            return;
        };
        self.pointer.part_tool = Some(PartTool {
            layer_id,
            way,
            kind,
            first: None,
            down: None,
        });
        self.set_status(self.part_tool_hint().unwrap_or_default());
    }

    pub(crate) fn armed_part_tool(&self) -> Option<PartToolKind> {
        self.pointer.part_tool.as_ref().map(|t| t.kind)
    }

    /// What the armed tool wants next, for the status bar.
    pub(crate) fn part_tool_hint(&self) -> Option<String> {
        let t = self.pointer.part_tool.as_ref()?;
        Some(
            match (t.kind, t.first.is_some()) {
                (PartToolKind::SplitAcross, false) => tr!("parts.hint_split_first"),
                (PartToolKind::SplitAcross, true) => tr!("parts.hint_split_second"),
                (PartToolKind::SplitHeight, _) => tr!("parts.hint_split_height"),
                (PartToolKind::AddPart, false) => tr!("parts.hint_add_first"),
                (PartToolKind::AddPart, true) => tr!("parts.hint_add_second"),
            }
            .to_string(),
        )
    }

    /// Drop the armed tool. Returns whether there was one.
    pub(crate) fn cancel_part_tool(&mut self) -> bool {
        self.pointer.part_tool.take().is_some()
    }

    /// A left press while a tool is armed: the tool takes it.
    pub(crate) fn part_tool_press(&mut self, position: Point<Pixels>) -> bool {
        let Some(tool) = self.pointer.part_tool.as_mut() else {
            return false;
        };
        tool.down = Some(position);
        self.pointer.interaction = osm_gpui::interaction::Interaction::Idle;
        true
    }

    /// The left button came up. Returns whether an armed tool took it: a
    /// click (no drag) is the tool's next point.
    pub(crate) fn part_tool_release(&mut self, up_pos: Point<Pixels>) -> bool {
        let Some(tool) = self.pointer.part_tool.as_mut() else {
            return false;
        };
        let Some(down) = tool.down.take() else {
            return false;
        };
        let (dx, dy) = (
            up_pos.x.as_f32() - down.x.as_f32(),
            up_pos.y.as_f32() - down.y.as_f32(),
        );
        if dx.hypot(dy) >= DRAG_THRESHOLD {
            return true;
        }
        if !self.viewport.is_perspective() {
            self.cancel_part_tool();
            return true;
        }
        self.part_tool_click(up_pos);
        true
    }

    fn part_tool_osm(&self, layer_id: LayerId) -> Option<&osm_gpui::layers::osm_layer::OsmLayer> {
        self.layer_manager.find_layer(layer_id)?.as_osm()
    }

    fn part_tool_click(&mut self, pt: Point<Pixels>) {
        let Some(tool) = self.pointer.part_tool.as_ref() else {
            return;
        };
        let (layer_id, way, kind, first) = (tool.layer_id, tool.way, tool.kind, tool.first);
        let Some(osm) = self.part_tool_osm(layer_id) else {
            self.cancel_part_tool();
            return;
        };
        let merc_per_m = osm.building_merc_per_m();
        let Some(heights) = osm.building_heights(SolidId::way(way)) else {
            self.cancel_part_tool();
            return;
        };
        let pick = osm.pick_building(&self.viewport, pt);
        match kind {
            PartToolKind::SplitAcross => {
                let z = heights.top * merc_per_m;
                let Some(at) = on_plane(self, pt, z) else {
                    return;
                };
                match first {
                    None => {
                        if let Some(t) = self.pointer.part_tool.as_mut() {
                            t.first = Some(([at.0, at.1, z], None));
                        }
                        self.set_status(self.part_tool_hint().unwrap_or_default());
                    }
                    Some((p, _)) => {
                        let snap = 0.05 * merc_per_m;
                        self.run_part_edit(layer_id, tr!("parts.done_split").to_string(), |rec| {
                            part_ops::split_across(rec, WayId(way), (p[0], p[1]), at, snap)
                        });
                    }
                }
            }
            PartToolKind::SplitHeight => {
                let Some(p) =
                    pick.filter(|p| p.id() == SolidId::way(way) && matches!(p.face, Face::Wall(_)))
                else {
                    self.set_status(tr!("parts.hint_split_height_wall"));
                    return;
                };
                let at = (p.at[2] / merc_per_m * 10.0).round() / 10.0;
                self.run_part_edit(
                    layer_id,
                    tr!("parts.done_split_height", height = format_height(at)).to_string(),
                    |rec| part_ops::split_at(rec, WayId(way), heights, at),
                );
            }
            PartToolKind::AddPart => match first {
                None => {
                    // On a roof the part stands on it; anywhere else, on
                    // the ground.
                    let (z, on) = match pick {
                        Some(p) if p.face == Face::Roof => {
                            (p.at[2], (!p.relation).then_some(p.way))
                        }
                        _ => (0.0, None),
                    };
                    let Some(at) = on_plane(self, pt, z) else {
                        return;
                    };
                    if let Some(t) = self.pointer.part_tool.as_mut() {
                        t.first = Some(([at.0, at.1, z], on));
                    }
                    self.set_status(self.part_tool_hint().unwrap_or_default());
                }
                Some((p, on)) => {
                    let Some(corners) = self.part_rectangle(layer_id, way, p, pt) else {
                        return;
                    };
                    let base_m = p[2] / merc_per_m;
                    let context = Some(WayId(on.unwrap_or(way)));
                    self.run_part_edit(layer_id, tr!("parts.done_add").to_string(), |rec| {
                        part_ops::new_part(rec, context, corners, base_m)
                    });
                }
            },
        }
    }

    /// The rectangle from the first corner `first` to where the pointer at
    /// `pt` meets its level, lined up with way `way`.
    fn part_rectangle(
        &self,
        layer_id: LayerId,
        way: i64,
        first: [f64; 3],
        pt: Point<Pixels>,
    ) -> Option<[Pt; 4]> {
        let end = on_plane(self, pt, first[2])?;
        let angle = self
            .way_ring_mercator(layer_id, way)
            .map_or(0.0, |r| dominant_angle(&r));
        let r = rectangle((first[0], first[1]), end, angle);
        // Not a degenerate sliver.
        let (w, h) = (
            (r[1].0 - r[0].0).hypot(r[1].1 - r[0].1),
            (r[3].0 - r[0].0).hypot(r[3].1 - r[0].1),
        );
        (w > 1e-3 && h > 1e-3).then_some(r)
    }

    /// Way `way`'s ring as Mercator points (open).
    fn way_ring_mercator(&self, layer_id: LayerId, way: i64) -> Option<Vec<Pt>> {
        let editable = self.layer_manager.find_layer(layer_id)?.as_editable()?;
        let ids = editable.way_node_ids(WayId(way))?;
        let n = if ids.len() > 1 && ids.first() == ids.last() {
            ids.len() - 1
        } else {
            ids.len()
        };
        ids[..n]
            .iter()
            .map(|id| {
                let m = lat_lon_to_mercator(editable.node_lat_lon(*id)?);
                Some((m.x, m.y))
            })
            .collect()
    }

    /// Run a part edit as one undo step labelled `label`, select what it
    /// returns and drop the tool; a refusal is shown in the status bar and
    /// keeps the tool armed.
    pub(crate) fn run_part_edit(
        &mut self,
        layer_id: LayerId,
        label: String,
        edit: impl FnOnce(&mut osm_gpui::edit_ops::Recording<'_>) -> Result<WayId, PartError>,
    ) {
        if self.refuse_edit_during_upload() {
            return;
        }
        let Some(editable) = self
            .layer_manager
            .find_layer_mut(layer_id)
            .and_then(|l| l.as_editable_mut())
        else {
            return;
        };
        match record_edit(layer_id, editable, |rec| edit(rec).map_err(error_text)) {
            Ok((select, ops)) if !ops.is_empty() => {
                let feature = FeatureRef {
                    layer_id,
                    kind: FeatureKind::Way,
                    id: select.get(),
                };
                self.undo_stack.push(
                    UndoableAction::edit(layer_id, EditLabel::Text(label.clone()), ops)
                        .selecting(vec![feature]),
                );
                self.cancel_part_tool();
                self.set_selection(vec![feature]);
                self.set_status(label);
            }
            Ok(_) => {
                self.cancel_part_tool();
            }
            Err(message) => {
                if let Some(t) = self.pointer.part_tool.as_mut() {
                    t.first = None;
                }
                self.set_status(message);
            }
        }
    }

    /// The side panel's row of part tools, for a selected building or part
    /// on the tilted map; the armed one is highlighted, and clicking it
    /// again drops it.
    pub(crate) fn render_part_tools(
        &self,
        cx: &mut gpui::Context<Self>,
    ) -> Option<gpui::AnyElement> {
        use gpui::{div, prelude::*};
        use gpui_component::button::{Button, ButtonVariants as _};
        use gpui_component::Sizable;

        self.part_tool_target()?;
        let armed = self.armed_part_tool();
        let button = |id: &'static str, label: gpui::SharedString, hint, kind: PartToolKind| {
            let b = Button::new(id).label(label).tooltip(hint).small();
            let b = if armed == Some(kind) {
                b.primary()
            } else {
                b.ghost()
            };
            b.on_click(cx.listener(move |this: &mut MapViewer, _, _, cx| {
                if this.armed_part_tool() == Some(kind) {
                    this.cancel_part_tool();
                } else {
                    this.arm_part_tool(kind);
                }
                cx.notify();
            }))
        };
        Some(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_1()
                .px_2()
                .py_1()
                .child(button(
                    "part-tool-split",
                    tr!("parts.split"),
                    tr!("parts.split_tooltip"),
                    PartToolKind::SplitAcross,
                ))
                .child(button(
                    "part-tool-split-height",
                    tr!("parts.split_height"),
                    tr!("parts.split_height_tooltip"),
                    PartToolKind::SplitHeight,
                ))
                .child(button(
                    "part-tool-add",
                    tr!("parts.add"),
                    tr!("parts.add_tooltip"),
                    PartToolKind::AddPart,
                ))
                .into_any_element(),
        )
    }

    /// The armed tool's live preview: the cut line on the roof, the cut
    /// around the walls at the pointer's height, or the part's outline.
    pub(crate) fn paint_part_tool_preview(&self, frame: &PreviewFrame<'_>, window: &mut Window) {
        let Some(tool) = self.pointer.part_tool.as_ref() else {
            return;
        };
        let Some(mouse) = self.pointer.last_mouse_pos else {
            return;
        };
        if !self.viewport.is_perspective() {
            return;
        }
        let Some(osm) = self.part_tool_osm(tool.layer_id) else {
            return;
        };
        let merc_per_m = osm.building_merc_per_m();
        let proj = self.viewport.projector();
        let screen = |p: Pt, z: f64| {
            let (x, y) = proj.to_screen_3d(p.0, p.1, z);
            frame.pixels((f64::from(x), f64::from(y)))
        };
        let ring_at = |ring: &[Pt], z: f64| {
            ring.iter()
                .chain(ring.first())
                .map(|&p| screen(p, z))
                .collect::<Vec<_>>()
        };
        match tool.kind {
            PartToolKind::SplitAcross => {
                let Some((p, _)) = tool.first else {
                    return;
                };
                let Some(at) = on_plane(self, mouse, p[2]) else {
                    return;
                };
                // The cut line, run on across the roof both ways.
                let (dx, dy) = (at.0 - p[0], at.1 - p[1]);
                let len = dx.hypot(dy);
                if len < 1e-9 {
                    return;
                }
                let reach = 200.0 * merc_per_m / len;
                let a = (p[0] - dx * reach, p[1] - dy * reach);
                let b = (p[0] + dx * (1.0 + reach), p[1] + dy * (1.0 + reach));
                let clipped = self
                    .way_ring_mercator(tool.layer_id, tool.way)
                    .and_then(|ring| clip_to_ring(&ring, a, b));
                if let Some((a, b)) = clipped {
                    stroke_polyline(
                        window,
                        [screen(a, p[2]), screen(b, p[2])],
                        line_width(),
                        blue(),
                    );
                }
            }
            PartToolKind::SplitHeight => {
                let Some(pick) = osm.pick_building(&self.viewport, mouse).filter(|p| {
                    p.id() == SolidId::way(tool.way) && matches!(p.face, Face::Wall(_))
                }) else {
                    return;
                };
                let z = (pick.at[2] / merc_per_m * 10.0).round() / 10.0 * merc_per_m;
                if let Some(ring) = self.way_ring_mercator(tool.layer_id, tool.way) {
                    stroke_polyline(window, ring_at(&ring, z), line_width(), blue());
                }
            }
            PartToolKind::AddPart => {
                let Some((p, _)) = tool.first else {
                    return;
                };
                if let Some(r) = self.part_rectangle(tool.layer_id, tool.way, p, mouse) {
                    stroke_polyline(window, ring_at(&r, p[2]), line_width(), blue());
                }
            }
        }
    }
}

/// The stretch of segment `a`–`b` inside `ring` (open), from its first
/// crossing to its last: where a cut along it would run.
fn clip_to_ring(ring: &[Pt], a: Pt, b: Pt) -> Option<(Pt, Pt)> {
    let n = ring.len();
    let d = (b.0 - a.0, b.1 - a.1);
    let mut ts: Vec<f64> = Vec::new();
    for i in 0..n {
        let (p, q) = (ring[i], ring[(i + 1) % n]);
        let e = (q.0 - p.0, q.1 - p.1);
        let den = d.0 * e.1 - d.1 * e.0;
        if den.abs() < 1e-12 {
            continue;
        }
        let w = (p.0 - a.0, p.1 - a.1);
        let t = (w.0 * e.1 - w.1 * e.0) / den;
        let u = (w.0 * d.1 - w.1 * d.0) / den;
        if (0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u) {
            ts.push(t);
        }
    }
    let lo = ts.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = ts.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    (ts.len() >= 2).then_some((
        (a.0 + d.0 * lo, a.1 + d.1 * lo),
        (a.0 + d.0 * hi, a.1 + d.1 * hi),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cut_preview_spans_the_footprint() {
        let sq = [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)];
        let (a, b) = clip_to_ring(&sq, (-5.0, 5.0), (15.0, 5.0)).unwrap();
        assert!((a.0 - 0.0).abs() < 1e-9 && (b.0 - 10.0).abs() < 1e-9);
        assert!(clip_to_ring(&sq, (-5.0, 20.0), (15.0, 20.0)).is_none());
    }
}
