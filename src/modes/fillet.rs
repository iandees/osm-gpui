//! Fillet mode: press on a sharp corner of a way and drag the corner's node
//! inward; the corner is rounded off with a circular arc whose midpoint
//! follows the drag at a damped pace (the cursor runs ahead of the curve, and
//! a longer drag fine-tunes a larger arc), shown live, and applied on release
//! with nodes along the arc.
//!
//! A "corner" is a node and two of its neighbours: the nodes before and after
//! it in a way, or the far nodes of two ways that end there. A node where
//! several corners meet (a junction) is rounded on the corner the drag heads
//! into. The corner node itself is kept (with its tags and its other ways)
//! and moves to the arc's midpoint; new nodes are spliced into every way that
//! runs along either of the corner's two segments.

use gpui::{px, CursorStyle, Pixels, Point, Window};
use osm_gpui::coordinates::LatLon;
use osm_gpui::edit_mode::EditMode;
use osm_gpui::fillet::{self, Corner};
use osm_gpui::geometry::LocalProjection;
use osm_gpui::ids::{NodeId, WayId};
use osm_gpui::interaction;
use osm_gpui::layers::{EditableLayer, LayerId};
use osm_gpui::selection::{FeatureKind, FeatureRef};

use super::preview::{blue, fill_square, line_width, stroke_polyline, stroke_ring, PreviewFrame};
use crate::undo::{roll_back_recording, EditLabel, UndoableAction};
use crate::MapViewer;
use osm_gpui::edit_ops::Recording;

/// A fillet drag in progress: the corner node grabbed and the corners it
/// could round, as (neighbour a, neighbour b) pairs.
pub(crate) struct FilletDrag {
    pub(crate) layer: LayerId,
    pub(crate) corner: NodeId,
    pub(crate) pairs: Vec<(NodeId, NodeId)>,
    /// Where the press was, for the click/drag threshold.
    pub(crate) down: Point<Pixels>,
}

#[derive(Default)]
pub(crate) struct FilletState {
    pub(crate) drag: Option<FilletDrag>,
}

/// A fillet resolved against the cursor: which corner, and the arc.
pub(crate) struct FilletPlan {
    pub(crate) a: NodeId,
    pub(crate) b: NodeId,
    /// From the tangent point on segment `a` to the one on segment `b`;
    /// `arc[apex]` is where the corner node goes.
    pub(crate) arc: Vec<LatLon>,
    pub(crate) apex: usize,
    pub(crate) reuses_a: bool,
    pub(crate) reuses_b: bool,
    pub(crate) radius_m: f64,
}

/// The corners at `node`: (a, b) neighbour pairs, each unordered pair once.
/// A way through the node gives its neighbours either side (wrapping round a
/// closed ring); ways ending at the node pair up with each other.
pub(crate) fn corner_pairs(editable: &dyn EditableLayer, node: NodeId) -> Vec<(NodeId, NodeId)> {
    let mut pairs: Vec<(NodeId, NodeId)> = Vec::new();
    let mut ends: Vec<NodeId> = Vec::new();
    for way in editable.ways_using_node(node) {
        let Some(ids) = editable.way_node_ids(way) else {
            continue;
        };
        let closed = ids.len() > 3 && ids.first() == ids.last();
        let body = if closed {
            &ids[..ids.len() - 1]
        } else {
            &ids[..]
        };
        for (i, &n) in body.iter().enumerate() {
            if n != node {
                continue;
            }
            let prev = match i {
                0 if closed => body.last().copied(),
                0 => None,
                _ => Some(body[i - 1]),
            };
            let next = match body.get(i + 1) {
                Some(&n) => Some(n),
                None if closed => body.first().copied(),
                None => None,
            };
            match (prev, next) {
                (Some(p), Some(q)) => pairs.push((p, q)),
                (Some(p), None) | (None, Some(p)) => ends.push(p),
                (None, None) => {}
            }
        }
    }
    for (i, &a) in ends.iter().enumerate() {
        for &b in &ends[i + 1..] {
            pairs.push((a, b));
        }
    }
    let mut out: Vec<(NodeId, NodeId)> = Vec::new();
    for (a, b) in pairs {
        let fresh = a != b
            && a != node
            && b != node
            && !out
                .iter()
                .any(|&(x, y)| (x, y) == (a, b) || (x, y) == (b, a));
        if fresh {
            out.push((a, b));
        }
    }
    out
}

/// Press on a corner: start a fillet drag. Returns whether the press was
/// taken (anything else falls through to the shared select gesture).
pub(super) fn press(view: &mut MapViewer, position: Point<Pixels>) -> bool {
    let Some((layer, corner, pairs)) = view.fillet_corner_at(position) else {
        return false;
    };
    view.set_fillet_drag(Some(FilletDrag {
        layer,
        corner,
        pairs,
        down: position,
    }));
    true
}

