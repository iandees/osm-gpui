//! Editing building heights on the tilted map, as the `building-3d`
//! extension does: drag a roof up or down to change `height`, Cmd-drag it
//! to lift the whole part, or drag the underside of a raised part to change
//! `min_height`; Shift steps any of these a floor at a time. Pure: heights
//! in, tags out.

use crate::tags::Tags;

/// The thinnest a part may be squeezed to (metres).
pub const MIN_THICKNESS_M: f64 = 0.5;
/// Storey height assumed when a part's tags don't imply one.
pub const LEVEL_HEIGHT_M: f64 = 3.0;

/// Which height a vertical drag changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerticalEdit {
    /// The top (roof): `height`.
    Top,
    /// The underside of a raised part: `min_height`.
    Bottom,
    /// The whole part, keeping its thickness (Shift-drag of the roof).
    Lift,
}

/// A part's bottom and top, in metres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Heights {
    pub min: f64,
    pub top: f64,
}

/// The height a drag of `edit` started from (what the pointer moves).
pub fn grabbed(h: Heights, edit: VerticalEdit) -> f64 {
    match edit {
        VerticalEdit::Top => h.top,
        VerticalEdit::Bottom | VerticalEdit::Lift => h.min,
    }
}

/// `h` with the edited height moved to `value` (metres), kept physically
/// sensible: the bottom never below ground nor above the top.
pub fn apply_vertical(h: Heights, edit: VerticalEdit, value: f64) -> Heights {
    match edit {
        VerticalEdit::Top => Heights {
            min: h.min,
            top: value.max(h.min + MIN_THICKNESS_M),
        },
        VerticalEdit::Bottom => Heights {
            min: value.clamp(0.0, (h.top - MIN_THICKNESS_M).max(0.0)),
            top: h.top,
        },
        VerticalEdit::Lift => {
            let thickness = h.top - h.min;
            let min = value.max(0.0);
            Heights {
                min,
                top: min + thickness,
            }
        }
    }
}

/// Round a dragged height to 0.1 m, or pull it onto the nearest of
/// `candidates` (other buildings' tops and bottoms) within `tolerance`.
pub fn snap_height(raw: f64, candidates: &[f64], tolerance: f64) -> f64 {
    candidates
        .iter()
        .copied()
        .filter(|c| (c - raw).abs() <= tolerance)
        .min_by(|a, b| (a - raw).abs().total_cmp(&(b - raw).abs()))
        .unwrap_or((raw * 10.0).round() / 10.0)
}

/// A height as a tag value: metres, at most two decimals, no trailing zeros.
pub fn format_height(m: f64) -> String {
    let rounded = (m * 100.0).round() / 100.0;
    let s = format!("{rounded:.2}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" {
        "0".to_string()
    } else {
        s.to_string()
    }
}

/// `raw` moved onto the nearest whole number of `floor`-high storeys from
/// `origin`: a height drag stepping a floor at a time.
pub fn snap_to_floors(raw: f64, origin: f64, floor: f64) -> f64 {
    if floor <= 0.0 {
        return raw;
    }
    origin + ((raw - origin) / floor).round() * floor
}

/// The storey height `tags` imply: the wall height over `building:levels`,
/// else the default.
pub fn level_height(tags: &Tags, old: Heights) -> f64 {
    tags.get("building:levels")
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|l| *l >= 1.0)
        .map(|l| (old.top - old.min).max(0.0) / l)
        .filter(|lh| (1.5..=10.0).contains(lh))
        .unwrap_or(LEVEL_HEIGHT_M)
}

/// The tags of a part whose heights went from `old` to `new`: `height` and
/// `min_height` in metres, and, when the part counts storeys,
/// `building:levels` / `building:min_level` rescaled by the storey height
/// they implied, so both descriptions keep agreeing.
pub fn retag_heights(tags_in: &Tags, old: Heights, new: Heights) -> Tags {
    let mut t = tags_in.clone();
    t.insert("height", format_height(new.top));
    if new.min > 0.005 {
        t.insert("min_height", format_height(new.min));
    } else {
        t.remove("min_height");
    }
    let lh = level_height(tags_in, old);
    if t.contains_key("building:levels") {
        let levels = ((new.top - new.min) / lh).round().max(1.0);
        t.insert("building:levels", format!("{levels}"));
    }
    if t.contains_key("building:min_level")
        || (new.min > 0.005 && t.contains_key("building:levels"))
    {
        let min_level = (new.min / lh).round();
        if min_level > 0.0 {
            t.insert("building:min_level", format!("{min_level}"));
        } else {
            t.remove("building:min_level");
        }
    }
    t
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
    let mut t = Tags::new();
    for (k, v) in source.iter() {
        if PART_KEYS.contains(&k.as_str()) || k.starts_with("roof:") {
            t.insert(k.clone(), v.clone());
        }
    }
    t.insert("building:part", "yes");
    t
}

