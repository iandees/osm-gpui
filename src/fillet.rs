//! Fillet mode's geometry: round off a sharp corner of a way with a circular
//! arc tangent to both of the corner's segments.
//!
//! The user drags the corner's node inward. How far the cursor has moved along
//! the corner's bisector, damped by [`pulled_depth`] so the curve lags behind
//! the cursor, gives the "depth" that fixes the arc: the arc's midpoint (its
//! apex) lands that far in along the bisector, and the arc meets each segment
//! tangentially. Everything is planar and in metres (see
//! `geometry::LocalProjection`), so node spacing means the same at any zoom.

pub type Pt = (f64, f64);

/// The largest angle one generated segment of the arc may turn through.
pub const MAX_STEP_DEGREES: f64 = 15.0;

/// The furthest the straight segments between generated nodes may stray from
/// the true arc, in metres.
pub const TOLERANCE_M: f64 = 0.25;

/// Generated segments are not made shorter than this (metres), so a tiny
/// fillet does not get a cloud of nodes.
pub const MIN_SEGMENT_M: f64 = 1.0;

/// A tangent point this close (metres) to the neighbouring node reuses that
/// node rather than adding one on top of it.
pub const REUSE_NEIGHBOUR_M: f64 = 0.05;

/// Corners straighter than this, or sharper than its supplement, have no
/// sensible fillet.
const MIN_TURN_DEGREES: f64 = 1.0;

/// How fast the arc's apex follows the drag near the corner: at first it moves
/// this fraction of the cursor's distance, so the cursor runs ahead of the
/// curve and stays out of its way. See [`pulled_depth`].
pub const PULL_GAIN: f64 = 0.5;

/// A corner: the node being rounded and its neighbours along the two
/// segments that meet there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Corner {
    pub corner: Pt,
    pub a: Pt,
    pub b: Pt,
}

/// The arc that replaces a corner.
#[derive(Clone, Debug, PartialEq)]
pub struct Fillet {
    /// From the tangent point on the `a` segment to the one on the `b`
    /// segment. `arc[apex]` is the arc's midpoint, where the corner's own
    /// node goes; `apex` is always `arc.len() / 2`.
    pub arc: Vec<Pt>,
    pub apex: usize,
    pub radius: f64,
    /// The first (last) arc point is the `a` (`b`) neighbour itself, within
    /// `REUSE_NEIGHBOUR_M`: use that node instead of adding a new one.
    pub reuses_a: bool,
    pub reuses_b: bool,
}

fn sub(a: Pt, b: Pt) -> Pt {
    (a.0 - b.0, a.1 - b.1)
}

fn len(v: Pt) -> f64 {
    v.0.hypot(v.1)
}

fn dot(a: Pt, b: Pt) -> f64 {
    a.0 * b.0 + a.1 * b.1
}

fn unit(v: Pt) -> Option<Pt> {
    let l = len(v);
    (l > f64::EPSILON).then(|| (v.0 / l, v.1 / l))
}

impl Corner {
    /// The unit direction from the corner into the angle (halfway between
    /// the two segments) and half the angle between the segments, in
    /// radians. `None` for a corner that is (nearly) straight or folds back
    /// on itself, or has a zero-length segment.
    pub fn bisector(&self) -> Option<(Pt, f64)> {
        let u1 = unit(sub(self.a, self.corner))?;
        let u2 = unit(sub(self.b, self.corner))?;
        let angle = dot(u1, u2).clamp(-1.0, 1.0).acos();
        let min = MIN_TURN_DEGREES.to_radians();
        if angle < min || angle > std::f64::consts::PI - min {
            return None;
        }
        let bis = unit((u1.0 + u2.0, u1.1 + u2.1))?;
        Some((bis, angle / 2.0))
    }

    /// How far `cursor` (in the corner's plane) has been dragged into the
    /// angle: its distance from the corner along the bisector. Negative when
    /// dragged outward.
    pub fn depth(&self, cursor: Pt) -> Option<f64> {
        let (bis, _) = self.bisector()?;
        Some(dot(sub(cursor, self.corner), bis))
    }

