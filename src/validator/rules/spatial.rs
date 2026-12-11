//! Geometry for the rule engine: the shape of an object (points, lines and
//! polygons in `(lon, lat)` degrees), the relations between two shapes used
//! by the `⧉ ∈ ⊆ ⊇ ⊈ ⊉` selector operators, and the length and area of a
//! shape in metres for `waylength()` and `areasize()`.
//!
//! Topology is done in degrees (it does not change under the small scaling
//! between degrees and metres); only lengths and areas are converted.

use crate::ids::{NodeId, WayId};
use crate::multipolygon::{self, WayMember};
use crate::osm::{OsmData, OsmRelation, OsmWay};

pub type P = (f64, f64);
pub type BBox = [f64; 4];

const EARTH_RADIUS_M: f64 = 6_371_008.8;
/// Most segment pairs one relation test looks at; past it the answer is
/// "no", so one huge pair of objects cannot stall validation.
const MAX_SEGMENT_PAIRS: usize = 4_000_000;
/// Distance (degrees) under which a point counts as lying on a segment.
const ON_EPS: f64 = 1e-11;

#[derive(Debug, Clone, Default)]
pub struct Shape {
    pub points: Vec<P>,
    pub lines: Vec<Vec<P>>,
    /// Outer ring and holes, each closed (first point repeated at the end).
    pub polys: Vec<(Vec<P>, Vec<Vec<P>>)>,
}

impl Shape {
    pub fn is_empty(&self) -> bool {
        self.points.is_empty() && self.lines.is_empty() && self.polys.is_empty()
    }

    pub fn bbox(&self) -> Option<BBox> {
        let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        let mut any = false;
        let mut add = |p: &P| {
            any = true;
            b[0] = b[0].min(p.0);
            b[1] = b[1].min(p.1);
            b[2] = b[2].max(p.0);
            b[3] = b[3].max(p.1);
        };
        self.points.iter().for_each(&mut add);
        self.lines.iter().flatten().for_each(&mut add);
        self.polys
            .iter()
            .for_each(|(o, _)| o.iter().for_each(&mut add));
        any.then_some(b)
    }
}

pub fn boxes_overlap(a: &BBox, b: &BBox) -> bool {
    a[0] <= b[2] && b[0] <= a[2] && a[1] <= b[3] && b[1] <= a[3]
}

fn way_points(w: &OsmWay, data: &OsmData) -> Option<Vec<P>> {
    w.nodes
        .iter()
        .map(|n| data.nodes.get(n).map(|n| (n.lon, n.lat)))
        .collect()
}

pub fn way_shape(w: &OsmWay, data: &OsmData) -> Option<Shape> {
    let pts = way_points(w, data)?;
    let mut s = Shape::default();
    if pts.len() >= 4 && pts.first() == pts.last() {
        s.polys.push((pts, Vec::new()));
    } else if pts.len() >= 2 {
        s.lines.push(pts);
    } else {
        return None;
    }
    Some(s)
}

/// The polygons of a multipolygon or boundary relation, if it assembles.
pub fn relation_shape(r: &OsmRelation, data: &OsmData) -> Option<Shape> {
    if !multipolygon::is_area_relation(&r.tags) {
        return None;
    }
    let members: Vec<WayMember> = r
        .members
        .iter()
        .filter(|m| m.member_type == crate::osm::MemberType::Way)
        .map(|m| WayMember {
            way_id: WayId(m.reference),
            role: m.role.as_str(),
            nodes: data
                .ways
                .get(&WayId(m.reference))
                .map(|w| w.nodes.as_slice()),
        })
        .collect();
    let coord = |n: NodeId| data.nodes.get(&n).map(|n| (n.lon, n.lat));
    let mp = multipolygon::assemble(&members, &coord).ok()?;
    let ring = |ids: &[NodeId]| -> Option<Vec<P>> { ids.iter().map(|n| coord(*n)).collect() };
    let mut s = Shape::default();
    for p in &mp.polygons {
        let outer = ring(&p.outer)?;
        let holes = p
            .inners
            .iter()
            .map(|h| ring(h))
            .collect::<Option<Vec<_>>>()?;
        s.polys.push((outer, holes));
    }
    (!s.is_empty()).then_some(s)
}

// ------------------------------------------------------------ measures

fn ring_area_m2(ring: &[P], cos_lat: f64) -> f64 {
    let k = EARTH_RADIUS_M * std::f64::consts::PI / 180.0;
    let pts: Vec<P> = ring.iter().map(|p| (p.0 * k * cos_lat, p.1 * k)).collect();
    multipolygon::ring_area(&pts[..pts.len().saturating_sub(1)])
}

/// Area in square metres: outer rings minus holes.
pub fn area_m2(s: &Shape) -> f64 {
    s.polys
        .iter()
        .map(|(o, holes)| {
            let cos = o.first().map_or(1.0, |p| p.1.to_radians().cos());
            ring_area_m2(o, cos) - holes.iter().map(|h| ring_area_m2(h, cos)).sum::<f64>()
        })
        .sum()
}

