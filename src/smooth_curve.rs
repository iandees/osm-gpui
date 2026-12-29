//! Smooth mode's geometry: a smooth curve through a sequence of anchors,
//! turned into a polyline of way nodes.
//!
//! Each anchor is either clicked, and the curve passes through it with a
//! tangent worked out from its neighbours (a Catmull-Rom style tangent, scaled
//! by the neighbouring chord lengths so uneven spacing does not overshoot), or
//! dragged, and the drag's end is the curve's outgoing control point there
//! (the incoming one is its mirror), as with a drawing program's pen tool.
//! Each pair of consecutive anchors is joined by a cubic Bézier, sampled
//! finely enough that the polyline stays within a tolerance of the curve.
//!
//! Planar maths in metres (see `geometry::LocalProjection`).

pub type Pt = (f64, f64);

/// The furthest the generated polyline may stray from the true curve, in
/// metres.
pub const TOLERANCE_M: f64 = 0.3;

/// Generated nodes are kept at least this far apart (metres); the anchors
/// themselves are always kept.
pub const MIN_SPACING_M: f64 = 1.0;

/// The most segments one span between anchors is cut into.
const MAX_SEGMENTS_PER_SPAN: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor {
    pub p: Pt,
    /// The outgoing control point a drag set, if the anchor was dragged.
    pub handle: Option<Pt>,
}

impl Anchor {
    pub fn clicked(p: Pt) -> Self {
        Anchor { p, handle: None }
    }
}

/// The polyline through the anchors.
#[derive(Clone, Debug, PartialEq)]
pub struct Curve {
    /// The curve's points. For a closed curve the start is not repeated at
    /// the end.
    pub points: Vec<Pt>,
    /// `points[anchor_index[i]]` is anchor `i`, exactly.
    pub anchor_index: Vec<usize>,
}

fn sub(a: Pt, b: Pt) -> Pt {
    (a.0 - b.0, a.1 - b.1)
}

fn add(a: Pt, b: Pt) -> Pt {
    (a.0 + b.0, a.1 + b.1)
}

fn scale(a: Pt, s: f64) -> Pt {
    (a.0 * s, a.1 * s)
}

fn len(v: Pt) -> f64 {
    v.0.hypot(v.1)
}

fn unit(v: Pt) -> Option<Pt> {
    let l = len(v);
    (l > 1e-12).then_some((v.0 / l, v.1 / l))
}

/// The (incoming, outgoing) control points of every anchor.
pub fn controls(anchors: &[Anchor], closed: bool) -> Vec<(Pt, Pt)> {
    let n = anchors.len();
    let closed = closed && n >= 3;
    let neighbour = |i: usize, step: isize| -> Option<usize> {
        let j = i as isize + step;
        if closed {
            Some(j.rem_euclid(n as isize) as usize)
        } else if (0..n as isize).contains(&j) {
            Some(j as usize)
        } else {
            None
        }
    };
    // First the anchors whose tangent does not depend on another anchor's
    // controls: dragged ones, and ones with a neighbour on each side.
    let mut out: Vec<Option<(Pt, Pt)>> = anchors
        .iter()
        .enumerate()
        .map(|(i, a)| {
            if let Some(h) = a.handle {
                return Some((sub(scale(a.p, 2.0), h), h));
            }
            let (prev, next) = (neighbour(i, -1)?, neighbour(i, 1)?);
            let (pp, np) = (anchors[prev].p, anchors[next].p);
            let dir = unit(sub(np, pp))
                .or_else(|| unit(sub(np, a.p)))
                .unwrap_or((0.0, 0.0));
            Some((
                sub(a.p, scale(dir, len(sub(a.p, pp)) / 3.0)),
                add(a.p, scale(dir, len(sub(np, a.p)) / 3.0)),
            ))
        })
        .collect();
    // Then a clicked open end, aimed at its neighbour's near control point
    // (or at the neighbour itself if that is a clicked end too), which gives
    // the end span a gentle, parabola-like shape.
    for i in [0, n.saturating_sub(1)] {
        if n < 2 || out[i].is_some() {
            continue;
        }
        let (j, toward_next) = if i == 0 { (1, true) } else { (n - 2, false) };
        let target = match out[j] {
            Some((cin, cout)) => {
                if toward_next {
                    cin
                } else {
                    cout
                }
            }
            None => anchors[j].p,
        };
        let p = anchors[i].p;
        let d = len(sub(anchors[j].p, p)) / 3.0;
        let c = add(p, scale(unit(sub(target, p)).unwrap_or((0.0, 0.0)), d));
        out[i] = Some((c, c));
    }
    out.into_iter()
        .zip(anchors)
        .map(|(c, a)| c.unwrap_or((a.p, a.p)))
        .collect()
}

