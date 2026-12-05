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
//!
//! Several corners can be rounded at once: select their nodes (shift-click
//! them here, or select them before switching to the mode) and drag one of
//! them. Every selected node with exactly one corner gets a fillet of the same
//! radius, sized by the dragged corner; two rounded corners on one segment
//! share it, so their arcs never overlap.

use gpui::{px, CursorStyle, Pixels, Point, Window};
use osm_gpui::coordinates::LatLon;
use osm_gpui::edit_mode::EditMode;
use osm_gpui::fillet::{self, Corner, GroupCorner, Splice};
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
/// could round, as (neighbour a, neighbour b) pairs, plus the other selected
/// corners rounded along with it.
pub(crate) struct FilletDrag {
    pub(crate) layer: LayerId,
    pub(crate) corner: NodeId,
    pub(crate) pairs: Vec<(NodeId, NodeId)>,
    /// The other corners rounded with this one, as (node, a, b).
    pub(crate) others: Vec<(NodeId, NodeId, NodeId)>,
    /// Where the press was, for the click/drag threshold.
    pub(crate) down: Point<Pixels>,
    /// Shift was held at the press: a click toggles the node in the
    /// selection instead of replacing it.
    pub(crate) shift: bool,
}

#[derive(Default)]
pub(crate) struct FilletState {
    pub(crate) drag: Option<FilletDrag>,
}

/// One corner's fillet, resolved against the cursor.
pub(crate) struct CornerPlan {
    pub(crate) node: NodeId,
    pub(crate) a: NodeId,
    pub(crate) b: NodeId,
    /// From the tangent point on segment `a` to the one on segment `b`;
    /// `arc[apex]` is where the corner node goes.
    pub(crate) arc: Vec<LatLon>,
    pub(crate) apex: usize,
    pub(crate) reuses_a: bool,
    pub(crate) reuses_b: bool,
}