/// Release: past the drag threshold the fillet is applied; a plain click on
/// the corner selects its node.
pub(super) fn release(view: &mut MapViewer, up_pos: Point<Pixels>) -> bool {
    let Some(drag) = view.take_fillet_drag() else {
        return false;
    };
    if dragged(&drag, up_pos) {
        view.commit_fillet(&drag, up_pos);
    } else {
        view.set_selection(vec![FeatureRef {
            layer_id: drag.layer,
            kind: FeatureKind::Node,
            id: drag.corner.get(),
        }]);
    }
    true
}

fn dragged(drag: &FilletDrag, at: Point<Pixels>) -> bool {
    (at - drag.down).magnitude() >= interaction::DRAG_THRESHOLD as f64
}

/// A click away from any corner selects, so the way's vertices show.
pub(super) fn click(view: &mut MapViewer, at: Point<Pixels>, shift_held: bool, click_count: usize) {
    super::select::click(view, at, shift_held, click_count);
}

/// Escape drops the drag, then the selection, then leaves the mode.
pub(super) fn escape(view: &mut MapViewer) {
    if view.take_fillet_drag().is_some() {
        return;
    }
    if view.selected.is_empty() {
        view.enter_mode(EditMode::Select);
    } else {
        view.set_selection(Vec::new());
    }
}

pub(super) fn cursor() -> CursorStyle {
    CursorStyle::Crosshair
}

/// While dragging: the rounded corner (the arc between its neighbours, with
/// a mark at each node it will get). Otherwise: a ring on the corner under
/// the pointer, if there is one to grab.
pub(super) fn paint_preview(view: &MapViewer, frame: &PreviewFrame<'_>, window: &mut Window) {
    let Some(mouse) = view.pointer.last_mouse_pos else {
        return;
    };
    let Some(drag) = view.fillet_drag() else {
        if let Some((layer, corner, _)) = view.fillet_corner_at(mouse) {
            if let Some(at) = view
                .layer_manager
                .find_layer(layer)
                .and_then(|l| l.as_editable())
                .and_then(|e| e.node_lat_lon(corner))
            {
                stroke_ring(window, frame.geo(at), px(7.0), px(2.0), blue());
            }
        }
        return;
    };
    let Some(editable) = view
        .layer_manager
        .find_layer(drag.layer)
        .and_then(|l| l.as_editable())
    else {
        return;
    };
    if let Some(at) = editable.node_lat_lon(drag.corner) {
        stroke_ring(window, frame.geo(at), px(5.0), px(1.5), blue());
    }
    if !dragged(drag, mouse) {
        return;
    }
    let Some(plan) = view.fillet_plan(drag, mouse) else {
        return;
    };
    let (Some(a), Some(b)) = (editable.node_lat_lon(plan.a), editable.node_lat_lon(plan.b)) else {
        return;
    };
    let path = std::iter::once(a)
        .chain(plan.arc.iter().copied())
        .chain(std::iter::once(b));
    stroke_polyline(window, path.map(|g| frame.geo(g)), line_width(), blue());
    for (i, &g) in plan.arc.iter().enumerate() {
        let half = if i == plan.apex { px(4.0) } else { px(2.5) };
        fill_square(window, frame.geo(g), half, blue());
    }
}

/// One slot of a rewritten way: an existing node, or the n-th new arc node.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Slot {
    Old(NodeId),
    New(usize),
}

/// A grabbable corner node: its layer, the node, and its corners as
/// neighbour pairs.
pub(crate) type CornerHit = (LayerId, NodeId, Vec<(NodeId, NodeId)>);

impl MapViewer {
    /// The corner node under `pos` in the active layer, with its corners;
    /// `None` if there is no node there that has a corner to round.
    pub(crate) fn fillet_corner_at(&self, pos: Point<Pixels>) -> Option<CornerHit> {
        let layer_id = self.active_layer?;
        let layer = self.layer_manager.find_layer(layer_id)?;
        let osm_layer = layer.as_osm()?;
        let editable = layer.as_editable()?;
        let node = osm_layer.snap_to_node_where(
            &self.viewport,
            pos,
            osm_gpui::layers::node_markers::FULL_HIT_RADIUS,
            |id| !corner_pairs(editable, id).is_empty(),
        )?;
        Some((layer_id, node, corner_pairs(editable, node)))
    }

    /// The radius of the fillet the current drag would make, in metres, for
    /// the status bar.
    pub(crate) fn fillet_preview_radius(&self) -> Option<f64> {
        let drag = self.fillet_drag()?;
        let mouse = self.pointer.last_mouse_pos?;
        if !dragged(drag, mouse) {
            return None;
        }
        Some(self.fillet_plan(drag, mouse)?.radius_m)
    }

