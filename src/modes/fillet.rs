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
//! A bend drawn with several nodes (a ramp's curve, say) is rounded as one:
//! select a run of consecutive nodes along a way (shift-click them here, or
//! select them before switching to the mode) and drag one of them. The run
//! becomes a single circular arc tangent to the straight approaches either
//! side of it, turning as far as the run does (a cloverleaf loop's three
//! quarters included). It starts as the circle that best fits the run, and
//! the drag moves the arc's middle, growing or shrinking it. The run's nodes
//! are kept, spread evenly along the arc, with new ones added between them.

use gpui::{px, CursorStyle, Pixels, Point, Window};
use osm_gpui::coordinates::LatLon;
use osm_gpui::edit_mode::EditMode;
use osm_gpui::fillet::{self, Bend, Corner};
use osm_gpui::geometry::LocalProjection;
use osm_gpui::ids::{NodeId, WayId};
use osm_gpui::interaction;
use osm_gpui::layers::{EditableLayer, LayerId};
use osm_gpui::selection::{FeatureKind, FeatureRef};

use super::preview::{blue, fill_square, line_width, stroke_polyline, stroke_ring, PreviewFrame};
use crate::undo::{roll_back_recording, EditLabel, UndoableAction};
use crate::MapViewer;
use osm_gpui::edit_ops::Recording;

/// A run of selected nodes along a way, rounded as one bend: the nodes in
/// way order and the nodes either side of it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BendRun {
    pub(crate) a: NodeId,
    pub(crate) run: Vec<NodeId>,
    pub(crate) b: NodeId,
}