/// A drag's fillets resolved against the cursor: the grabbed corner's first,
/// then the others', all with one radius.
pub(crate) struct FilletPlan {
    pub(crate) corners: Vec<CornerPlan>,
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
pub(super) fn press(
    view: &mut MapViewer,
    position: Point<Pixels>,
    modifiers: gpui::Modifiers,
) -> bool {
    let Some((layer, corner, pairs)) = view.fillet_corner_at(position) else {
        return false;
    };
    let others = view.fillet_group_with(layer, corner);
    view.set_fillet_drag(Some(FilletDrag {
        layer,
        corner,
        pairs,
        others,
        down: position,
        shift: modifiers.shift,
    }));
    true
}

/// Release: past the drag threshold the fillet is applied; a plain click on
/// the corner selects its node, and a shift-click adds it to (or takes it out
/// of) the selection.
pub(super) fn release(view: &mut MapViewer, up_pos: Point<Pixels>) -> bool {
    let Some(drag) = view.take_fillet_drag() else {
        return false;
    };
    if dragged(&drag, up_pos) {
        view.commit_fillet(&drag, up_pos);
        return true;
    }
    let node = FeatureRef {
        layer_id: drag.layer,
        kind: FeatureKind::Node,
        id: drag.corner.get(),
    };
    if drag.shift {
        let mut selection = view.selected.clone();
        if let Some(i) = selection.iter().position(|f| *f == node) {
            selection.remove(i);
        } else {
            selection.push(node);
        }
        view.set_selection(selection);
    } else {
        view.set_selection(vec![node]);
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

/// While dragging: the rounded corners (each arc between its neighbours,
/// with a mark at each node it will get). Otherwise: a ring on the corner
/// under the pointer, and on the selected corners a drag there would round
/// with it.
pub(super) fn paint_preview(view: &MapViewer, frame: &PreviewFrame<'_>, window: &mut Window) {
    let Some(mouse) = view.pointer.last_mouse_pos else {
        return;
    };
    let Some(drag) = view.fillet_drag() else {
        if let Some((layer, corner, _)) = view.fillet_corner_at(mouse) {
            if let Some(editable) = view
                .layer_manager
                .find_layer(layer)
                .and_then(|l| l.as_editable())
            {
                let group = view.fillet_group_with(layer, corner);
                let nodes = std::iter::once(corner).chain(group.iter().map(|g| g.0));
                for at in nodes.filter_map(|n| editable.node_lat_lon(n)) {
                    stroke_ring(window, frame.geo(at), px(7.0), px(2.0), blue());
                }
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
    let nodes = std::iter::once(drag.corner).chain(drag.others.iter().map(|o| o.0));
    for at in nodes.filter_map(|n| editable.node_lat_lon(n)) {
        stroke_ring(window, frame.geo(at), px(5.0), px(1.5), blue());
    }
    if !dragged(drag, mouse) {
        return;
    }
    let Some(plan) = view.fillet_plan(drag, mouse) else {
        return;
    };
    for c in &plan.corners {
        let (Some(a), Some(b)) = (editable.node_lat_lon(c.a), editable.node_lat_lon(c.b)) else {
            continue;
        };
        let path = std::iter::once(a)
            .chain(c.arc.iter().copied())
            .chain(std::iter::once(b));
        stroke_polyline(window, path.map(|g| frame.geo(g)), line_width(), blue());
        for (i, &g) in c.arc.iter().enumerate() {
            let half = if i == c.apex { px(4.0) } else { px(2.5) };
            fill_square(window, frame.geo(g), half, blue());
        }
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

    /// The other corners a drag on `corner` rounds along with it, as
    /// (node, a, b): when `corner` is selected, every other selected node in
    /// `layer` with exactly one corner. A node where several corners meet is
    /// left out, as there is no telling which of them is meant.
    pub(crate) fn fillet_group_with(
        &self,
        layer: LayerId,
        corner: NodeId,
    ) -> Vec<(NodeId, NodeId, NodeId)> {
        let is_node = |f: &&FeatureRef| f.layer_id == layer && f.kind == FeatureKind::Node;
        if !self
            .selected
            .iter()
            .filter(is_node)
            .any(|f| f.id == corner.get())
        {
            return Vec::new();
        }
        let Some(editable) = self
            .layer_manager
            .find_layer(layer)
            .and_then(|l| l.as_editable())
        else {
            return Vec::new();
        };
        let mut out: Vec<(NodeId, NodeId, NodeId)> = Vec::new();
        for f in self.selected.iter().filter(is_node) {
            let node = NodeId(f.id);
            if node == corner || out.iter().any(|o| o.0 == node) {
                continue;
            }
            if let [(a, b)] = corner_pairs(editable, node)[..] {
                out.push((node, a, b));
            }
        }
        out
    }

    /// The radius of the fillet the current drag would make, in metres, and
    /// how many corners it rounds, for the status bar.
    pub(crate) fn fillet_preview_radius(&self) -> Option<(f64, usize)> {
        let drag = self.fillet_drag()?;
        let mouse = self.pointer.last_mouse_pos?;
        if !dragged(drag, mouse) {
            return None;
        }
        let plan = self.fillet_plan(drag, mouse)?;
        Some((plan.radius_m, plan.corners.len()))
    }

    /// Resolve `drag` against the cursor at `cursor`: the corner the drag
    /// heads into, its arc, and the other corners' arcs of the same radius.
    /// Worked out in metres around the grabbed corner node.
    pub(crate) fn fillet_plan(
        &self,
        drag: &FilletDrag,
        cursor: Point<Pixels>,
    ) -> Option<FilletPlan> {
        let editable = self.layer_manager.find_layer(drag.layer)?.as_editable()?;
        let proj = LocalProjection::new(editable.node_lat_lon(drag.corner)?);
        let at = |n: NodeId| Some(proj.project(editable.node_lat_lon(n)?));
        let group_corner = |node: NodeId, a: NodeId, b: NodeId| {
            Some(GroupCorner {
                node,
                a,
                b,
                corner: Corner {
                    corner: at(node)?,
                    a: at(a)?,
                    b: at(b)?,
                },
            })
        };
        let candidates: Vec<GroupCorner<NodeId>> = drag
            .pairs
            .iter()
            .filter_map(|&(a, b)| group_corner(drag.corner, a, b))
            .collect();
        let cursor_m = proj.project(self.viewport.screen_to_geo(cursor));
        let only: Vec<Corner> = candidates.iter().map(|c| c.corner).collect();
        // The grabbed corner sits at the origin, so the cursor is the drag's
        // direction from it.
        let grabbed = candidates[fillet::pick_corner(&only, cursor_m)?];
        let mut group = vec![grabbed];
        group.extend(
            drag.others
                .iter()
                .filter_map(|&(n, a, b)| group_corner(n, a, b))
                .filter(|g| g.corner.bisector().is_some()),
        );
        // The apex lags the cursor (see `fillet::pulled_depth`), easing
        // toward the largest radius the whole group allows, so the curve
        // stays visible and a long drag fine-tunes it.
        let max_radius = fillet::group_max_radius(&group)?;
        let corner = grabbed.corner;
        let max_depth = corner.depth_for_radius(max_radius)?;
        let depth = fillet::pulled_depth_toward(max_depth, corner.depth(cursor_m)?);
        if depth <= 1e-6 {
            return None;
        }
        let radius = corner.radius_for_depth(depth)?.min(max_radius);
        let corners = group
            .iter()
            .filter_map(|g| {
                let f = fillet::fillet_with_radius(&g.corner, radius)?;
                let last = f.arc.len() - 1;
                let arc = f
                    .arc
                    .iter()
                    .enumerate()
                    .map(|(i, &p)| match i {
                        // Reused neighbours keep their exact positions.
                        0 if f.reuses_a => editable.node_lat_lon(g.a).unwrap_or(proj.unproject(p)),
                        i if i == last && f.reuses_b => {
                            editable.node_lat_lon(g.b).unwrap_or(proj.unproject(p))
                        }
                        _ => proj.unproject(p),
                    })
                    .collect();
                Some(CornerPlan {
                    node: g.node,
                    a: g.a,
                    b: g.b,
                    arc,
                    apex: f.apex,
                    reuses_a: f.reuses_a,
                    reuses_b: f.reuses_b,
                })
            })
            .collect();
        Some(FilletPlan {
            corners,
            radius_m: radius,
        })
    }

    /// Apply the fillets `drag` makes when released at `up_pos`, as one undo
    /// step: the arcs' new nodes, every way along the corners' segments
    /// rewritten to run through them, and each corner node moved to its arc's
    /// midpoint.
    pub(crate) fn commit_fillet(&mut self, drag: &FilletDrag, up_pos: Point<Pixels>) {
        if self.refuse_edit_during_upload() {
            return;
        }
        let Some(plan) = self.fillet_plan(drag, up_pos) else {
            return;
        };
        // Every corner's new nodes, numbered in one list; each corner's sides
        // as slots into it.
        let mut new_at: Vec<LatLon> = Vec::new();
        let mut sides: Vec<(Vec<Slot>, Vec<Slot>)> = Vec::new();
        for c in &plan.corners {
            let first = usize::from(c.reuses_a);
            let end = c.arc.len() - usize::from(c.reuses_b);
            let mut slots = |points: &[LatLon]| -> Vec<Slot> {
                points
                    .iter()
                    .map(|&g| {
                        new_at.push(g);
                        Slot::New(new_at.len() - 1)
                    })
                    .collect()
            };
            let a_side = slots(&c.arc[first..c.apex]);
            let b_side = slots(&c.arc[c.apex + 1..end]);
            sides.push((a_side, b_side));
        }
        let splices: Vec<Splice<'_, Slot>> = plan
            .corners
            .iter()
            .zip(&sides)
            .map(|(c, (a_side, b_side))| Splice {
                corner: Slot::Old(c.node),
                a: Slot::Old(c.a),
                b: Slot::Old(c.b),
                a_side,
                b_side,
            })
            .collect();

        let Some(editable) = self
            .layer_manager
            .find_layer(drag.layer)
            .and_then(|l| l.as_editable())
        else {
            return;
        };
        let mut ways: Vec<WayId> = Vec::new();
        for c in &plan.corners {
            for way in editable.ways_using_node(c.node) {
                if !ways.contains(&way) {
                    ways.push(way);
                }
            }
        }
        let mut rewrites: Vec<(WayId, usize, Vec<Slot>)> = Vec::new();
        for &way in &ways {
            let Some(ids) = editable.way_node_ids(way) else {
                continue;
            };
            let slots: Vec<Slot> = ids.iter().map(|&n| Slot::Old(n)).collect();
            if let Some(out) = fillet::splice_many(&slots, &splices) {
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
        let new_ids: Vec<NodeId> = new_at.iter().map(|&at| rec.add_node(at)).collect();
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
        let moves: Vec<(NodeId, LatLon)> = plan
            .corners
            .iter()
            .map(|c| (c.node, c.arc[c.apex]))
            .collect();
        if rec.commit_node_moves(&moves).is_err() {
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
                EditLabel::Text(
                    osm_gpui::tr_count!("history.filleted_corners", plan.corners.len()).to_string(),
                ),
                rec.into_ops(),
            )
            .selecting(touched.clone()),
        );
        self.set_selection(touched);
    }
}
