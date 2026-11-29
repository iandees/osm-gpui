//! The building being modelled and its surroundings, extracted from OSM data
//! into a local metric frame (x east, y north, metres).
//!
//! A building is either a `type=building` relation (its `outline` and `part`
//! members) or a plain building outline way, whose parts are the
//! `building:part` ways that lie inside it — both forms are valid Simple 3D
//! Buildings tagging. A building with no parts is modelled as one solid: its
//! own outline.

use std::collections::HashMap;

use crate::tags::{Heights, RoofShape};

const EARTH_RADIUS_M: f64 = 6_371_008.8;

/// A (latitude, longitude) pair in degrees.
pub type LatLon = (f64, f64);

/// An equirectangular projection around a fixed origin, accurate to well
/// under a millimetre across the size of a single building. x is east and y
/// north, in metres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocalProjection {
    lat0: f64,
    lon0: f64,
    cos_lat0: f64,
}

impl LocalProjection {
    pub fn new(origin: LatLon) -> Self {
        Self {
            lat0: origin.0,
            lon0: origin.1,
            cos_lat0: origin.0.to_radians().cos(),
        }
    }

    pub fn project(&self, p: LatLon) -> Pt {
        (
            wrap_delta_lon(p.1 - self.lon0).to_radians() * self.cos_lat0 * EARTH_RADIUS_M,
            (p.0 - self.lat0).to_radians() * EARTH_RADIUS_M,
        )
    }

    pub fn unproject(&self, xy: Pt) -> LatLon {
        (
            self.lat0 + (xy.1 / EARTH_RADIUS_M).to_degrees(),
            wrap_delta_lon(self.lon0 + (xy.0 / (EARTH_RADIUS_M * self.cos_lat0)).to_degrees()),
        )
    }
}

/// Fold a longitude difference into [-180, 180].
fn wrap_delta_lon(d: f64) -> f64 {
    if (-180.0..=180.0).contains(&d) {
        d
    } else {
        d - 360.0 * (d / 360.0).round()
    }
}

pub type Pt = (f64, f64);

/// What a 3D session is centred on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BuildingRoot {
    /// A `type=building` relation.
    Relation(i64),
    /// A closed way: a building outline, or a lone `building:part`.
    Way(i64),
}

/// One extruded footprint: a building part, a part-less building outline,
/// or a neighbouring building drawn for context.
#[derive(Clone, Debug, PartialEq)]
pub struct Solid {
    pub way_id: i64,
    /// The way's node ids, closed (first == last).
    pub node_ids: Vec<i64>,
    /// Per entry of `node_ids`: the node may be moved rather than copied
    /// (no other way, relation or tag uses it). Empty for solids that are
    /// never reshaped (the neighbours).
    pub movable: Vec<bool>,
    /// Vertex positions, one per node id *without* the closing repeat, so
    /// segment `i` runs from `ring[i]` to `ring[(i + 1) % ring.len()]`.
    pub ring: Vec<Pt>,
    pub heights: Heights,
    pub roof: RoofShape,
    /// The way's tags (what an edit changes).
    pub tags: HashMap<String, String>,
    pub wall_colour: Option<[f32; 3]>,
    pub roof_colour: Option<[f32; 3]>,
    /// Whether this is a building outline standing in for a part (a building
    /// with no parts), rather than a `building:part`.
    pub is_outline: bool,
}

impl Solid {
    pub fn centroid(&self) -> Pt {
        centroid(&self.ring)
    }
}

/// The building being edited.
#[derive(Clone, Debug, PartialEq)]
pub struct Building {
    pub root: BuildingRoot,
    /// The outline way, if there is one (a relation may lack it; a lone part
    /// has none).
    pub outline: Option<Solid>,
    /// The parts drawn in 3D. When the building has no `building:part`s
    /// this is just the outline, with `is_outline` set.
    pub parts: Vec<Solid>,
}

impl Building {
    /// Whether the building has real `building:part`s (as opposed to only
    /// the outline standing in for one).
    pub fn has_parts(&self) -> bool {
        self.parts.iter().any(|p| !p.is_outline)
    }