/// A fillet drag in progress: the corner node grabbed and the corners it
/// could round, as (neighbour a, neighbour b) pairs; or, when the node is
/// part of a selected run, the bend.
pub(crate) struct FilletDrag {
    pub(crate) layer: LayerId,
    pub(crate) corner: NodeId,
    pub(crate) pairs: Vec<(NodeId, NodeId)>,
    pub(crate) bend: Option<BendRun>,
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

/// A fillet resolved against the cursor: the arc between neighbours `a` and
/// `b`, and the existing nodes that move onto it.
pub(crate) struct FilletPlan {
    pub(crate) a: NodeId,
    pub(crate) b: NodeId,
    /// From the tangent point on segment `a` to the one on segment `b`.
    pub(crate) arc: Vec<LatLon>,
    pub(crate) reuses_a: bool,
    pub(crate) reuses_b: bool,
    /// Existing nodes placed on the arc, as (index into `arc`, node): the
    /// corner at the midpoint, or a bend's run spread along it.
    pub(crate) placed: Vec<(usize, NodeId)>,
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

/// The run `selected` makes along the way `ids`, if its nodes are each in the
/// way once and consecutive (wrapping round a closed way), with a node of the
/// way either side.
pub(crate) fn bend_run(ids: &[NodeId], selected: &[NodeId]) -> Option<BendRun> {
    let closed = ids.len() > 3 && ids.first() == ids.last();
    let body = if closed { &ids[..ids.len() - 1] } else { ids };
    let n = body.len();
    let k = selected.len();
    // Two nodes either side, distinct from the run.
    if k < 2 || k + 2 > n {
        return None;
    }
    let mut at: Vec<usize> = Vec::with_capacity(k);
    for node in selected {
        let mut hits = body.iter().enumerate().filter(|(_, n)| *n == node);
        let (i, _) = hits.next()?;
        if hits.next().is_some() {
            return None;
        }
        at.push(i);
    }
    at.sort_unstable();
    // The run starts after the one gap between selected positions (going
    // round a closed way), or at the lowest position in an open one.
    let start = if closed {
        let gaps: Vec<usize> = (0..k)
            .filter(|&i| (at[(i + 1) % k] + n - at[i]) % n != 1)
            .collect();
        let [g] = gaps[..] else {
            return None;
        };
        at[(g + 1) % k]
    } else {
        if at.windows(2).any(|w| w[1] != w[0] + 1) {
            return None;
        }
        if at[0] == 0 || at[k - 1] == n - 1 {
            return None;
        }
        at[0]
    };
    Some(BendRun {
        a: body[(start + n - 1) % n],
        run: (0..k).map(|t| body[(start + t) % n]).collect(),
        b: body[(start + k) % n],
    })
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
    let bend = view.fillet_bend_with(layer, corner);
    view.set_fillet_drag(Some(FilletDrag {
        layer,
        corner,
        pairs,
        bend,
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

/// While dragging: the rounded corner or bend (the arc between its
/// neighbours, with a mark at each node it will get, larger for the nodes
/// already there). Otherwise: a ring on the corner under the pointer, or on
/// every node of the bend it is part of.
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
                let nodes = match view.fillet_bend_with(layer, corner) {
                    Some(bend) => bend.run,
                    None => vec![corner],
                };
                for at in nodes.iter().filter_map(|&n| editable.node_lat_lon(n)) {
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
    let nodes = match &drag.bend {
        Some(bend) => bend.run.clone(),
        None => vec![drag.corner],
    };
    for at in nodes.iter().filter_map(|&n| editable.node_lat_lon(n)) {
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
        let half = if plan.placed.iter().any(|p| p.0 == i) {
            px(4.0)
        } else {
            px(2.5)
        };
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

    /// The bend a drag on `node` rounds: when `node` is selected along with
    /// other nodes of `layer`, and together they are a run of consecutive
    /// nodes along one of its ways.
    pub(crate) fn fillet_bend_with(&self, layer: LayerId, node: NodeId) -> Option<BendRun> {
        let selected: Vec<NodeId> = self
            .selected
            .iter()
            .filter(|f| f.layer_id == layer && f.kind == FeatureKind::Node)
            .map(|f| NodeId(f.id))
            .collect();
        if selected.len() < 2 || !selected.contains(&node) {
            return None;
        }
        let editable = self.layer_manager.find_layer(layer)?.as_editable()?;
        editable
            .ways_using_node(node)
            .into_iter()
            .find_map(|way| bend_run(&editable.way_node_ids(way)?, &selected))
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
    /// heads into, or the bend, and its arc.
    pub(crate) fn fillet_plan(
        &self,
        drag: &FilletDrag,
        cursor: Point<Pixels>,
    ) -> Option<FilletPlan> {
        match &drag.bend {
            Some(bend) => self.bend_plan(drag, bend, cursor),
            None => self.corner_plan(drag, cursor),
        }
    }

    /// A single corner's fillet, worked out in metres around the corner
    /// node.
    fn corner_plan(&self, drag: &FilletDrag, cursor: Point<Pixels>) -> Option<FilletPlan> {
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
        let arc = self.arc_to_geo(editable, &proj, &f.arc, (a, f.reuses_a), (b, f.reuses_b));
        Some(FilletPlan {
            a,
            b,
            arc,
            reuses_a: f.reuses_a,
            reuses_b: f.reuses_b,
            placed: vec![(f.apex, drag.corner)],
            radius_m: f.radius,
        })
    }

    /// A bend's arc: the circle that best fits the run, its middle moved by
    /// the drag. Worked out in metres around the grabbed node.
    fn bend_plan(
        &self,
        drag: &FilletDrag,
        bend: &BendRun,
        cursor: Point<Pixels>,
    ) -> Option<FilletPlan> {
        let editable = self.layer_manager.find_layer(drag.layer)?.as_editable()?;
        let proj = LocalProjection::new(editable.node_lat_lon(drag.corner)?);
        let at = |n: NodeId| Some(proj.project(editable.node_lat_lon(n)?));
        let run: Vec<_> = bend.run.iter().map(|&n| at(n)).collect::<Option<_>>()?;
        let shape = Bend {
            a: at(bend.a)?,
            run: run.clone(),
            b: at(bend.b)?,
        };
        let arcs = shape.arcs()?;
        let fit = arcs.best_radius(&run);
        let from = proj.project(self.viewport.screen_to_geo(drag.down));
        let to = proj.project(self.viewport.screen_to_geo(cursor));
        let radius = arcs.radius_for_drag(fit, (to.0 - from.0, to.1 - from.1));
        // Enough segments that every run node has an arc point of its own
        // between the tangent points.
        let k = bend.run.len();
        let f = arcs.arc(radius, k + 1);
        let first = usize::from(f.reuses_a);
        let slots = f.arc.len() - usize::from(f.reuses_b) - first;
        let placed = fillet::spread(k, slots)
            .into_iter()
            .zip(&bend.run)
            .map(|(i, &n)| (first + i, n))
            .collect();
        let arc = self.arc_to_geo(
            editable,
            &proj,
            &f.arc,
            (bend.a, f.reuses_a),
            (bend.b, f.reuses_b),
        );
        Some(FilletPlan {
            a: bend.a,
            b: bend.b,
            arc,
            reuses_a: f.reuses_a,
            reuses_b: f.reuses_b,
            placed,
            radius_m: f.radius,
        })
    }

    /// An arc in the plane of `proj` as coordinates, reused neighbours at
    /// their exact positions.
    fn arc_to_geo(
        &self,
        editable: &dyn EditableLayer,
        proj: &LocalProjection,
        arc: &[fillet::Pt],
        (a, reuses_a): (NodeId, bool),
        (b, reuses_b): (NodeId, bool),
    ) -> Vec<LatLon> {
        let last = arc.len() - 1;
        arc.iter()
            .enumerate()
            .map(|(i, &p)| match i {
                0 if reuses_a => editable.node_lat_lon(a).unwrap_or(proj.unproject(p)),
                i if i == last && reuses_b => editable.node_lat_lon(b).unwrap_or(proj.unproject(p)),
                _ => proj.unproject(p),
            })
            .collect()
    }

    /// Apply the fillet `drag` makes when released at `up_pos`, as one undo
    /// step: the arc's new nodes, every way along the corner's two segments
    /// (or through the bend) rewritten to run through them, and the existing
    /// nodes moved onto the arc.
    pub(crate) fn commit_fillet(&mut self, drag: &FilletDrag, up_pos: Point<Pixels>) {
        if self.refuse_edit_during_upload() {
            return;
        }
        let Some(plan) = self.fillet_plan(drag, up_pos) else {
            return;
        };
        let first = usize::from(plan.reuses_a);
        let end = plan.arc.len() - usize::from(plan.reuses_b);
        let mut new_at: Vec<LatLon> = Vec::new();
        let inner: Vec<Slot> = (first..end)
            .map(|i| match plan.placed.iter().find(|p| p.0 == i) {
                Some(&(_, node)) => Slot::Old(node),
                None => {
                    new_at.push(plan.arc[i]);
                    Slot::New(new_at.len() - 1)
                }
            })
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
            let out = match &drag.bend {
                Some(bend) => {
                    let run: Vec<Slot> = bend.run.iter().map(|&n| Slot::Old(n)).collect();
                    fillet::replace_run(&slots, Slot::Old(bend.a), &run, Slot::Old(bend.b), &inner)
                }
                None => {
                    let apex = inner.iter().position(|&s| s == Slot::Old(drag.corner));
                    let Some(apex) = apex else {
                        continue;
                    };
                    fillet::splice(
                        &slots,
                        Slot::Old(drag.corner),
                        Slot::Old(plan.a),
                        Slot::Old(plan.b),
                        &inner[..apex],
                        &inner[apex + 1..],
                    )
                }
            };
            if let Some(out) = out {
                rewrites.push((way, ids.len(), out));
            }
        }
        for (way, before, after) in &rewrites {
            if self.refuse_way_growth(drag.layer, *way, after.len().saturating_sub(*before)) {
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
            .placed
            .iter()
            .map(|&(i, node)| (node, plan.arc[i]))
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
        let label = if drag.bend.is_some() {
            osm_gpui::tr!("history.rounded_bend")
        } else {
            osm_gpui::tr!("history.filleted_corner")
        };
        self.undo_stack.push(
            UndoableAction::edit(
                drag.layer,
                EditLabel::Text(label.to_string()),
                rec.into_ops(),
            )
            .selecting(touched.clone()),
        );
        self.set_selection(touched);
    }
}
