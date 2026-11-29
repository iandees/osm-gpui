//! Extrude mode's geometry/topology, as pure functions over a planar frame.
//!
//! Dragging segment A-B of a way perpendicular to itself by an offset `d`
//! reshapes the way the way JOSM's Extrude tool does: each endpoint either
//! *moves* by `d` (when the neighbouring segment at that endpoint already
//! runs along the drag direction, and the node is free to move) or is
//! *duplicated* at `endpoint + d` and spliced in next to the original, so
//! A-B becomes A-A'-B'-B. Pulling a whole wall of a rectangle therefore keeps
//! it a 4-node rectangle, while pulling a sub-segment of a longer wall makes
//! an L- or T-shaped bump (or a notch, when dragged inward).
//!
//! Positions are in any isotropic planar frame (the app uses screen pixels,
//! where Mercator is locally conformal); nothing here knows about lat/lon.

/// Neighbouring segments within this many degrees of the drag direction count
/// as parallel to it.
pub const PARALLEL_TOLERANCE_DEG: f64 = 5.0;

/// Drags whose component along the segment normal is below this (planar
/// units) are treated as no drag at all.
const MIN_OFFSET: f64 = 1e-9;

/// One entry of the way's node list, as the planner needs to see it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SegmentNode {
    pub id: i64,
    pub pos: (f64, f64),
    /// Whether the node may be moved rather than duplicated: it belongs to
    /// no other way, no relation, and carries no tags.
    pub movable: bool,
}

/// What an extrude does to the dragged segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtrudeKind {
    /// Default: pull the segment out, creating nodes where needed.
    Reshape,
    /// Translate A and B along the normal; no nodes are created.
    Move,
}

/// An entry of the planned node list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanNode {
    Existing(i64),
    /// Index into [`ExtrudePlan::new_nodes`].
    New(usize),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExtrudePlan {
    /// The way's new node list (same closing convention as the input).
    pub nodes: Vec<PlanNode>,
    /// Positions of the nodes to create, referenced by [`PlanNode::New`].
    pub new_nodes: Vec<(f64, f64)>,
    /// Existing nodes to move, with their new positions.
    pub moved: Vec<(i64, (f64, f64))>,
}

/// The part of `drag` along the normal of segment `a`-`b`, as a vector.
/// `None` for a zero-length segment.
pub fn normal_offset(a: (f64, f64), b: (f64, f64), drag: (f64, f64)) -> Option<(f64, f64)> {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = dx.hypot(dy);
    if len < MIN_OFFSET {
        return None;
    }
    let n = (-dy / len, dx / len);
    let t = drag.0 * n.0 + drag.1 * n.1;
    Some((n.0 * t, n.1 * t))
}

/// Plan an extrude of segment `segment` (node `segment` to `segment + 1`) of
/// the way `way` by `drag`, constrained to the segment's normal. A way whose
/// first and last ids match (and has at least 4 entries) is a closed ring.
/// Returns `None` for an invalid segment or a (near-)zero offset.
pub fn plan_extrude(
    way: &[SegmentNode],
    segment: usize,
    drag: (f64, f64),
    kind: ExtrudeKind,
) -> Option<ExtrudePlan> {
    let n = way.len();
    if n < 2 || segment + 1 >= n {
        return None;
    }
    let closed = n >= 4 && way[0].id == way[n - 1].id;
    let m = if closed { n - 1 } else { n };
    let ia = segment;
    let ib = if closed {
        (segment + 1) % m
    } else {
        segment + 1
    };
    let (a, b) = (way[ia], way[ib]);
    if a.id == b.id {
        return None;
    }
    let off = normal_offset(a.pos, b.pos, drag)?;
    if off.0.hypot(off.1) < MIN_OFFSET {
        return None;
    }
    let shifted = |p: (f64, f64)| (p.0 + off.0, p.1 + off.1);

    let existing: Vec<PlanNode> = way.iter().map(|w| PlanNode::Existing(w.id)).collect();

    if kind == ExtrudeKind::Move {
        return Some(ExtrudePlan {
            nodes: existing,
            new_nodes: Vec::new(),
            moved: vec![(a.id, shifted(a.pos)), (b.id, shifted(b.pos))],
        });
    }

    let prev = if closed {
        Some(way[(ia + m - 1) % m])
    } else if ia > 0 {
        Some(way[ia - 1])
    } else {
        None
    };
    let next = if closed {
        Some(way[(ib + 1) % m])
    } else if ib + 1 < n {
        Some(way[ib + 1])
    } else {
        None
    };

    // The neighbour runs along the drag direction when it is (nearly)
    // perpendicular to A-B.
    let ab_len = (b.pos.0 - a.pos.0).hypot(b.pos.1 - a.pos.1);
    let ab = ((b.pos.0 - a.pos.0) / ab_len, (b.pos.1 - a.pos.1) / ab_len);
    let sin_tol = PARALLEL_TOLERANCE_DEG.to_radians().sin();
    let along_drag = |end: SegmentNode, other: SegmentNode| -> bool {
        let (vx, vy) = (end.pos.0 - other.pos.0, end.pos.1 - other.pos.1);
        let len = vx.hypot(vy);
        len > MIN_OFFSET && ((vx * ab.0 + vy * ab.1) / len).abs() <= sin_tol
    };
    let move_a = a.movable && prev.is_some_and(|p| p.id != b.id && along_drag(a, p));
    let move_b = b.movable && next.is_some_and(|q| q.id != a.id && along_drag(b, q));

    let mut moved = Vec::new();
    let mut new_nodes = Vec::new();
    let mut inserted = Vec::new();
    if move_a {
        moved.push((a.id, shifted(a.pos)));
    } else {
        inserted.push(PlanNode::New(new_nodes.len()));
        new_nodes.push(shifted(a.pos));
    }
    if move_b {
        moved.push((b.id, shifted(b.pos)));
    } else {
        inserted.push(PlanNode::New(new_nodes.len()));
        new_nodes.push(shifted(b.pos));
    }

    let mut nodes = Vec::with_capacity(n + 2);
    for (k, node) in existing.into_iter().enumerate() {
        nodes.push(node);
        if k == ia {
            nodes.extend(inserted.iter().copied());
        }
    }
    Some(ExtrudePlan {
        nodes,
        new_nodes,
        moved,
    })
}