    /// Resolve `drag` against the cursor at `cursor`: the corner the drag
    /// heads into, and its arc. Worked out in metres around the corner node.
    pub(crate) fn fillet_plan(
        &self,
        drag: &FilletDrag,
        cursor: Point<Pixels>,
    ) -> Option<FilletPlan> {
        let editable = self.layer_manager.find_layer(drag.layer)?.as_editable()?;
        let origin = editable.node_lat_lon(drag.corner)?;
        let proj = LocalProjection::new(origin);
        let corners: Vec<(NodeId, NodeId, Corner)> = drag
            .pairs
            .iter()
            .filter_map(|&(a, b)| {
                Some((
                    a,
                    b,
                    Corner {
                        corner: (0.0, 0.0),
                        a: proj.project(editable.node_lat_lon(a)?),
                        b: proj.project(editable.node_lat_lon(b)?),
                    },
                ))
            })
            .collect();
        let cursor_m = proj.project(self.viewport.screen_to_geo(cursor));
        let only: Vec<Corner> = corners.iter().map(|c| c.2).collect();
        let (a, b, corner) = corners[fillet::pick_corner(&only, cursor_m)?];
        // The apex lags the cursor (see `fillet::pulled_depth`), so the curve
        // stays visible and a long drag fine-tunes it.
        let depth = fillet::pulled_depth(&corner, corner.depth(cursor_m)?)?;
        let f = fillet::fillet(&corner, depth)?;
        let last = f.arc.len() - 1;
        let arc = f
            .arc
            .iter()
            .enumerate()
            .map(|(i, &p)| match i {
                // Reused neighbours keep their exact positions.
                0 if f.reuses_a => editable.node_lat_lon(a).unwrap_or(proj.unproject(p)),
                i if i == last && f.reuses_b => {
                    editable.node_lat_lon(b).unwrap_or(proj.unproject(p))
                }
                _ => proj.unproject(p),
            })
            .collect();
        Some(FilletPlan {
            a,
            b,
            arc,
            apex: f.apex,
            reuses_a: f.reuses_a,
            reuses_b: f.reuses_b,
            radius_m: f.radius,
        })
    }

    /// Apply the fillet `drag` makes when released at `up_pos`, as one undo
    /// step: the arc's new nodes, every way along the corner's two segments
    /// rewritten to run through them, and the corner node moved to the arc's
    /// midpoint.
    pub(crate) fn commit_fillet(&mut self, drag: &FilletDrag, up_pos: Point<Pixels>) {
        if self.refuse_edit_during_upload() {
            return;
        }
        let Some(plan) = self.fillet_plan(drag, up_pos) else {
            return;
        };
        let first = usize::from(plan.reuses_a);
        let end = plan.arc.len() - usize::from(plan.reuses_b);
        let a_side: Vec<LatLon> = plan.arc[first..plan.apex].to_vec();
        let b_side: Vec<LatLon> = plan.arc[plan.apex + 1..end].to_vec();
        let a_slots: Vec<Slot> = (0..a_side.len()).map(Slot::New).collect();
        let b_slots: Vec<Slot> = (a_side.len()..a_side.len() + b_side.len())
            .map(Slot::New)
            .collect();

        let Some(editable) = self
            .layer_manager
            .find_layer(drag.layer)
            .and_then(|l| l.as_editable())
        else {
            return;
        };
        let mut rewrites: Vec<(WayId, usize, Vec<Slot>)> = Vec::new();
        let ways = editable.ways_using_node(drag.corner);
        for &way in &ways {
            let Some(ids) = editable.way_node_ids(way) else {
                continue;
            };
            let slots: Vec<Slot> = ids.iter().map(|&n| Slot::Old(n)).collect();
            if let Some(out) = fillet::splice(
                &slots,
                Slot::Old(drag.corner),
                Slot::Old(plan.a),
                Slot::Old(plan.b),
                &a_slots,
                &b_slots,
            ) {
                rewrites.push((way, ids.len(), out));
            }
        }
        for (way, before, after) in &rewrites {
            if self.refuse_way_growth(drag.layer, *way, after.len() - before) {
                return;
            }
        }

        let Some(editable) = self
            .layer_manager
            .find_layer_mut(drag.layer)
            .and_then(|l| l.as_editable_mut())
        else {
            return;
        };
        let mut rec = Recording::new(drag.layer, editable);
        let new_ids: Vec<NodeId> = a_side
            .iter()
            .chain(&b_side)
            .map(|&at| rec.add_node(at))
            .collect();
        for (way, _, slots) in &rewrites {
            let nodes = slots
                .iter()
                .map(|s| match *s {
                    Slot::Old(id) => id,
                    Slot::New(i) => new_ids[i],
                })
                .collect();
            if rec.set_way_nodes(*way, nodes).is_err() {
                roll_back_recording(rec);
                return;
            }
        }
        if rec
            .commit_node_moves(&[(drag.corner, plan.arc[plan.apex])])
            .is_err()
        {
            roll_back_recording(rec);
            return;
        }
        let touched: Vec<FeatureRef> = if rewrites.is_empty() { &ways[..] } else { &[] }
            .iter()
            .copied()
            .chain(rewrites.iter().map(|r| r.0))
            .map(|w| FeatureRef {
                layer_id: drag.layer,
                kind: FeatureKind::Way,
                id: w.get(),
            })
            .collect();
        self.undo_stack.push(
            UndoableAction::edit(
                drag.layer,
                EditLabel::Text(osm_gpui::tr!("history.filleted_corner").to_string()),
                rec.into_ops(),
            )
            .selecting(touched.clone()),
        );
        self.set_selection(touched);
    }
}
