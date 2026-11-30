//! Create Junction's geometry: where two ways cross without sharing a node.
//!
//! Pure functions over planar `(lon, lat)` points. Two segments cross when
//! they intersect strictly inside both (an end touching the other's middle is
//! not a crossing) and have no node in common.

use crate::coordinates::LatLon;

/// One place two ways cross.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Crossing {
    /// Index of the segment in the first way (its first node's index).
    pub seg_a: usize,
    /// How far along that segment the crossing is, strictly between 0 and 1.
    pub t_a: f64,
    /// The same for the second way.
    pub seg_b: usize,
    pub t_b: f64,
    pub at: LatLon,
}

fn cross(o: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0)
}

/// The crossing of segment `p1..p2` with `q1..q2`, as how far along each it
/// is, if they cross strictly inside both.
fn segment_crossing(
    p1: (f64, f64),
    p2: (f64, f64),
    q1: (f64, f64),
    q2: (f64, f64),
) -> Option<(f64, f64)> {
    let (o1, o2) = (cross(p1, p2, q1), cross(p1, p2, q2));
    let (o3, o4) = (cross(q1, q2, p1), cross(q1, q2, p2));
    if o1 * o2 >= 0.0 || o3 * o4 >= 0.0 {
        return None;
    }
    // `o1 / (o1 - o2)` is the fraction along q at which it meets the line
    // through p, and `o3 / (o3 - o4)` the fraction along p.
    Some((o3 / (o3 - o4), o1 / (o1 - o2)))
}

/// Every crossing of way A (nodes `nodes_a` at `pts_a`) with way B, in order
/// along A. Segments that share a node id never count, so ways that are
/// already joined where they meet are left alone.
pub fn find_crossings(
    nodes_a: &[i64],
    pts_a: &[LatLon],
    nodes_b: &[i64],
    pts_b: &[LatLon],
) -> Vec<Crossing> {
    let xy = |p: &LatLon| (p.lon, p.lat);
    let mut out = Vec::new();
    for i in 0..pts_a.len().saturating_sub(1) {
        let (p1, p2) = (xy(&pts_a[i]), xy(&pts_a[i + 1]));
        for j in 0..pts_b.len().saturating_sub(1) {
            let shared = [nodes_a[i], nodes_a[i + 1]]
                .iter()
                .any(|n| *n == nodes_b[j] || *n == nodes_b[j + 1]);
            if shared {
                continue;
            }
            let (q1, q2) = (xy(&pts_b[j]), xy(&pts_b[j + 1]));
            if let Some((t_a, t_b)) = segment_crossing(p1, p2, q1, q2) {
                out.push(Crossing {
                    seg_a: i,
                    t_a,
                    seg_b: j,
                    t_b,
                    at: LatLon::new(
                        pts_a[i].lat + (pts_a[i + 1].lat - pts_a[i].lat) * t_a,
                        pts_a[i].lon + (pts_a[i + 1].lon - pts_a[i].lon) * t_a,
                    ),
                });
            }
        }
    }
    out
}

/// `nodes` with each `(segment, t, id)` inserted into its segment, in order
/// along it.
pub fn insert_along(nodes: &[i64], mut inserts: Vec<(usize, f64, i64)>) -> Vec<i64> {
    inserts.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let mut out = Vec::with_capacity(nodes.len() + inserts.len());
    let mut next = inserts.into_iter().peekable();
    for (i, &node) in nodes.iter().enumerate() {
        out.push(node);
        while let Some((_, _, id)) = next.next_if(|(seg, _, _)| *seg == i) {
            out.push(id);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pts(v: &[(f64, f64)]) -> Vec<LatLon> {
        v.iter().map(|&(lon, lat)| LatLon::new(lat, lon)).collect()
    }

    #[test]
    fn an_x_crossing_is_found_where_the_lines_meet() {
        let a = pts(&[(0.0, 0.0), (2.0, 2.0)]);
        let b = pts(&[(0.0, 2.0), (2.0, 0.0)]);
        let found = find_crossings(&[1, 2], &a, &[3, 4], &b);
        let [c] = found.as_slice() else {
            panic!("one crossing, got {found:?}");
        };
        assert!((c.at.lat - 1.0).abs() < 1e-12 && (c.at.lon - 1.0).abs() < 1e-12);
        assert!((c.t_a - 0.5).abs() < 1e-12 && (c.t_b - 0.5).abs() < 1e-12);
    }

    #[test]
    fn ways_that_do_not_meet_or_only_touch_have_no_crossing() {
        let a = pts(&[(0.0, 0.0), (2.0, 0.0)]);
        let apart = pts(&[(0.0, 1.0), (2.0, 1.0)]);
        assert!(find_crossings(&[1, 2], &a, &[3, 4], &apart).is_empty());
        // B ends on A's middle: a T, not a crossing.
        let t = pts(&[(1.0, 1.0), (1.0, 0.0)]);
        assert!(find_crossings(&[1, 2], &a, &[3, 4], &t).is_empty());
    }

    #[test]
    fn segments_sharing_a_node_never_cross() {
        let a = pts(&[(0.0, 0.0), (2.0, 2.0)]);
        let b = pts(&[(0.0, 2.0), (2.0, 0.0)]);
        assert!(find_crossings(&[1, 2], &a, &[2, 4], &b).is_empty());
    }

    #[test]
    fn several_crossings_come_back_in_order_along_the_first_way() {
        // A zig-zag A crossed twice by a horizontal B.
        let a = pts(&[(0.0, 0.0), (1.0, 2.0), (2.0, 0.0), (3.0, 2.0)]);
        let b = pts(&[(0.0, 1.0), (3.0, 1.0)]);
        let found = find_crossings(&[1, 2, 3, 4], &a, &[5, 6], &b);
        assert_eq!(found.len(), 3);
        assert!(found.windows(2).all(|w| w[0].seg_a <= w[1].seg_a));
    }

    #[test]
    fn insert_along_orders_by_segment_then_distance() {
        let out = insert_along(&[1, 2, 3], vec![(1, 0.8, 30), (0, 0.5, 10), (1, 0.2, 20)]);
        assert_eq!(out, vec![1, 10, 2, 20, 30, 3]);
    }
}
