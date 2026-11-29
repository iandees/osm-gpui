//! The 3D view's edits, planned as pure functions over the local metric
//! frame: push/pull of heights, splitting a footprint along a line or a part
//! at a height, drawing a new rectangular part, and the tag rewrites they
//! need. The app turns the plans into OSM changes and undo steps.

use std::collections::HashMap;

use glam::Vec3;

use crate::camera::{OrbitCamera, Ray};
use crate::model::Pt;
use crate::tags::{self, Heights, MIN_THICKNESS_M};

pub type Tags = HashMap<String, String>;

// --- heights ----------------------------------------------------------------

/// Which height a vertical drag changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerticalEdit {
    /// The top (roof) of a part: `height`.
    Top,
    /// The underside of a raised part: `min_height`.
    Bottom,
    /// The whole part, keeping its thickness (Shift-drag of the roof).
    Lift,
}

/// Height of the point under the cursor on the vertical plane through
/// `anchor` that faces the camera — how far up or down a vertical drag
/// that grabbed `anchor` has gone.
pub fn drag_height(ray: &Ray, anchor: Vec3, camera: &OrbitCamera) -> Option<f32> {
    ray.hit_plane(anchor, camera.forward_flat())
        .map(|p| p.z)
        .filter(|z| z.is_finite())
}

/// Round `raw` to 0.1 m, or pull it onto the nearest of `candidates`
/// within `tolerance` metres (other parts' tops and bottoms), unless
/// snapping is off.
pub fn snap_height(raw: f64, candidates: &[f64], tolerance: f64, snap: bool) -> f64 {
    if snap {
        if let Some(c) = candidates
            .iter()
            .copied()
            .filter(|c| (c - raw).abs() <= tolerance)
            .min_by(|a, b| (a - raw).abs().total_cmp(&(b - raw).abs()))
        {
            return c;
        }
    }
    (raw * 10.0).round() / 10.0
}

/// `h` with the edited height moved to `value` (an absolute height in
/// metres), kept physically sensible: the bottom never goes below ground or
/// above the top.
pub fn apply_vertical(h: &Heights, edit: VerticalEdit, value: f64) -> Heights {
    let mut out = h.clone();
    match edit {
        VerticalEdit::Top => {
            out.height = value.max(h.min_height + h.roof_height.max(MIN_THICKNESS_M));
        }
        VerticalEdit::Bottom => {
            out.min_height = value.clamp(0.0, h.wall_top() - MIN_THICKNESS_M).max(0.0);
        }
        VerticalEdit::Lift => {
            let thickness = h.height - h.min_height;
            out.min_height = value.max(0.0);
            out.height = out.min_height + thickness;
        }
    }
    out
}

/// The part's tags rewritten for new heights: `height` and `min_height` in
/// metres, and — when the part counts storeys — `building:levels` /
/// `building:min_level` rescaled with the storey height they implied, so
/// the two descriptions keep agreeing.
pub fn retag_heights(tags_in: &Tags, old: &Heights, new: &Heights) -> Tags {
    let mut t = tags_in.clone();
    t.insert("height".into(), tags::format_height(new.height));
    if new.min_height > 0.005 {
        t.insert("min_height".into(), tags::format_height(new.min_height));
    } else {
        t.remove("min_height");
    }
    let level_height = level_height(tags_in, old);
    if t.contains_key("building:levels") {
        let levels = (new.wall_top() / level_height).round().max(1.0);
        t.insert("building:levels".into(), format!("{levels}"));
    }
    if t.contains_key("building:min_level")
        || (new.min_height > 0.005 && t.contains_key("building:levels"))
    {
        let min_level = (new.min_height / level_height).round();
        if min_level > 0.0 {
            t.insert("building:min_level".into(), format!("{min_level}"));
        } else {
            t.remove("building:min_level");
        }
    }
    t
}

/// The storey height a part's tags imply: its wall height over its
/// `building:levels`, else the default.
fn level_height(t: &Tags, h: &Heights) -> f64 {
    t.get("building:levels")
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|l| *l >= 1.0)
        .map(|l| h.wall_top() / l)
        .filter(|lh| (1.5..=10.0).contains(lh))
        .unwrap_or(tags::LEVEL_HEIGHT_M)
}