    pub fn part_index(&self, way_id: i64) -> Option<usize> {
        self.parts.iter().position(|p| p.way_id == way_id)
    }
}

/// Everything the 3D view draws.
#[derive(Clone, Debug, PartialEq)]
pub struct Scene {
    pub frame: LocalProjection,
    pub building: Building,
    /// Neighbouring buildings / parts, drawn greyed out for reference.
    pub context: Vec<Solid>,
    /// Half-width of the square of ground around the building that is drawn
    /// (and textured with imagery), in metres.
    pub ground_radius: f64,
    /// Half the size of the building's footprint bounding box, in metres —
    /// what the camera frames initially.
    pub building_radius: f64,
    /// Every way (id and node list) that has a node in common with the
    /// building's own ways: where a cut through a shared wall must also
    /// insert its new node.
    pub touching: Vec<(i64, Vec<i64>)>,
    /// The members of the building relation, when the building is one.
    pub relation_members: Option<Vec<(crate::world::MemberKind, i64, String)>>,
}

impl Scene {
    /// Half-width of the square of ground drawn (and covered by imagery),
    /// around the frame's origin.
    pub fn ground_half(&self) -> f64 {
        self.ground_radius * 1.25
    }

    /// The ground square as (min lat, min lon, max lat, max lon).
    pub fn ground_bounds(&self) -> (f64, f64, f64, f64) {
        let h = self.ground_half();
        let (a, b) = (self.frame.unproject((-h, -h)), self.frame.unproject((h, h)));
        (a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1))
    }
}

pub fn signed_area(ring: &[Pt]) -> f64 {
    let n = ring.len();
    let mut a = 0.0;
    for i in 0..n {
        let (p, q) = (ring[i], ring[(i + 1) % n]);
        a += p.0 * q.1 - q.0 * p.1;
    }
    a / 2.0
}

/// Area centroid of a simple polygon (vertex mean for a degenerate one).
pub fn centroid(ring: &[Pt]) -> Pt {
    let n = ring.len();
    if n == 0 {
        return (0.0, 0.0);
    }
    let area = signed_area(ring);
    if area.abs() < 1e-9 {
        let s = ring
            .iter()
            .fold((0.0, 0.0), |acc, p| (acc.0 + p.0, acc.1 + p.1));
        return (s.0 / n as f64, s.1 / n as f64);
    }
    let (mut cx, mut cy) = (0.0, 0.0);
    for i in 0..n {
        let (p, q) = (ring[i], ring[(i + 1) % n]);
        let cross = p.0 * q.1 - q.0 * p.1;
        cx += (p.0 + q.0) * cross;
        cy += (p.1 + q.1) * cross;
    }
    (cx / (6.0 * area), cy / (6.0 * area))
}

pub fn bbox(pts: &[Pt]) -> (Pt, Pt) {
    let mut min = (f64::INFINITY, f64::INFINITY);
    let mut max = (f64::NEG_INFINITY, f64::NEG_INFINITY);
    for p in pts {
        min = (min.0.min(p.0), min.1.min(p.1));
        max = (max.0.max(p.0), max.1.max(p.1));
    }
    (min, max)
}

/// Even-odd point-in-polygon test.
pub fn point_in_ring(p: Pt, ring: &[Pt]) -> bool {
    let n = ring.len();
    let mut inside = false;
    let mut j = n.wrapping_sub(1);
    for i in 0..n {
        let (a, b) = (ring[i], ring[j]);
        if (a.1 > p.1) != (b.1 > p.1) && p.0 < (b.0 - a.0) * (p.1 - a.1) / (b.1 - a.1) + a.0 {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Node-id -> position lookup for the vertices of every solid in the scene,
/// used when planning edits that move shared nodes.
pub fn node_positions(scene: &Scene) -> HashMap<i64, Pt> {
    let mut out = HashMap::new();
    let b = &scene.building;
    for s in b.outline.iter().chain(b.parts.iter()) {
        for (id, p) in s.node_ids.iter().zip(s.ring.iter()) {
            out.insert(*id, *p);
        }
    }
    out
}
