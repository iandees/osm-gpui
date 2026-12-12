//! Reshaping a building by dragging it on the tilted map, as in the
//! `building-3d` extension. In Select mode, on a selected building or part:
//!
//! - drag its roof up or down to change its `height`; hold Shift to lift
//!   the whole part (`min_height` and `height` together);
//! - drag the underside of a raised part to change its `min_height`;
//! - drag a wall out or in to push or pull that side of its footprint (as
//!   Extrude mode does: a whole side of a rectangle stays a rectangle, part
//!   of a longer side becomes a bump or a notch); hold Cmd (Ctrl) to slide
//!   the side's two corners without adding nodes.
//!
//! The part is drawn in its new shape while dragging, and the release
//! writes the change as one undo step.

use gpui::{Pixels, Point};
use osm_gpui::coordinates::{lat_lon_to_mercator, mercator_to_lat_lon, Mercator};
use osm_gpui::extrude::{plan_extrude, ExtrudeKind, ExtrudePlan, PlanNode, SegmentNode};
use osm_gpui::ids::WayId;
use osm_gpui::interaction::DRAG_THRESHOLD;
use osm_gpui::layers::osm_layer::BuildingPreview;
use osm_gpui::layers::LayerId;
use osm_gpui::map3d::buildings::{Face, SolidId};
use osm_gpui::map3d::edit::{
    apply_vertical, drag_height, format_height, grabbed, retag_heights, snap_height, Heights,
    VerticalEdit,
};
use osm_gpui::selection::{FeatureKind, FeatureRef};

use crate::selection_actions::{record_edit, refused};
use crate::undo::{EditLabel, UndoableAction};
use crate::MapViewer;

/// Other buildings' heights within this many metres pull a drag onto them.
const SNAP_TOLERANCE_M: f64 = 0.5;
/// How far around the part (metres) other buildings count for snapping.
const SNAP_REACH_M: f64 = 60.0;
/// Wall drags move by whole multiples of this (metres).
const WALL_STEP_M: f64 = 0.1;

/// What a building drag changes.
enum Grab {
    /// The roof or underside: heights.
    Vertical {
        edit: VerticalEdit,
        current: Heights,
    },
    /// A wall: the footprint, by an extrude of way segment `segment`.
    Wall {
        segment: usize,
        kind: ExtrudeKind,
        /// The way's nodes, at Mercator positions.
        nodes: Vec<SegmentNode>,
        /// The extrude for the pointer's current position, and how far it
        /// moves the wall (metres, + outward along the segment normal).
        plan: Option<(ExtrudePlan, f64)>,
    },
}

/// A grabbed roof, underside or wall.
pub(crate) struct HeightDrag {
    layer_id: LayerId,
    way: SolidId,
    grab: Grab,
    /// The point grabbed: Mercator x, y and height in Mercator meters.
    anchor: [f64; 3],
    merc_per_m: f64,
    start: Heights,
    down: Point<Pixels>,
    moved: bool,
}

/// The kind of feature a solid is drawn for.
pub(crate) fn solid_kind(id: SolidId) -> FeatureKind {
    if id.relation {
        FeatureKind::Relation
    } else {
        FeatureKind::Way
    }
}

/// Distance from `p` to segment `a`–`b`.
fn segment_distance(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len_sq = dx * dx + dy * dy;
    let t = if len_sq <= f64::EPSILON {
        0.0
    } else {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len_sq).clamp(0.0, 1.0)
    };
    (p.0 - a.0 - t * dx).hypot(p.1 - a.1 - t * dy)
}

/// The segment of `nodes` (index of its first node) nearest `p`.
fn nearest_segment(nodes: &[SegmentNode], p: (f64, f64)) -> Option<usize> {
    (0..nodes.len().saturating_sub(1))
        .filter(|&i| nodes[i].id != nodes[i + 1].id)
        .min_by(|&i, &j| {
            let d = |k: usize| segment_distance(p, nodes[k].pos, nodes[k + 1].pos);
            d(i).total_cmp(&d(j))
        })
}