    /// The deepest the apex can go: where the arc reaches the end of the
    /// shorter segment.
    pub fn max_depth(&self) -> Option<f64> {
        let (_, half) = self.bisector()?;
        let la = len(sub(self.a, self.corner));
        let lb = len(sub(self.b, self.corner));
        let radius = la.min(lb) * half.tan();
        let sin = half.sin();
        Some(radius * (1.0 - sin) / sin)
    }

    /// How well a drag in direction `drag` (from the corner) aims into this
    /// corner: the cosine between the drag and the bisector. Used to pick
    /// which of several corners at one node the user means.
    pub fn alignment(&self, drag: Pt) -> Option<f64> {
        let (bis, _) = self.bisector()?;
        Some(dot(unit(drag)?, bis))
    }
}

/// The corner among `corners` (all at the same node) that a drag from the
/// node in direction `drag` aims into, if the drag aims into any of them.
pub fn pick_corner(corners: &[Corner], drag: Pt) -> Option<usize> {
    corners
        .iter()
        .enumerate()
        .filter_map(|(i, c)| Some((i, c.alignment(drag)?)))
        .filter(|&(_, cos)| cos > 0.0)
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// The apex depth for a cursor dragged `cursor_depth` into `corner`: a damped
/// pull that eases toward the deepest fillet the corner allows,
/// `max * (1 - exp(-PULL_GAIN * cursor_depth / max))`. Near the corner the
/// apex moves `PULL_GAIN` as far as the cursor; further in, each pixel of drag
/// changes the curve less and less, for fine control of a large fillet. The
/// apex never overtakes the cursor or the limit. `None` for a degenerate
/// corner; non-positive depths pass through (and make no fillet).
pub fn pulled_depth(corner: &Corner, cursor_depth: f64) -> Option<f64> {
    let max = corner.max_depth()?;
    if cursor_depth <= 0.0 || max <= 0.0 {
        return Some(cursor_depth);
    }
    Some(max * (1.0 - (-PULL_GAIN * cursor_depth / max).exp()))
}

/// How many segments an arc of `radius` turning through `sweep` radians is
/// cut into: enough to keep within `TOLERANCE_M` and `MAX_STEP_DEGREES`, not
/// so many that segments get shorter than `MIN_SEGMENT_M`, and even, so a
/// node sits exactly at the arc's midpoint.
pub fn segment_count(radius: f64, sweep: f64) -> usize {
    let by_tolerance = if TOLERANCE_M >= 2.0 * radius {
        std::f64::consts::PI
    } else {
        2.0 * (1.0 - TOLERANCE_M / radius).acos()
    };
    let step = by_tolerance.min(MAX_STEP_DEGREES.to_radians()).max(1e-6);
    let mut n = ((sweep / step) - 1e-9).ceil().max(1.0) as usize;
    let by_length = (radius * sweep / MIN_SEGMENT_M).floor() as usize;
    n = n.min(by_length.max(2)).min(256);
    n.max(2).next_multiple_of(2)
}

/// The fillet of `corner` whose apex is `depth` metres into the angle along
/// the bisector. The arc grows with depth until it reaches the end of the
/// shorter segment, and stops there however far the drag goes. `None` for a
/// degenerate corner or a non-positive depth.
pub fn fillet(corner: &Corner, depth: f64) -> Option<Fillet> {
    let (bis, half) = corner.bisector()?;
    if depth <= 1e-6 {
        return None;
    }
    let (sin, tan) = (half.sin(), half.tan());
    // The apex sits r/sin(half) - r from the corner.
    let mut radius = depth * sin / (1.0 - sin);
    // The arc meets each segment r/tan(half) from the corner; it cannot run
    // past the shorter segment's far end.
    let la = len(sub(corner.a, corner.corner));
    let lb = len(sub(corner.b, corner.corner));
    let max_tangent = la.min(lb);
    radius = radius.min(max_tangent * tan);
    let tangent = radius / tan;
    let u1 = unit(sub(corner.a, corner.corner))?;
    let u2 = unit(sub(corner.b, corner.corner))?;
    let at = |u: Pt, d: f64| (corner.corner.0 + u.0 * d, corner.corner.1 + u.1 * d);
    let t1 = at(u1, tangent);
    let t2 = at(u2, tangent);
    let center = at(bis, radius / sin);

    let angle_of = |p: Pt| (p.1 - center.1).atan2(p.0 - center.0);
    let start = angle_of(t1);
    let sweep_total = std::f64::consts::PI - 2.0 * half;
    // The short way round from t1 to t2.
    let mut signed = (angle_of(t2) - start).rem_euclid(std::f64::consts::TAU);
    if signed > std::f64::consts::PI {
        signed -= std::f64::consts::TAU;
    }
    let n = segment_count(radius, sweep_total);
    let mut arc = Vec::with_capacity(n + 1);
    arc.push(t1);
    for i in 1..n {
        let theta = start + signed * (i as f64 / n as f64);
        arc.push((
            center.0 + radius * theta.cos(),
            center.1 + radius * theta.sin(),
        ));
    }
    arc.push(t2);
    let apex = n / 2;
    Some(Fillet {
        reuses_a: len(sub(t1, corner.a)) <= REUSE_NEIGHBOUR_M,
        reuses_b: len(sub(t2, corner.b)) <= REUSE_NEIGHBOUR_M,
        arc,
        apex,
        radius,
    })
}

/// A way's node list with a fillet spliced in. `a_side` are the new nodes
/// between neighbour `a` and `corner`, in order from `a`; `b_side` those
/// between `corner` and neighbour `b`, in order from the corner. Every
/// segment `a`–`corner` and `corner`–`b` of the way (either direction, any
/// number of times, a closed ring's wrap included) gets them; nothing else
/// changes. `None` if the way has no such segment.
pub fn splice<T: Copy + PartialEq>(
    way: &[T],
    corner: T,
    a: T,
    b: T,
    a_side: &[T],
    b_side: &[T],
) -> Option<Vec<T>> {
    let mut out = Vec::with_capacity(way.len() + a_side.len() + b_side.len());
    let mut changed = false;
    for (i, &n) in way.iter().enumerate() {
        if n != corner {
            out.push(n);
            continue;
        }
        let prev = i.checked_sub(1).map(|j| way[j]);
        let next = way.get(i + 1).copied();
        if prev == Some(a) {
            out.extend_from_slice(a_side);
            changed |= !a_side.is_empty();
        } else if prev == Some(b) {
            out.extend(b_side.iter().rev());
            changed |= !b_side.is_empty();
        }
        out.push(n);
        if next == Some(b) {
            out.extend_from_slice(b_side);
            changed |= !b_side.is_empty();
        } else if next == Some(a) {
            out.extend(a_side.iter().rev());
            changed |= !a_side.is_empty();
        }
    }
    changed.then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dist(a: Pt, b: Pt) -> f64 {
        len(sub(a, b))
    }

    /// A right angle at the origin with 100 m arms along +x and +y.
    const RIGHT: Corner = Corner {
        corner: (0.0, 0.0),
        a: (100.0, 0.0),
        b: (0.0, 100.0),
    };

    #[test]
    fn the_bisector_of_a_right_angle_is_the_diagonal() {
        let (bis, half) = RIGHT.bisector().unwrap();
        let s = std::f64::consts::FRAC_1_SQRT_2;
        assert!((bis.0 - s).abs() < 1e-12 && (bis.1 - s).abs() < 1e-12);
        assert!((half - std::f64::consts::FRAC_PI_4).abs() < 1e-12);
    }

    #[test]
    fn straight_and_folded_corners_have_no_fillet() {
        let straight = Corner {
            corner: (0.0, 0.0),
            a: (-10.0, 0.0),
            b: (10.0, 0.0),
        };
        assert!(straight.bisector().is_none());
        assert!(fillet(&straight, 1.0).is_none());
        let folded = Corner {
            corner: (0.0, 0.0),
            a: (10.0, 0.0),
            b: (10.0, 0.0),
        };
        assert!(folded.bisector().is_none());
    }

    #[test]
    fn the_apex_is_where_the_corner_was_dragged() {
        let f = fillet(&RIGHT, 10.0).unwrap();
        let (bis, _) = RIGHT.bisector().unwrap();
        let apex = f.arc[f.apex];
        assert!(dist(apex, (bis.0 * 10.0, bis.1 * 10.0)) < 1e-9);
        assert_eq!(f.apex, f.arc.len() / 2);
        assert_eq!(f.arc.len() % 2, 1, "an odd number of points");
    }

    #[test]
    fn every_arc_point_lies_on_one_circle_tangent_to_both_segments() {
        let f = fillet(&RIGHT, 10.0).unwrap();
        // Tangent to the x and y axes: centred at (r, r).
        let r = f.radius;
        for p in &f.arc {
            assert!((dist(*p, (r, r)) - r).abs() < 1e-9);
        }
        assert!(dist(f.arc[0], (r, 0.0)) < 1e-9);
        assert!(dist(*f.arc.last().unwrap(), (0.0, r)) < 1e-9);
        // depth = r / sin45 - r
        let depth = r * std::f64::consts::SQRT_2 - r;
        assert!((depth - 10.0).abs() < 1e-9);
    }

    #[test]
    fn the_arc_stops_at_the_shorter_segments_end() {
        let short = Corner {
            corner: (0.0, 0.0),
            a: (20.0, 0.0),
            b: (0.0, 100.0),
        };
        let f = fillet(&short, 1000.0).unwrap();
        assert!((f.radius - 20.0).abs() < 1e-9);
        assert!(f.reuses_a, "the tangent point is the a neighbour");
        assert!(!f.reuses_b);
        assert!(dist(f.arc[0], short.a) < 1e-9);
    }

    #[test]
    fn the_pull_lags_the_cursor_and_eases_toward_the_limit() {
        let max = RIGHT.max_depth().unwrap();
        // 100 m arms at a right angle: r = 100, depth = r(sqrt2 - 1).
        assert!((max - 100.0 * (std::f64::consts::SQRT_2 - 1.0)).abs() < 1e-9);
        // A small drag moves the apex about PULL_GAIN as far.
        let near = pulled_depth(&RIGHT, 1.0).unwrap();
        assert!((near - PULL_GAIN).abs() < 0.01, "{near}");
        let mut last = 0.0;
        for step in 1..=200 {
            let d = step as f64;
            let p = pulled_depth(&RIGHT, d).unwrap();
            assert!(p < d, "the apex stays behind the cursor");
            assert!(p < max, "and short of the limit");
            assert!(p > last, "and still grows");
            last = p;
        }
        // Equal drags change the curve less the deeper it is.
        let early = pulled_depth(&RIGHT, 20.0).unwrap() - pulled_depth(&RIGHT, 10.0).unwrap();
        let late = pulled_depth(&RIGHT, 110.0).unwrap() - pulled_depth(&RIGHT, 100.0).unwrap();
        assert!(late < early / 2.0, "{early} then {late}");
    }

    #[test]
    fn non_positive_depth_makes_nothing() {
        assert!(fillet(&RIGHT, 0.0).is_none());
        assert!(fillet(&RIGHT, -5.0).is_none());
    }

    #[test]
    fn segments_respect_the_step_and_length_limits() {
        // Big radius: tolerance-bound, steps well under 15 degrees.
        let f = fillet(&RIGHT, 40.0).unwrap();
        let r = f.radius;
        for w in f.arc.windows(2) {
            let chord = dist(w[0], w[1]);
            let step = 2.0 * (chord / (2.0 * r)).asin();
            assert!(step <= MAX_STEP_DEGREES.to_radians() + 1e-9);
            let sagitta = r * (1.0 - (step / 2.0).cos());
            assert!(sagitta <= TOLERANCE_M + 1e-9);
        }
        // Tiny radius: length-bound, but still a midpoint node.
        let tiny = fillet(&RIGHT, 0.2).unwrap();
        assert_eq!(tiny.arc.len(), 3);
    }

    #[test]
    fn segment_counts_are_even() {
        for r in [0.5, 3.0, 17.0, 250.0, 5000.0] {
            for sweep in [0.1, 1.0, 2.5] {
                let n = segment_count(r, sweep);
                assert!(n >= 2 && n.is_multiple_of(2), "r {r} sweep {sweep}: {n}");
            }
        }
    }

    #[test]
    fn acute_and_obtuse_corners_work() {
        for b in [(10.0, 100.0), (-100.0, 30.0)] {
            let c = Corner {
                corner: (0.0, 0.0),
                a: (100.0, 0.0),
                b,
            };
            let f = fillet(&c, 3.0).unwrap();
            let (bis, _) = c.bisector().unwrap();
            assert!(dist(f.arc[f.apex], (bis.0 * 3.0, bis.1 * 3.0)) < 1e-9);
        }
    }

    #[test]
    fn the_drag_picks_the_corner_it_aims_into() {
        // A cross: four corners at the origin.
        let arms = [(10.0, 0.0), (0.0, 10.0), (-10.0, 0.0), (0.0, -10.0)];
        let corners: Vec<Corner> = (0..4)
            .map(|i| Corner {
                corner: (0.0, 0.0),
                a: arms[i],
                b: arms[(i + 1) % 4],
            })
            .collect();
        assert_eq!(pick_corner(&corners, (1.0, 1.0)), Some(0));
        assert_eq!(pick_corner(&corners, (-1.0, 0.9)), Some(1));
        assert_eq!(pick_corner(&corners, (0.0, 0.0)), None);
        // A single corner dragged outward is not picked.
        assert_eq!(pick_corner(&corners[..1], (-1.0, -1.0)), None);
    }

    #[test]
    fn splice_puts_the_arc_into_an_interior_corner() {
        let way = [1, 2, 3, 4];
        let out = splice(&way, 3, 2, 4, &[10, 11], &[12, 13]).unwrap();
        assert_eq!(out, vec![1, 2, 10, 11, 3, 12, 13, 4]);
    }

    #[test]
    fn splice_follows_a_reversed_way() {
        let way = [4, 3, 2, 1];
        let out = splice(&way, 3, 2, 4, &[10, 11], &[12, 13]).unwrap();
        assert_eq!(out, vec![4, 13, 12, 3, 11, 10, 2, 1]);
    }

    #[test]
    fn splice_handles_two_ways_meeting_at_the_corner() {
        // Way A ends at the corner from a; way B starts there towards b.
        let a = splice(&[1, 2, 3], 3, 2, 4, &[10], &[12]).unwrap();
        let b = splice(&[3, 4, 5], 3, 2, 4, &[10], &[12]).unwrap();
        assert_eq!(a, vec![1, 2, 10, 3]);
        assert_eq!(b, vec![3, 12, 4, 5]);
    }

    #[test]
    fn splice_wraps_a_closed_ring() {
        // Corner 1 is the ring's start and end; neighbours 4 (before) and 2.
        let ring = [1, 2, 3, 4, 1];
        let out = splice(&ring, 1, 4, 2, &[10], &[12]).unwrap();
        assert_eq!(out, vec![1, 12, 2, 3, 4, 10, 1]);
    }

    #[test]
    fn splice_leaves_ways_without_the_segments_alone() {
        // A way crossing through the corner on other segments.
        assert_eq!(splice(&[7, 3, 8], 3, 2, 4, &[10], &[12]), None);
    }
}