/// The tags that describe a solid's shape and look, copied from a building
/// outline onto the parts made from it.
const PART_KEYS: &[&str] = &[
    "height",
    "min_height",
    "building:levels",
    "building:min_level",
    "building:colour",
    "building:material",
];

/// Tags for a new `building:part` cut from `source` (a part, copied whole,
/// or a building outline, of which only the shape/look keys carry over).
pub fn part_tags_from(source: &Tags, source_is_outline: bool) -> Tags {
    if !source_is_outline {
        return source.clone();
    }
    let mut t: Tags = source
        .iter()
        .filter(|(k, _)| PART_KEYS.contains(&k.as_str()) || k.starts_with("roof:"))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    t.insert("building:part".into(), "yes".into());
    t
}

/// Split a part at height `at`: the tags of the lower piece (flat-roofed,
/// topping out at `at`) and of the upper piece (starting at `at`, keeping
/// the roof). `None` unless `at` is strictly inside the walls.
pub fn split_at_height(t: &Tags, h: &Heights, at: f64) -> Option<(Tags, Tags)> {
    if at <= h.min_height + MIN_THICKNESS_M || at >= h.wall_top() - MIN_THICKNESS_M {
        return None;
    }
    let lower_h = Heights {
        min_height: h.min_height,
        height: at,
        roof_height: 0.0,
    };
    let mut lower = retag_heights(t, h, &lower_h);
    for k in [
        "roof:shape",
        "roof:height",
        "roof:levels",
        "roof:orientation",
        "roof:direction",
        "roof:angle",
    ] {
        lower.remove(k);
    }
    let upper_h = Heights {
        min_height: at,
        height: h.height,
        roof_height: h.roof_height,
    };
    let upper = retag_heights(t, h, &upper_h);
    Some((lower, upper))
}

/// Per-key differences between two tag sets: (key, before, after), sorted
/// by key.
pub fn diff_tags(before: &Tags, after: &Tags) -> Vec<(String, Option<String>, Option<String>)> {
    let mut keys: Vec<&String> = before.keys().chain(after.keys()).collect();
    keys.sort();
    keys.dedup();
    keys.into_iter()
        .filter_map(|k| {
            let (b, a) = (before.get(k), after.get(k));
            (b != a).then(|| (k.clone(), b.cloned(), a.cloned()))
        })
        .collect()
}

// --- splitting a footprint along a line --------------------------------------