/// Where the ray `origin + t·dir` meets the level plane at height `z`.
fn ray_at_height(origin: [f64; 3], dir: [f64; 3], z: f64) -> Option<(f64, f64)> {
    if dir[2].abs() < 1e-12 {
        return None;
    }
    let t = (z - origin[2]) / dir[2];
    (t > 0.0).then(|| (origin[0] + dir[0] * t, origin[1] + dir[1] * t))
}

/// The drag `(dx, dy)` along the normal of segment `a`–`b`, rounded to
/// whole `step`s; with the signed length of that normal component (in the
/// same units).
fn stepped_normal_drag(
    a: (f64, f64),
    b: (f64, f64),
    drag: (f64, f64),
    step: f64,
) -> Option<((f64, f64), f64)> {
    let (ex, ey) = (b.0 - a.0, b.1 - a.1);
    let len = ex.hypot(ey);
    if len <= f64::EPSILON || step <= 0.0 {
        return None;
    }
    let n = (-ey / len, ex / len);
    let t = ((drag.0 * n.0 + drag.1 * n.1) / step).round() * step;
    Some(((n.0 * t, n.1 * t), t))
}

/// What a wall drag of `moved_m` metres (+ outward) is called.
fn wall_label(moved_m: f64) -> String {
    if moved_m >= 0.0 {
        osm_gpui::tr!("parts.wall_out", distance = format_height(moved_m)).to_string()
    } else {
        osm_gpui::tr!("parts.wall_in", distance = format_height(-moved_m)).to_string()
    }
}

/// The ring the way would have after `plan` (closed, Mercator).
fn planned_ring(plan: &ExtrudePlan, nodes: &[SegmentNode]) -> Vec<[f64; 2]> {
    plan.nodes
        .iter()
        .filter_map(|n| match *n {
            PlanNode::New(i) => plan.new_nodes.get(i).copied(),
            PlanNode::Existing(id) => plan
                .moved
                .iter()
                .find(|m| m.0 == id)
                .map(|m| m.1)
                .or_else(|| nodes.iter().find(|n| n.id == id).map(|n| n.pos)),
        })
        .map(|(x, y)| [x, y])
        .collect()
}

impl MapViewer {
    /// A Select-mode press on the roof, underside or a wall of a selected
    /// building on the tilted map starts a building drag. Returns whether
    /// it did.
    pub(crate) fn height_drag_press(
        &mut self,
        position: Point<Pixels>,
        modifiers: gpui::Modifiers,
    ) -> bool {
        self.pointer.height_drag = None;
        if !self.viewport.is_perspective() {
            return false;
        }
        let Some(layer_id) = self.active_layer else {
            return false;
        };
        let Some(osm) = self
            .layer_manager
            .find_layer(layer_id)
            .and_then(|l| l.as_osm())
        else {
            return false;
        };
        let Some(pick) = osm.pick_building(&self.viewport, position) else {
            return false;
        };
        let kind = solid_kind(pick.id());
        let selected = self
            .selected
            .iter()
            .any(|f| f.layer_id == layer_id && f.kind == kind && f.id == pick.way);
        if !selected {
            return false;
        }
        let Some(start) = osm.building_heights(pick.id()) else {
            return false;
        };
        let merc_per_m = osm.building_merc_per_m();
        let grab = match pick.face {
            Face::Roof if modifiers.shift => Grab::Vertical {
                edit: VerticalEdit::Lift,
                current: start,
            },
            Face::Roof => Grab::Vertical {
                edit: VerticalEdit::Top,
                current: start,
            },
            Face::Bottom => Grab::Vertical {
                edit: VerticalEdit::Bottom,
                current: start,
            },
            // A multipolygon's rings are assembled from its member ways:
            // its walls are reshaped by editing those, not dragged here.
            Face::Wall(_) if pick.relation => return false,
            Face::Wall(_) => {
                let Some(nodes) = self.extrude_nodes(layer_id, WayId(pick.way), |ll| {
                    let m = lat_lon_to_mercator(ll);
                    (m.x, m.y)
                }) else {
                    return false;
                };
                let Some(segment) = nearest_segment(&nodes, (pick.at[0], pick.at[1])) else {
                    return false;
                };
                Grab::Wall {
                    segment,
                    kind: if modifiers.secondary() {
                        ExtrudeKind::Move
                    } else {
                        ExtrudeKind::Reshape
                    },
                    nodes,
                    plan: None,
                }
            }
        };
        self.pointer.interaction = osm_gpui::interaction::Interaction::Idle;
        self.pointer.height_drag = Some(HeightDrag {
            layer_id,
            way: pick.id(),
            grab,
            anchor: pick.at,
            merc_per_m,
            start,
            down: position,
            moved: false,
        });
        true
    }