/// Split a part with tags `t` and heights `h` at height `at`: the tags of
/// the lower piece (flat-roofed, topping out at `at`) and of the upper
/// piece (starting at `at`, keeping the roof). `None` unless `at` is
/// inside the walls by more than the thinnest a part may be.
pub fn split_at_height(t: &Tags, h: Heights, at: f64) -> Option<(Tags, Tags)> {
    if at <= h.min + MIN_THICKNESS_M || at >= h.top - MIN_THICKNESS_M {
        return None;
    }
    let mut lower = retag_heights(
        t,
        h,
        Heights {
            min: h.min,
            top: at,
        },
    );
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
    let upper = retag_heights(
        t,
        h,
        Heights {
            min: at,
            top: h.top,
        },
    );
    Some((lower, upper))
}

/// A planar point (Mercator x, y).
pub type Pt = (f64, f64);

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
/// infinite line through `p` and `q`. Vertices within `snap` of the line are
/// used as cut points instead of creating new ones next to them.
pub fn split_ring(ring: &[Pt], p: Pt, q: Pt, snap: f64) -> Result<RingSplit, SplitError> {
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
            if d.abs() < snap {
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
    let mut seq = Vec::with_capacity(n + new_points.len());
    for i in 0..n {
        seq.push(RingVertex::Existing(i));
        for (k, (_, seg)) in new_points.iter().enumerate() {
            if *seg == i {
                seq.push(RingVertex::New(k));
            }
        }
    }
    let pos = |c: RingVertex| seq.iter().position(|v| *v == c);
    let (Some(c0), Some(c1)) = (pos(cuts[0]), pos(cuts[1])) else {
        return Err(SplitError::NoCrossing);
    };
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

/// Direction (radians from east) of the longest segment of `ring` (open):
/// new rectangles line up with the building.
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

/// Height (Mercator meters) where the ray `origin + t·dir` crosses the
/// upright plane through `anchor` that faces the ray's horizontal
/// direction: how far up or down a vertical drag that grabbed `anchor` has
/// gone. `None` when the ray runs along the plane.
pub fn drag_height(origin: [f64; 3], dir: [f64; 3], anchor: [f64; 3]) -> Option<f64> {
    let n = [dir[0], dir[1]];
    let den = n[0] * dir[0] + n[1] * dir[1];
    if den.abs() < 1e-12 {
        return None;
    }
    let t = (n[0] * (anchor[0] - origin[0]) + n[1] * (anchor[1] - origin[1])) / den;
    let z = origin[2] + dir[2] * t;
    (t > 0.0 && z.is_finite()).then_some(z)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(kv: &[(&str, &str)]) -> Tags {
        let mut t = Tags::new();
        for (k, v) in kv {
            t.insert(*k, *v);
        }
        t
    }

    #[test]
    fn floor_steps_count_from_their_origin() {
        assert_eq!(snap_to_floors(13.9, 0.0, 3.0), 15.0);
        assert_eq!(snap_to_floors(13.4, 0.0, 3.0), 12.0);
        // From a part's base at 4 m: 4 + 3 floors.
        assert_eq!(snap_to_floors(12.0, 4.0, 3.0), 13.0);
        assert_eq!(snap_to_floors(7.3, 1.0, 0.0), 7.3);
    }

    #[test]
    fn vertical_edits_stay_physical() {
        let h = Heights {
            min: 3.0,
            top: 12.0,
        };
        assert_eq!(apply_vertical(h, VerticalEdit::Top, 20.0).top, 20.0);
        assert_eq!(apply_vertical(h, VerticalEdit::Top, 1.0).top, 3.5);
        assert_eq!(apply_vertical(h, VerticalEdit::Bottom, -4.0).min, 0.0);
        assert_eq!(apply_vertical(h, VerticalEdit::Bottom, 30.0).min, 11.5);
        let lifted = apply_vertical(h, VerticalEdit::Lift, 6.0);
        assert_eq!((lifted.min, lifted.top), (6.0, 15.0));
    }

    #[test]
    fn retagging_keeps_levels_in_step_with_the_height() {
        let t = tags(&[("building", "yes"), ("building:levels", "4")]);
        let old = Heights {
            min: 0.0,
            top: 12.0,
        };
        let new = Heights {
            min: 0.0,
            top: 18.0,
        };
        let out = retag_heights(&t, old, new);
        assert_eq!(out.get("height"), Some("18"));
        assert_eq!(out.get("building:levels"), Some("6"));
        assert_eq!(out.get("min_height"), None);
        let raised = retag_heights(
            &t,
            old,
            Heights {
                min: 6.0,
                top: 18.0,
            },
        );
        assert_eq!(raised.get("min_height"), Some("6"));
        assert_eq!(raised.get("building:min_level"), Some("2"));
        assert_eq!(raised.get("building:levels"), Some("4"));
    }

    #[test]
    fn a_drag_reads_heights_on_the_plane_through_the_grabbed_point() {
        // Eye 100 m up, 100 m north, looking south; anchor at the origin,
        // 10 m up. Straight at the anchor reads its own height.
        let origin = [0.0, 100.0, 100.0];
        let anchor = [0.0, 0.0, 10.0];
        let dir = [0.0, -100.0, -90.0];
        assert!((drag_height(origin, dir, anchor).unwrap() - 10.0).abs() < 1e-9);
        // Aimed higher, it reads higher.
        let up = [0.0, -100.0, -70.0];
        assert!((drag_height(origin, up, anchor).unwrap() - 30.0).abs() < 1e-9);
        assert_eq!(snap_height(12.04, &[], 0.5), 12.0);
        assert_eq!(snap_height(12.3, &[12.5], 0.5), 12.5);
        assert_eq!(format_height(12.50), "12.5");
    }

    #[test]
    fn a_line_across_a_square_splits_it_in_two() {
        let sq = [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)];
        let s = split_ring(&sq, (5.0, -1.0), (5.0, 11.0), 0.05).unwrap();
        assert_eq!(s.new_points.len(), 2);
        assert_eq!(s.a.len(), 4);
        assert_eq!(s.b.len(), 4);
        // Through two corners: no new points, two triangles.
        let d = split_ring(&sq, (0.0, 0.0), (10.0, 10.0), 0.05).unwrap();
        assert!(d.new_points.is_empty());
        assert_eq!((d.a.len(), d.b.len()), (3, 3));
        assert_eq!(
            split_ring(&sq, (20.0, 0.0), (20.0, 10.0), 0.05),
            Err(SplitError::NoCrossing)
        );
        // A U shape crossed through both arms: more than two pieces.
        let u = [
            (0.0, 0.0),
            (30.0, 0.0),
            (30.0, 20.0),
            (20.0, 20.0),
            (20.0, 10.0),
            (10.0, 10.0),
            (10.0, 20.0),
            (0.0, 20.0),
        ];
        assert_eq!(
            split_ring(&u, (-1.0, 15.0), (31.0, 15.0), 0.05),
            Err(SplitError::TooManyCrossings)
        );
    }

    #[test]
    fn splitting_at_a_height_makes_a_lower_and_an_upper_part() {
        let t = tags(&[
            ("building:part", "yes"),
            ("height", "20"),
            ("roof:shape", "gabled"),
        ]);
        let h = Heights {
            min: 0.0,
            top: 20.0,
        };
        let (lower, upper) = split_at_height(&t, h, 8.0).unwrap();
        assert_eq!(lower.get("height"), Some("8"));
        assert_eq!(lower.get("roof:shape"), None);
        assert_eq!(upper.get("min_height"), Some("8"));
        assert_eq!(upper.get("height"), Some("20"));
        assert_eq!(upper.get("roof:shape"), Some("gabled"));
        assert!(split_at_height(&t, h, 0.2).is_none());
        assert!(split_at_height(&t, h, 19.9).is_none());
        let from_outline = part_tags_from(
            &tags(&[("building", "yes"), ("name", "X"), ("height", "20")]),
            true,
        );
        assert_eq!(from_outline.get("building:part"), Some("yes"));
        assert_eq!(from_outline.get("name"), None);
        assert_eq!(from_outline.get("height"), Some("20"));
    }

    #[test]
    fn rectangles_line_up_with_the_angle_and_wind_counter_clockwise() {
        let r = rectangle((0.0, 0.0), (4.0, 3.0), 0.0);
        assert_eq!(r, [(0.0, 0.0), (4.0, 0.0), (4.0, 3.0), (0.0, 3.0)]);
        let flipped = rectangle((0.0, 0.0), (4.0, -3.0), 0.0);
        let area: f64 = (0..4)
            .map(|i| {
                let (a, b) = (flipped[i], flipped[(i + 1) % 4]);
                a.0 * b.1 - b.0 * a.1
            })
            .sum();
        assert!(area > 0.0);
        assert_eq!(snap_point((1.0, 1.0), &[(1.2, 1.0)], 0.5), (1.2, 1.0));
    }
}