/// A vertex of a ring produced by [`split_ring`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RingVertex {
    /// `ring[i]` of the input.
    Existing(usize),
    /// `RingSplit::new_points[i]`.
    New(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub struct RingSplit {
    /// Points to create, each with the input segment it lies on (segment `i`
    /// runs from `ring[i]` to `ring[i + 1]`).
    pub new_points: Vec<(Pt, usize)>,
    /// The two pieces, open (no closing repeat), each starting at a cut.
    pub a: Vec<RingVertex>,
    pub b: Vec<RingVertex>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitError {
    /// The line misses the footprint or only touches it.
    NoCrossing,
    /// The line crosses the outline more than twice (a concave footprint);
    /// it would make more than two pieces.
    TooManyCrossings,
}

/// Split a simple polygon `ring` (open, no closing repeat) along the
/// infinite line through `p` and `q`. Vertices within `SNAP_M` of the line
/// are used as cut points instead of creating new ones next to them.
pub fn split_ring(ring: &[Pt], p: Pt, q: Pt) -> Result<RingSplit, SplitError> {
    const SNAP_M: f64 = 0.05;
    let n = ring.len();
    let (dx, dy) = (q.0 - p.0, q.1 - p.1);
    let len = dx.hypot(dy);
    if n < 3 || len < 1e-9 {
        return Err(SplitError::NoCrossing);
    }
    // Signed distance of each vertex from the line.
    let side: Vec<f64> = ring
        .iter()
        .map(|v| {
            let d = (dx * (v.1 - p.1) - dy * (v.0 - p.0)) / len;
            if d.abs() < SNAP_M {
                0.0
            } else {
                d
            }
        })
        .collect();

    // Cut points in ring order: on-line vertices and edge crossings.
    let mut cuts: Vec<RingVertex> = Vec::new();
    let mut new_points: Vec<(Pt, usize)> = Vec::new();
    for i in 0..n {
        let j = (i + 1) % n;
        if side[i] == 0.0 {
            cuts.push(RingVertex::Existing(i));
        }
        if side[i] * side[j] < 0.0 {
            let t = side[i] / (side[i] - side[j]);
            let (a, b) = (ring[i], ring[j]);
            new_points.push(((a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t), i));
            cuts.push(RingVertex::New(new_points.len() - 1));
        }
    }
    // An on-line vertex where the polygon only touches the line (both
    // neighbours on the same side) is not a cut.
    cuts.retain(|c| match *c {
        RingVertex::Existing(i) => {
            let prev = side[(i + n - 1) % n];
            let next = side[(i + 1) % n];
            prev * next < 0.0 || (prev == 0.0) != (next == 0.0)
        }
        RingVertex::New(_) => true,
    });
    // Along an edge lying on the line, only its far end counts: drop a cut
    // vertex whose successor is also a cut on the line.
    let on_line_edge = |i: usize| side[i] == 0.0 && side[(i + 1) % n] == 0.0;
    cuts.retain(|c| match *c {
        RingVertex::Existing(i) => !on_line_edge(i),
        RingVertex::New(_) => true,
    });
    match cuts.len() {
        0 | 1 => return Err(SplitError::NoCrossing),
        2 => {}
        _ => return Err(SplitError::TooManyCrossings),
    }
    // Walk the ring from each cut to the other.
    let seq: Vec<RingVertex> = {
        let mut s = Vec::with_capacity(n + new_points.len());
        for i in 0..n {
            s.push(RingVertex::Existing(i));
            for (k, (_, seg)) in new_points.iter().enumerate() {
                if *seg == i {
                    s.push(RingVertex::New(k));
                }
            }
        }
        s
    };
    let pos = |c: RingVertex| seq.iter().position(|v| *v == c).unwrap();
    let (c0, c1) = (pos(cuts[0]), pos(cuts[1]));
    let walk = |from: usize, to: usize| -> Vec<RingVertex> {
        let mut out = Vec::new();
        let mut k = from;
        loop {
            out.push(seq[k]);
            if k == to {
                break;
            }
            k = (k + 1) % seq.len();
        }
        out
    };
    let a = walk(c0, c1);
    let b = walk(c1, c0);
    if a.len() < 3 || b.len() < 3 {
        return Err(SplitError::NoCrossing);
    }
    Ok(RingSplit { new_points, a, b })
}

// --- drawing a rectangle -----------------------------------------------------

/// Direction (radians from east) of the longest segment of `ring`: new
/// rectangles line up with the building.
pub fn dominant_angle(ring: &[Pt]) -> f64 {
    let n = ring.len();
    (0..n)
        .map(|i| {
            let (a, b) = (ring[i], ring[(i + 1) % n]);
            ((b.0 - a.0).hypot(b.1 - a.1), (b.1 - a.1).atan2(b.0 - a.0))
        })
        .max_by(|x, y| x.0.total_cmp(&y.0))
        .map_or(0.0, |(_, ang)| ang)
}

/// The rectangle with opposite corners `start` and `end`, its sides along
/// `angle` and its perpendicular, counter-clockwise.
pub fn rectangle(start: Pt, end: Pt, angle: f64) -> [Pt; 4] {
    let (u, v) = ((angle.cos(), angle.sin()), (-angle.sin(), angle.cos()));
    let d = (end.0 - start.0, end.1 - start.1);
    let (du, dv) = (d.0 * u.0 + d.1 * u.1, d.0 * v.0 + d.1 * v.1);
    let at = |a: f64, b: f64| (start.0 + u.0 * a + v.0 * b, start.1 + u.1 * a + v.1 * b);
    let corners = [at(0.0, 0.0), at(du, 0.0), at(du, dv), at(0.0, dv)];
    if du * dv < 0.0 {
        [corners[0], corners[3], corners[2], corners[1]]
    } else {
        corners
    }
}

/// Snap `p` to the nearest of `candidates` within `tolerance`.
pub fn snap_point(p: Pt, candidates: &[Pt], tolerance: f64) -> Pt {
    candidates
        .iter()
        .copied()
        .map(|c| (c, (c.0 - p.0).hypot(c.1 - p.1)))
        .filter(|(_, d)| *d <= tolerance)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map_or(p, |(c, _)| c)
}