    /// Pointer movement during a building drag. Returns whether one is in
    /// progress (the move is then fully handled).
    pub(crate) fn height_drag_move(
        &mut self,
        position: Point<Pixels>,
        modifiers: gpui::Modifiers,
        left_pressed: bool,
    ) -> bool {
        if self.pointer.height_drag.is_none() {
            return false;
        }
        if !left_pressed {
            self.cancel_height_drag();
            return false;
        }
        let (origin, dir) = self
            .viewport
            .projector()
            .ray(position.x.as_f32(), position.y.as_f32());
        let Some(drag) = self.pointer.height_drag.as_mut() else {
            return false;
        };
        let (dx, dy) = (
            position.x.as_f32() - drag.down.x.as_f32(),
            position.y.as_f32() - drag.down.y.as_f32(),
        );
        drag.moved |= dx.hypot(dy) >= DRAG_THRESHOLD;
        if !drag.moved {
            return true;
        }
        if matches!(drag.grab, Grab::Wall { .. }) {
            self.wall_drag_move(origin, dir);
        } else {
            self.vertical_drag_move(origin, dir, modifiers);
        }
        true
    }

    fn vertical_drag_move(&mut self, origin: [f64; 3], dir: [f64; 3], modifiers: gpui::Modifiers) {
        let Some(drag) = self.pointer.height_drag.as_ref() else {
            return;
        };
        let Grab::Vertical { edit, .. } = drag.grab else {
            return;
        };
        let Some(z) = drag_height(origin, dir, drag.anchor) else {
            return;
        };
        // How far the grabbed point has gone up or down, in metres.
        let delta_m = (z - drag.anchor[2]) / drag.merc_per_m;
        let raw = grabbed(drag.start, edit) + delta_m;
        let (layer_id, way, anchor, merc_per_m, start) = (
            drag.layer_id,
            drag.way,
            drag.anchor,
            drag.merc_per_m,
            drag.start,
        );
        let osm = self
            .layer_manager
            .find_layer(layer_id)
            .and_then(|l| l.as_osm());
        let candidates = if osm_gpui::snap::snapping_disabled(modifiers.alt, modifiers.control) {
            Vec::new()
        } else {
            osm.map(|o| {
                o.building_heights_near(way, anchor[0], anchor[1], SNAP_REACH_M * merc_per_m)
            })
            .unwrap_or_default()
        };
        let value = snap_height(raw, &candidates, SNAP_TOLERANCE_M);
        let current = apply_vertical(start, edit, value);
        if let Some(osm) = osm {
            osm.set_building_preview(Some(BuildingPreview {
                way,
                heights: current,
                ring: None,
            }));
        }
        if let Some(HeightDrag {
            grab: Grab::Vertical { current: c, .. },
            ..
        }) = self.pointer.height_drag.as_mut()
        {
            *c = current;
        }
        self.set_status(match edit {
            VerticalEdit::Top => format!("height {} m", format_height(current.top)),
            VerticalEdit::Bottom => format!("min_height {} m", format_height(current.min)),
            VerticalEdit::Lift => format!(
                "min_height {} m, height {} m",
                format_height(current.min),
                format_height(current.top)
            ),
        });
    }

