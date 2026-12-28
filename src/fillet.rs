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
    (l > f64::EPSILON).then_some((v.0 / l, v.1 / l))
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

fn cross(a: Pt, b: Pt) -> f64 {
    a.0 * b.1 - a.1 * b.0
}

/// A bend: a run of nodes between two straight approaches, rounded as one.
/// The way arrives from `a` at `run[0]` and leaves `run.last()` for `b`; the
/// bend is replaced with one circular arc tangent to the line `a`→`run[0]`
/// and to the line `run.last()`→`b`, turning as far as the run does (more
/// than a half turn for a cloverleaf loop).
#[derive(Clone, Debug, PartialEq)]
pub struct Bend {
    pub a: Pt,
    pub run: Vec<Pt>,
    pub b: Pt,
}

/// The arcs that can replace a [`Bend`], by radius. Everything is linear in
/// the radius `r`: the first tangent point is `t1 + r * t1_r`, the centre
/// `c + r * c_r`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BendArcs {
    /// The signed angle the arc turns through (positive anticlockwise).
    pub turn: f64,
    t1: Pt,
    t1_r: Pt,
    c: Pt,
    c_r: Pt,
    /// The radii whose tangent points stay on the two approach segments
    /// (`a`→`run[0]` extended, and `run.last()`→`b` extended back), so the
    /// arc never runs past `a` or `b`.
    pub min_radius: f64,
    pub max_radius: f64,
    a: Pt,
    b: Pt,
}

/// A bend's arc for one radius.
#[derive(Clone, Debug, PartialEq)]
pub struct BendArc {
    /// From the tangent point on the `a` approach to the one on the `b`
    /// approach.
    pub arc: Vec<Pt>,
    pub radius: f64,
    /// The first (last) arc point is `a` (`b`) itself, within
    /// `REUSE_NEIGHBOUR_M`.
    pub reuses_a: bool,
    pub reuses_b: bool,
}

impl Bend {
    /// The arcs that fit this bend. `None` if it barely turns, turns back on
    /// itself by exactly a half turn (parallel approaches), or has no radius
    /// that keeps the arc between `a` and `b`.
    pub fn arcs(&self) -> Option<BendArcs> {
        let first = *self.run.first()?;
        let last = *self.run.last()?;
        let d1 = unit(sub(first, self.a))?;
        let d2 = unit(sub(self.b, last))?;
        // The run's total turning, summed segment by segment, so a loop
        // counts as the three-quarter turn it is.
        let mut path = vec![self.a];
        path.extend(&self.run);
        path.push(self.b);
        let mut turn = 0.0;
        for w in path.windows(3) {
            let (Some(u), Some(v)) = (unit(sub(w[1], w[0])), unit(sub(w[2], w[1]))) else {
                continue;
            };
            turn += cross(u, v).atan2(dot(u, v));
        }
        if turn.abs() < MIN_TURN_DEGREES.to_radians() {
            return None;
        }
        let det = -cross(d1, d2);
        if det.abs() < 1e-6 {
            return None;
        }
        let s = turn.signum();
        let left = |d: Pt| (-d.1, d.0);
        let (n1, n2) = (left(d1), left(d2));
        // T1 = a + x d1, T2 = b + y d2, and the centre is r to the turning
        // side of both: x d1 - y d2 = (b - a) + s r (n2 - n1).
        let rhs0 = sub(self.b, self.a);
        let rhs1 = (s * (n2.0 - n1.0), s * (n2.1 - n1.1));
        let neg_d2 = (-d2.0, -d2.1);
        let solve = |rhs: Pt| (cross(rhs, neg_d2) / det, cross(d1, rhs) / det);
        let (x0, y0) = solve(rhs0);
        let (x1, y1) = solve(rhs1);
        // x(r) >= 0 and y(r) <= 0, r > 0.
        let (mut lo, mut hi) = (0.0_f64, f64::INFINITY);
        let mut bound = |c0: f64, c1: f64| {
            // c0 + r c1 >= 0
            if c1.abs() < 1e-12 {
                if c0 < 0.0 {
                    lo = f64::INFINITY;
                }
            } else if c1 > 0.0 {
                lo = lo.max(-c0 / c1);
            } else {
                hi = hi.min(-c0 / c1);
            }
        };
        bound(x0, x1);
        bound(-y0, -y1);
        if !hi.is_finite() {
            // Nothing caps it: no larger than the whole bend's span.
            hi = lo + len(sub(self.b, self.a)).max(1.0) * 10.0;
        }
        let lo = lo.max(1e-3);
        if lo >= hi {
            return None;
        }
        let t1 = (self.a.0 + x0 * d1.0, self.a.1 + x0 * d1.1);
        let t1_r = (x1 * d1.0, x1 * d1.1);
        Some(BendArcs {
            turn,
            t1,
            t1_r,
            c: t1,
            c_r: (t1_r.0 + s * n1.0, t1_r.1 + s * n1.1),
            min_radius: lo,
            max_radius: hi,
            a: self.a,
            b: self.b,
        })
    }
}