pub fn haversine(a: P, b: P) -> f64 {
    let (la, lb) = (a.1.to_radians(), b.1.to_radians());
    let dlat = lb - la;
    let dlon = (b.0 - a.0).to_radians();
    let h = (dlat / 2.0).sin().powi(2) + la.cos() * lb.cos() * (dlon / 2.0).sin().powi(2);
    2.0 * EARTH_RADIUS_M * h.sqrt().asin()
}

/// Length in metres of the lines, or the perimeter of a polygon's outer
/// ring.
pub fn length_m(s: &Shape) -> f64 {
    let path = |p: &[P]| -> f64 { p.windows(2).map(|w| haversine(w[0], w[1])).sum() };
    s.lines.iter().map(|l| path(l)).sum::<f64>() + s.polys.iter().map(|(o, _)| path(o)).sum::<f64>()
}

// ----------------------------------------------------------- relations

fn cross(o: P, a: P, b: P) -> f64 {
    (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0)
}

fn on_segment(p: P, a: P, b: P) -> bool {
    let len2 = (b.0 - a.0).powi(2) + (b.1 - a.1).powi(2);
    if len2 == 0.0 {
        return (p.0 - a.0).abs() <= ON_EPS && (p.1 - a.1).abs() <= ON_EPS;
    }
    let t = (((p.0 - a.0) * (b.0 - a.0) + (p.1 - a.1) * (b.1 - a.1)) / len2).clamp(0.0, 1.0);
    let (x, y) = (a.0 + t * (b.0 - a.0), a.1 + t * (b.1 - a.1));
    (p.0 - x).powi(2) + (p.1 - y).powi(2) <= ON_EPS * ON_EPS
}

/// The segments cross at a point interior to both.
fn proper_cross(a: P, b: P, c: P, d: P) -> bool {
    let (d1, d2) = (cross(c, d, a), cross(c, d, b));
    let (d3, d4) = (cross(a, b, c), cross(a, b, d));
    ((d1 > 0.0) != (d2 > 0.0))
        && ((d3 > 0.0) != (d4 > 0.0))
        && d1 != 0.0
        && d2 != 0.0
        && d3 != 0.0
        && d4 != 0.0
}

fn in_ring(p: P, ring: &[P]) -> bool {
    multipolygon::point_in_ring(p.0, p.1, ring, |&q| q)
}

fn on_ring_boundary(p: P, ring: &[P]) -> bool {
    ring.windows(2).any(|w| on_segment(p, w[0], w[1]))
}

/// 2 inside, 1 on the boundary, 0 outside.
fn locate(p: P, s: &Shape) -> u8 {
    let mut best = 0;
    for (outer, holes) in &s.polys {
        if on_ring_boundary(p, outer) || holes.iter().any(|h| on_ring_boundary(p, h)) {
            best = best.max(1);
        } else if in_ring(p, outer) && !holes.iter().any(|h| in_ring(p, h)) {
            return 2;
        }
    }
    for l in &s.lines {
        if on_ring_boundary(p, l) {
            best = best.max(1);
        }
    }
    if s.points.iter().any(|q| q == &p) {
        best = best.max(1);
    }
    best
}

/// Every segment of `s` (line, ring and hole), as a list of point runs.
fn runs(s: &Shape) -> Vec<&[P]> {
    let mut v: Vec<&[P]> = s.lines.iter().map(Vec::as_slice).collect();
    for (o, holes) in &s.polys {
        v.push(o);
        v.extend(holes.iter().map(Vec::as_slice));
    }
    v
}

fn any_proper_cross(a: &Shape, b: &Shape) -> bool {
    let (ra, rb) = (runs(a), runs(b));
    let pairs: usize =
        ra.iter().map(|r| r.len()).sum::<usize>() * rb.iter().map(|r| r.len()).sum::<usize>();
    if pairs > MAX_SEGMENT_PAIRS {
        return false;
    }
    ra.iter().any(|x| {
        x.windows(2).any(|s| {
            rb.iter()
                .any(|y| y.windows(2).any(|t| proper_cross(s[0], s[1], t[0], t[1])))
        })
    })
}

fn vertices(s: &Shape) -> impl Iterator<Item = P> + '_ {
    s.points
        .iter()
        .copied()
        .chain(s.lines.iter().flatten().copied())
        .chain(s.polys.iter().flat_map(|(o, _)| o.iter().copied()))
}

/// Every part of `a` lies within `b` (touching its boundary is fine).
pub fn within(a: &Shape, b: &Shape) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if b.polys.is_empty() {
        // Only a point or line can lie within a line / point set, by
        // having every vertex on it.
        return a.polys.is_empty() && vertices(a).all(|p| locate(p, b) > 0);
    }
    vertices(a).all(|p| locate(p, b) > 0) && !any_proper_cross(a, b)
}

/// The shapes overlap: some boundary crosses, or part of one is strictly
/// inside the other. Merely touching does not count.
pub fn intersects(a: &Shape, b: &Shape) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if any_proper_cross(a, b) {
        return true;
    }
    vertices(a).any(|p| locate(p, b) == 2) || vertices(b).any(|p| locate(p, a) == 2)
}