    fn wall_drag_move(&mut self, origin: [f64; 3], dir: [f64; 3]) {
        let Some(drag) = self.pointer.height_drag.as_mut() else {
            return;
        };
        let (anchor, merc_per_m, way, start, layer_id) = (
            drag.anchor,
            drag.merc_per_m,
            drag.way,
            drag.start,
            drag.layer_id,
        );
        let Grab::Wall {
            segment,
            kind,
            nodes,
            plan,
        } = &mut drag.grab
        else {
            return;
        };
        // The grabbed point slides on the level plane at its own height.
        let Some(at) = ray_at_height(origin, dir, anchor[2]) else {
            return;
        };
        let (a, b) = (nodes[*segment].pos, nodes[*segment + 1].pos);
        let stepped = stepped_normal_drag(
            a,
            b,
            (at.0 - anchor[0], at.1 - anchor[1]),
            WALL_STEP_M * merc_per_m,
        );
        // The segment normal points left of its direction: inward in a
        // counter-clockwise ring, outward in a clockwise one.
        let ccw = nodes
            .windows(2)
            .map(|w| w[0].pos.0 * w[1].pos.1 - w[1].pos.0 * w[0].pos.1)
            .sum::<f64>()
            > 0.0;
        let outward = if ccw { -1.0 } else { 1.0 };
        *plan = stepped.and_then(|(offset, t)| {
            plan_extrude(nodes, *segment, offset, *kind).map(|p| (p, outward * t / merc_per_m))
        });
        let ring = plan.as_ref().map(|(p, _)| planned_ring(p, nodes));
        let moved_m = plan.as_ref().map_or(0.0, |(_, m)| *m);
        if let Some(osm) = self
            .layer_manager
            .find_layer(layer_id)
            .and_then(|l| l.as_osm())
        {
            osm.set_building_preview(Some(BuildingPreview {
                way,
                heights: start,
                ring,
            }));
        }
        self.set_status(wall_label(moved_m));
    }

    /// Abandon a building drag (Escape, or the button let go elsewhere).
    /// Returns whether there was one.
    pub(crate) fn cancel_height_drag(&mut self) -> bool {
        let Some(drag) = self.pointer.height_drag.take() else {
            return false;
        };
        if let Some(osm) = self
            .layer_manager
            .find_layer(drag.layer_id)
            .and_then(|l| l.as_osm())
        {
            osm.set_building_preview(None);
        }
        true
    }

    /// The left button came up. Returns whether a building drag was in
    /// progress: one that moved writes the change; a press that did not
    /// move is a plain click.
    pub(crate) fn height_drag_release(
        &mut self,
        event: &gpui::MouseUpEvent,
        up_pos: Point<Pixels>,
        cx: &mut gpui::Context<Self>,
    ) -> bool {
        let Some(drag) = self.pointer.height_drag.take() else {
            return false;
        };
        if let Some(osm) = self
            .layer_manager
            .find_layer(drag.layer_id)
            .and_then(|l| l.as_osm())
        {
            osm.set_building_preview(None);
        }
        if !drag.moved {
            self.handle_map_click(
                up_pos,
                event.modifiers.shift,
                event.click_count,
                osm_gpui::snap::snapping_disabled(event.modifiers.alt, event.modifiers.control),
                cx,
            );
            cx.notify();
            return true;
        }
        if self.refuse_edit_during_upload() {
            cx.notify();
            return true;
        }
        match drag.grab {
            Grab::Vertical { current, .. } => {
                self.commit_heights(drag.layer_id, drag.way, drag.start, current);
            }
            Grab::Wall {
                plan: Some((plan, moved_m)),
                ..
            } => {
                let label = wall_label(moved_m);
                let committed = self.commit_extrude_plan(
                    drag.layer_id,
                    WayId(drag.way.id),
                    &plan,
                    |(x, y)| mercator_to_lat_lon(Mercator::new(x, y)),
                    label.clone(),
                );
                if committed {
                    self.set_status(label);
                }
            }
            Grab::Wall { plan: None, .. } => {}
        }
        cx.notify();
        true
    }