impl BendArcs {
    fn centre(&self, r: f64) -> Pt {
        (self.c.0 + r * self.c_r.0, self.c.1 + r * self.c_r.1)
    }

    /// The direction from the centre to the first tangent point (the same
    /// for every radius).
    fn start_angle(&self) -> f64 {
        // t1 - c = r (t1_r - c_r); the radius cancels.
        let d = sub(self.t1_r, self.c_r);
        d.1.atan2(d.0)
    }

    /// The radius clamped to the ones this bend allows.
    pub fn clamp(&self, r: f64) -> f64 {
        r.clamp(self.min_radius, self.max_radius)
    }

    /// The arc's midpoint for radius `r`.
    pub fn apex(&self, r: f64) -> Pt {
        let c = self.centre(r);
        let phi = self.start_angle() + self.turn / 2.0;
        (c.0 + r * phi.cos(), c.1 + r * phi.sin())
    }

    /// The radius that best fits `points` (the bend's current nodes): the
    /// circle they lie closest to, in the least-squares sense.
    pub fn best_radius(&self, points: &[Pt]) -> f64 {
        let cost = |r: f64| -> f64 {
            let c = self.centre(r);
            points.iter().map(|&p| (len(sub(p, c)) - r).powi(2)).sum()
        };
        let (lo, hi) = (self.min_radius, self.max_radius);
        const SAMPLES: usize = 200;
        let step = (hi - lo) / SAMPLES as f64;
        let best = (0..=SAMPLES)
            .map(|i| lo + step * i as f64)
            .min_by(|&x, &y| cost(x).total_cmp(&cost(y)))
            .unwrap_or(lo);
        // Refine between the neighbouring samples.
        let (mut l, mut h) = ((best - step).max(lo), (best + step).min(hi));
        for _ in 0..60 {
            let m1 = l + (h - l) / 3.0;
            let m2 = h - (h - l) / 3.0;
            if cost(m1) < cost(m2) {
                h = m2;
            } else {
                l = m1;
            }
        }
        (l + h) / 2.0
    }

    /// The radius after dragging the arc's midpoint by `delta` from where it
    /// was at radius `r0`: the midpoint follows the drag's component along
    /// the line it can move on.
    pub fn radius_for_drag(&self, r0: f64, delta: Pt) -> f64 {
        let w = sub(self.apex(r0 + 1.0), self.apex(r0));
        let ww = dot(w, w);
        if ww < 1e-12 {
            return self.clamp(r0);
        }
        self.clamp(r0 + dot(delta, w) / ww)
    }

    /// The arc of radius `r` (clamped), cut into at least `min_segments`
    /// segments.
    pub fn arc(&self, r: f64, min_segments: usize) -> BendArc {
        let r = self.clamp(r);
        let c = self.centre(r);
        let start = self.start_angle();
        let n = segment_count(r, self.turn.abs()).max(min_segments);
        let arc: Vec<Pt> = (0..=n)
            .map(|i| {
                let phi = start + self.turn * (i as f64 / n as f64);
                (c.0 + r * phi.cos(), c.1 + r * phi.sin())
            })
            .collect();
        BendArc {
            reuses_a: len(sub(arc[0], self.a)) <= REUSE_NEIGHBOUR_M,
            reuses_b: len(sub(arc[n], self.b)) <= REUSE_NEIGHBOUR_M,
            arc,
            radius: r,
        }
    }
}