/// How many uniform-parameter pieces keep a cubic within `tolerance` of its
/// polyline: the error is at most max|B''| / (8 n²), and
/// max|B''| <= 6 max(|p0 - 2c1 + c2|, |c1 - 2c2 + p3|).
fn pieces(p0: Pt, c1: Pt, c2: Pt, p3: Pt, tolerance: f64) -> usize {
    let m = len(add(sub(p0, scale(c1, 2.0)), c2)).max(len(add(sub(c1, scale(c2, 2.0)), p3)));
    let n = (0.75 * m / tolerance.max(1e-9)).sqrt().ceil();
    (n as usize).clamp(1, MAX_SEGMENTS_PER_SPAN)
}

fn bezier(p0: Pt, c1: Pt, c2: Pt, p3: Pt, t: f64) -> Pt {
    let u = 1.0 - t;
    let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
    (
        a * p0.0 + b * c1.0 + c * c2.0 + d * p3.0,
        a * p0.1 + b * c1.1 + c * c2.1 + d * p3.1,
    )
}

/// The curve through `anchors` (closed back onto the first anchor if `closed`
/// and there are at least three), within `tolerance` metres.
pub fn flatten(anchors: &[Anchor], closed: bool, tolerance: f64) -> Curve {
    let n = anchors.len();
    let Some(first) = anchors.first() else {
        return Curve {
            points: Vec::new(),
            anchor_index: Vec::new(),
        };
    };
    let closed = closed && n >= 3;
    let ctrl = controls(anchors, closed);
    let mut points = vec![first.p];
    let mut anchor_index = vec![0];
    let spans = if closed { n } else { n - 1 };
    for i in 0..spans {
        let j = (i + 1) % n;
        let (p0, p3) = (anchors[i].p, anchors[j].p);
        let (c1, c2) = (ctrl[i].1, ctrl[j].0);
        let k = pieces(p0, c1, c2, p3, tolerance);
        for s in 1..k {
            let p = bezier(p0, c1, c2, p3, s as f64 / k as f64);
            // A tight bend would otherwise bunch nodes together.
            if len(sub(p, *points.last().unwrap())) >= MIN_SPACING_M {
                points.push(p);
            }
        }
        // The anchor itself always stays; a generated point right before it
        // goes instead.
        let target = if j == 0 { first.p } else { p3 };
        let last_is_anchor = anchor_index.last() == Some(&(points.len() - 1));
        if !last_is_anchor && len(sub(target, *points.last().unwrap())) < MIN_SPACING_M {
            points.pop();
        }
        if j == 0 {
            // A closed curve comes back to its start: not repeated.
            break;
        }
        points.push(p3);
        anchor_index.push(points.len() - 1);
    }
    Curve {
        points,
        anchor_index,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dist(a: Pt, b: Pt) -> f64 {
        len(sub(a, b))
    }

    fn clicked(points: &[Pt]) -> Vec<Anchor> {
        points.iter().map(|&p| Anchor::clicked(p)).collect()
    }

    #[test]
    fn two_clicked_anchors_make_a_straight_line() {
        let c = flatten(&clicked(&[(0.0, 0.0), (100.0, 0.0)]), false, TOLERANCE_M);
        assert_eq!(c.points, vec![(0.0, 0.0), (100.0, 0.0)]);
        assert_eq!(c.anchor_index, vec![0, 1]);
    }

    #[test]
    fn the_curve_passes_exactly_through_every_anchor() {
        let pts = [(0.0, 0.0), (50.0, 40.0), (120.0, -10.0), (200.0, 30.0)];
        let c = flatten(&clicked(&pts), false, TOLERANCE_M);
        assert_eq!(c.anchor_index.len(), pts.len());
        for (i, p) in pts.iter().enumerate() {
            assert_eq!(c.points[c.anchor_index[i]], *p);
        }
        assert!(c.points.len() > pts.len(), "the bends get extra nodes");
    }

    #[test]
    fn a_clicked_interior_anchor_is_smooth() {
        let pts = [(0.0, 0.0), (50.0, 40.0), (100.0, 0.0)];
        let c = flatten(&clicked(&pts), false, 0.01);
        let i = c.anchor_index[1];
        let before = unit(sub(c.points[i], c.points[i - 1])).unwrap();
        let after = unit(sub(c.points[i + 1], c.points[i])).unwrap();
        // Symmetric hump: the tangent at the top is horizontal.
        assert!(before.1 > 0.0 && after.1 < 0.0);
        assert!((before.1 + after.1).abs() < 1e-6);
        assert!(before.0 * after.0 + before.1 * after.1 > 0.99);
    }

    #[test]
    fn a_dragged_anchor_leaves_along_its_handle() {
        let anchors = [
            Anchor {
                p: (0.0, 0.0),
                handle: Some((0.0, 50.0)),
            },
            Anchor::clicked((100.0, 0.0)),
        ];
        let c = flatten(&anchors, false, 0.01);
        let d = unit(sub(c.points[1], c.points[0])).unwrap();
        assert!(d.1 > 0.9, "leaves heading up the handle, got {d:?}");
        let ctrl = controls(&anchors, false);
        assert_eq!(ctrl[0], ((0.0, -50.0), (0.0, 50.0)), "mirrored in-handle");
    }

    #[test]
    fn the_polyline_stays_within_tolerance() {
        let pts = [(0.0, 0.0), (30.0, 80.0), (90.0, -60.0), (160.0, 20.0)];
        let anchors = clicked(&pts);
        let tol = 0.3;
        let c = flatten(&anchors, false, tol);
        let ctrl = controls(&anchors, false);
        // Sample each span densely; every sample is near the polyline.
        let seg_dist = |p: Pt, a: Pt, b: Pt| {
            let ab = sub(b, a);
            let l2 = ab.0 * ab.0 + ab.1 * ab.1;
            let t = if l2 == 0.0 {
                0.0
            } else {
                (((p.0 - a.0) * ab.0 + (p.1 - a.1) * ab.1) / l2).clamp(0.0, 1.0)
            };
            dist(p, add(a, scale(ab, t)))
        };
        for i in 0..pts.len() - 1 {
            let (lo, hi) = (c.anchor_index[i], c.anchor_index[i + 1]);
            for s in 0..=200 {
                let p = bezier(
                    pts[i],
                    ctrl[i].1,
                    ctrl[i + 1].0,
                    pts[i + 1],
                    s as f64 / 200.0,
                );
                let d = c.points[lo..=hi]
                    .windows(2)
                    .map(|w| seg_dist(p, w[0], w[1]))
                    .fold(f64::INFINITY, f64::min);
                assert!(d <= tol + 1e-9, "span {i} sample {s}: {d}");
            }
        }
    }

    #[test]
    fn a_closed_curve_does_not_repeat_its_start() {
        let pts = [(0.0, 0.0), (100.0, 0.0), (100.0, 100.0), (0.0, 100.0)];
        let c = flatten(&clicked(&pts), true, TOLERANCE_M);
        assert_ne!(c.points.last(), c.points.first());
        assert_eq!(c.anchor_index, {
            let mut v = c.anchor_index.clone();
            v.dedup();
            v
        });
        assert_eq!(c.anchor_index.len(), 4);
        // Smooth at the start too: the closing span arrives along the same
        // tangent the first span leaves on.
        let n = c.points.len();
        let arrive = unit(sub(c.points[0], c.points[n - 1])).unwrap();
        let leave = unit(sub(c.points[1], c.points[0])).unwrap();
        assert!(arrive.0 * leave.0 + arrive.1 * leave.1 > 0.95);
    }

    #[test]
    fn too_few_anchors_to_close_stay_open() {
        let c = flatten(&clicked(&[(0.0, 0.0), (10.0, 0.0)]), true, TOLERANCE_M);
        assert_eq!(c.points.len(), 2);
    }

    #[test]
    fn empty_and_single_anchor_curves() {
        assert!(flatten(&[], false, TOLERANCE_M).points.is_empty());
        let one = flatten(&clicked(&[(5.0, 5.0)]), false, TOLERANCE_M);
        assert_eq!(one.points, vec![(5.0, 5.0)]);
        assert_eq!(one.anchor_index, vec![0]);
    }

    #[test]
    fn a_tight_hook_does_not_bunch_nodes() {
        // Arrive from below, leave along a handle pointing back the other
        // way: a near-cusp at the middle anchor.
        let anchors = [
            Anchor::clicked((0.0, -60.0)),
            Anchor {
                p: (0.0, 0.0),
                handle: Some((40.0, -20.0)),
            },
            Anchor::clicked((80.0, 40.0)),
        ];
        let c = flatten(&anchors, false, TOLERANCE_M);
        for w in c.points.windows(2) {
            assert!(dist(w[0], w[1]) >= MIN_SPACING_M - 1e-9, "{w:?}");
        }
        for (i, a) in anchors.iter().enumerate() {
            assert_eq!(c.points[c.anchor_index[i]], a.p);
        }
    }

    #[test]
    fn uneven_spacing_does_not_overshoot() {
        // A long span then a short one, in a straight-ish line: the curve must
        // not loop back past the short span's end.
        let pts = [(0.0, 0.0), (100.0, 1.0), (102.0, 0.0)];
        let c = flatten(&clicked(&pts), false, 0.01);
        assert!(c.points.iter().all(|p| p.0 <= 102.0 + 1e-6));
    }
}