    /// Write `current` heights onto the way or relation `way` (from
    /// `start`) as one undo step.
    fn commit_heights(
        &mut self,
        layer_id: LayerId,
        way: SolidId,
        start: Heights,
        current: Heights,
    ) {
        let (kind, way) = (solid_kind(way), way.id);
        if current == start {
            return;
        }
        let Some(editable) = self
            .layer_manager
            .find_layer_mut(layer_id)
            .and_then(|l| l.as_editable_mut())
        else {
            return;
        };
        let feature = FeatureRef {
            layer_id,
            kind,
            id: way,
        };
        let Some(before) = editable.feature_tags(&feature) else {
            return;
        };
        let after = retag_heights(&before, start, current);
        let result = record_edit(layer_id, editable, |rec| {
            let mut keys: Vec<&String> = before.keys().chain(after.keys()).collect();
            keys.sort();
            keys.dedup();
            for key in keys {
                match (before.get(key), after.get(key)) {
                    (a, Some(b)) if a != Some(b) => {
                        rec.set_tag(kind, way, key, b).map_err(refused)?
                    }
                    (Some(_), None) => rec.remove_tag(kind, way, key).map_err(refused)?,
                    _ => {}
                }
            }
            Ok(())
        });
        match result {
            Ok(((), ops)) if !ops.is_empty() => {
                let label = osm_gpui::tr!("parts.set_height", height = format_height(current.top))
                    .to_string();
                self.undo_stack.push(UndoableAction::edit(
                    layer_id,
                    EditLabel::Text(label.clone()),
                    ops,
                ));
                self.set_status(label);
            }
            Ok(_) => {}
            Err(message) => self.set_status(message),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: i64, x: f64, y: f64) -> SegmentNode {
        SegmentNode {
            id,
            pos: (x, y),
            movable: true,
        }
    }

    #[test]
    fn the_grabbed_wall_is_the_segment_nearest_the_pick() {
        let ring = [
            node(1, 0.0, 0.0),
            node(2, 10.0, 0.0),
            node(3, 10.0, 10.0),
            node(4, 0.0, 10.0),
            node(1, 0.0, 0.0),
        ];
        assert_eq!(nearest_segment(&ring, (5.0, -0.1)), Some(0));
        assert_eq!(nearest_segment(&ring, (10.1, 5.0)), Some(1));
        assert_eq!(nearest_segment(&ring, (-0.1, 5.0)), Some(3));
    }

    #[test]
    fn a_wall_drag_keeps_only_whole_steps_along_the_normal() {
        // Segment along +x; its normal is +y.
        let (off, t) = stepped_normal_drag((0.0, 0.0), (10.0, 0.0), (3.0, 2.34), 0.1).unwrap();
        assert!((t - 2.3).abs() < 1e-9);
        assert!(off.0.abs() < 1e-9 && (off.1 - 2.3).abs() < 1e-9);
    }

    #[test]
    fn pulling_a_rectangle_side_keeps_four_corners() {
        let ring = vec![
            node(1, 0.0, 0.0),
            node(2, 10.0, 0.0),
            node(3, 10.0, 10.0),
            node(4, 0.0, 10.0),
            node(1, 0.0, 0.0),
        ];
        // Side 1 (x = 10) pulled out by 5 m.
        let (off, _) = stepped_normal_drag(ring[1].pos, ring[2].pos, (-5.0, 3.0), 0.1).unwrap();
        let plan = plan_extrude(&ring, 1, off, ExtrudeKind::Reshape).unwrap();
        let out = planned_ring(&plan, &ring);
        assert_eq!(out.len(), 5);
        assert!(plan.new_nodes.is_empty());
        let xs: Vec<f64> = out.iter().map(|p| p[0]).collect();
        assert!(
            xs.iter().any(|&x| (x - 5.0).abs() < 1e-9)
                || xs.iter().any(|&x| (x - 15.0).abs() < 1e-9)
        );
    }

    #[test]
    fn the_pointer_ray_meets_the_grabbed_height() {
        let at = ray_at_height([0.0, 0.0, 100.0], [1.0, 0.0, -1.0], 20.0).unwrap();
        assert!((at.0 - 80.0).abs() < 1e-9);
        assert!(ray_at_height([0.0, 0.0, 10.0], [1.0, 0.0, -1.0], 20.0).is_none());
    }
}