/// Where `count` existing nodes go among `slots` arc points: spread evenly,
/// the first and last at the ends. `count` must not exceed `slots`.
pub fn spread(count: usize, slots: usize) -> Vec<usize> {
    match count {
        0 => Vec::new(),
        1 => vec![slots / 2],
        _ => (0..count)
            .map(|i| ((i * (slots - 1)) as f64 / (count - 1) as f64).round() as usize)
            .collect(),
    }
}

/// `way` with the nodes strictly between `a` and `b` — `run`, in either
/// direction, wrapping round a closed way — replaced by `new_run` (given in
/// the `a`→`b` direction). `None` if the way has no `a`, `run`, `b` stretch.
pub fn replace_run<T: Copy + PartialEq>(
    way: &[T],
    a: T,
    run: &[T],
    b: T,
    new_run: &[T],
) -> Option<Vec<T>> {
    let closed = way.len() > 3 && way.first() == way.last();
    let body = if closed { &way[..way.len() - 1] } else { way };
    let n = body.len();
    let forward: Vec<T> = std::iter::once(a)
        .chain(run.iter().copied())
        .chain(std::iter::once(b))
        .collect();
    let m = forward.len();
    if m > n {
        return None;
    }
    let backward: Vec<T> = forward.iter().rev().copied().collect();
    let starts = if closed { n } else { n - m + 1 };
    for (seq, reversed) in [(&forward, false), (&backward, true)] {
        let Some(s) = (0..starts).find(|&s| (0..m).all(|t| body[(s + t) % n] == seq[t])) else {
            continue;
        };
        let inner = |i: usize| (i + n - s) % n;
        let mut out = Vec::with_capacity(n + new_run.len());
        for (i, &node) in body.iter().enumerate() {
            let k = inner(i);
            if (1..m - 1).contains(&k) {
                continue;
            }
            out.push(node);
            if k == 0 {
                if reversed {
                    out.extend(new_run.iter().rev());
                } else {
                    out.extend_from_slice(new_run);
                }
            }
        }
        if closed {
            out.push(out[0]);
        }
        return Some(out);
    }
    None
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

    /// Points on the circle of radius 20 about (0, 20), from `from` to `to`
    /// degrees, `n` + 1 of them, the interior ones nudged by `wobble` metres.
    fn circle_run(from: f64, to: f64, n: usize, wobble: f64) -> Vec<Pt> {
        (0..=n)
            .map(|i| {
                let phi = (from + (to - from) * i as f64 / n as f64).to_radians();
                let w = if i == 0 || i == n {
                    0.0
                } else if i % 2 == 0 {
                    wobble
                } else {
                    -wobble
                };
                let r = 20.0 + w;
                (r * phi.cos(), 20.0 + r * phi.sin())
            })
            .collect()
    }

    fn on_circle(arc: &[Pt], centre: Pt, r: f64, tol: f64) {
        for p in arc {
            assert!((dist(*p, centre) - r).abs() < tol, "{p:?} off the circle");
        }
    }

    #[test]
    fn a_wobbly_quarter_bend_fits_one_even_arc() {
        // Heading east along y = 0, a left bend of radius ~20 about (0, 20),
        // then north along x = 20.
        let bend = Bend {
            a: (-100.0, 0.0),
            run: circle_run(-90.0, 0.0, 6, 1.5),
            b: (20.0, 100.0),
        };
        let arcs = bend.arcs().unwrap();
        assert!((arcs.turn - std::f64::consts::FRAC_PI_2).abs() < 1e-9);
        let r = arcs.best_radius(&bend.run);
        assert!((r - 20.0).abs() < 1.0, "fits about 20 m: {r}");
        let arc = arcs.arc(20.0, 8);
        assert!(arc.arc.len() >= 9);
        on_circle(&arc.arc, (0.0, 20.0), 20.0, 1e-9);
        assert!(dist(arc.arc[0], (0.0, 0.0)) < 1e-9);
        assert!(dist(*arc.arc.last().unwrap(), (20.0, 20.0)) < 1e-9);
        // The biggest arc runs up to b's approach being used up... or a's.
        assert!(
            (arcs.max_radius - 100.0).abs() < 1e-9,
            "{}",
            arcs.max_radius
        );
    }

    #[test]
    fn a_cloverleaf_loop_turns_three_quarters() {
        // East along y = 0, a 270-degree left loop about (0, 20), then south
        // along x = -20, crossing under the approach.
        let bend = Bend {
            a: (-100.0, 0.0),
            run: circle_run(-90.0, 180.0, 12, 0.8),
            b: (-20.0, -100.0),
        };
        let arcs = bend.arcs().unwrap();
        assert!((arcs.turn - 1.5 * std::f64::consts::PI).abs() < 1e-9);
        let r = arcs.best_radius(&bend.run);
        assert!((r - 20.0).abs() < 1.0, "fits about 20 m: {r}");
        let arc = arcs.arc(25.0, 2);
        // A larger loop: still tangent to both approaches.
        let first = arc.arc[0];
        let last = *arc.arc.last().unwrap();
        assert!(first.1.abs() < 1e-9, "on the approach: {first:?}");
        assert!((last.0 + 20.0).abs() < 1e-9, "on the exit: {last:?}");
        on_circle(&arc.arc, (first.0, 25.0), 25.0, 1e-9);
        // The loop's middle is its north-east side; dragging it further out
        // grows the loop, dragging it in shrinks it.
        let bigger = arcs.radius_for_drag(20.0, (5.0, 5.0));
        assert!(bigger > 20.0, "{bigger}");
        let smaller = arcs.radius_for_drag(20.0, (-5.0, -5.0));
        assert!(smaller < 20.0, "{smaller}");
        let apex = arcs.apex(bigger);
        let target = (arcs.apex(20.0).0 + 5.0, arcs.apex(20.0).1 + 5.0);
        assert!(dist(apex, target) < 1e-6, "the middle follows the drag");
    }

    #[test]
    fn straight_runs_are_not_bends() {
        let bend = Bend {
            a: (0.0, 0.0),
            run: vec![(10.0, 0.0), (20.0, 0.0)],
            b: (30.0, 0.0),
        };
        assert!(bend.arcs().is_none());
    }

    #[test]
    fn spread_puts_nodes_at_both_ends_evenly() {
        assert_eq!(spread(2, 5), vec![0, 4]);
        assert_eq!(spread(3, 5), vec![0, 2, 4]);
        assert_eq!(spread(4, 4), vec![0, 1, 2, 3]);
    }

    #[test]
    fn replace_run_swaps_the_stretch_in_either_direction() {
        let way = [1, 2, 3, 4, 5];
        assert_eq!(
            replace_run(&way, 1, &[2, 3, 4], 5, &[2, 9, 3, 8, 4]),
            Some(vec![1, 2, 9, 3, 8, 4, 5])
        );
        let rev = [5, 4, 3, 2, 1];
        assert_eq!(
            replace_run(&rev, 1, &[2, 3, 4], 5, &[2, 9, 4]),
            Some(vec![5, 4, 9, 2, 1])
        );
        assert_eq!(replace_run(&way, 1, &[3], 5, &[9]), None);
    }

    #[test]
    fn replace_run_wraps_a_closed_ring() {
        // Run 5, 1, 2 between 4 and 3, across the ring's closing node.
        let ring = [1, 2, 3, 4, 5, 1];
        let out = replace_run(&ring, 4, &[5, 1, 2], 3, &[5, 9, 1, 2]).unwrap();
        assert_eq!(out.first(), out.last());
        // Cyclically 3, 4, 5, 9, 1, 2.
        let body = &out[..out.len() - 1];
        let at = body.iter().position(|&n| n == 3).unwrap();
        let cyc: Vec<i32> = (0..body.len())
            .map(|i| body[(at + i) % body.len()])
            .collect();
        assert_eq!(cyc, vec![3, 4, 5, 9, 1, 2]);
    }

    #[test]
    fn splice_leaves_ways_without_the_segments_alone() {
        // A way crossing through the corner on other segments.
        assert_eq!(splice(&[7, 3, 8], 3, 2, 4, &[10], &[12]), None);
    }
}
