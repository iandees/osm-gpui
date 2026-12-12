//! Extruded buildings for the tilted map: which ways are drawn as solids
//! (a building outline, or its `building:part`s when it has any), how tall
//! they are from their tags, and their meshes, grouped into chunks so the
//! view culls and drops detail chunk by chunk.

use std::collections::HashMap;

use rstar::{RTree, AABB};

use crate::coordinates::{Camera, MercatorProjector};
use crate::map3d::gpu::MeshVertex;
use crate::tags::Tags;
use crate::tiles::TileCoord;

/// Metres per storey, for heights given in levels.
const LEVEL_M: f64 = 3.0;
/// Zoom of the tile grid buildings are chunked on.
const CHUNK_ZOOM: u32 = 16;
/// Below this effective zoom a chunk's buildings are too small to draw.
pub const MIN_BUILDING_ZOOM: f64 = 14.5;

/// A solid to draw: a ring on the ground (Mercator meters, open) raised
/// from `min_m` to `top_m` real meters.
#[derive(Debug, Clone, PartialEq)]
pub struct Solid {
    /// The OSM id it is drawn for: a way, or a multipolygon relation when
    /// `relation`.
    pub way: i64,
    pub relation: bool,
    /// The outer ring, open (no repeated closing point).
    pub ring: Vec<[f64; 2]>,
    /// Courtyards: inner rings, open, of a multipolygon building.
    pub holes: Vec<Vec<[f64; 2]>>,
    pub min_m: f64,
    pub top_m: f64,
    pub wall: [f32; 4],
    pub roof: [f32; 4],
}

/// Which feature a solid is drawn for: a way, or a multipolygon relation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SolidId {
    pub id: i64,
    pub relation: bool,
}

impl SolidId {
    pub fn way(id: i64) -> Self {
        Self {
            id,
            relation: false,
        }
    }
}

impl Solid {
    pub fn id(&self) -> SolidId {
        SolidId {
            id: self.way,
            relation: self.relation,
        }
    }
}

/// One way the layer knows: its id, tags and ring (Mercator meters, as the
/// way lists its nodes; closed ways repeat the first point).
pub struct WayInput<'a> {
    pub id: i64,
    pub tags: &'a Tags,
    pub ring: Vec<[f64; 2]>,
}

/// An outer ring and its holes (Mercator meters, open).
pub type Polygon = (Vec<[f64; 2]>, Vec<Vec<[f64; 2]>>);

/// One multipolygon relation the layer assembled: its id, tags and
/// polygons, each an outer ring and its holes (Mercator meters, open).
pub struct RelationInput<'a> {
    pub id: i64,
    pub tags: &'a Tags,
    pub polygons: Vec<Polygon>,
}

fn tag<'a>(tags: &'a Tags, key: &str) -> Option<&'a str> {
    tags.get(key)
}

fn is_building(tags: &Tags) -> bool {
    tag(tags, "building").is_some_and(|v| v != "no")
}

fn is_part(tags: &Tags) -> bool {
    tag(tags, "building:part").is_some_and(|v| v != "no")
}

/// A length tag in metres: "12", "12 m", "12.5m" or feet as "40'" / "40 ft".
fn length_m(v: &str) -> Option<f64> {
    let v = v.trim();
    let (num, factor) = if let Some(n) = v.strip_suffix('\'') {
        (n, 0.3048)
    } else if let Some(n) = v.strip_suffix("ft") {
        (n, 0.3048)
    } else if let Some(n) = v.strip_suffix('m') {
        (n, 1.0)
    } else {
        (v, 1.0)
    };
    num.trim()
        .replace(',', ".")
        .parse::<f64>()
        .ok()
        .filter(|h| h.is_finite() && *h >= 0.0)
        .map(|h| h * factor)
}

fn number(tags: &Tags, key: &str) -> Option<f64> {
    tag(tags, key).and_then(length_m)
}

/// Bottom and top of a building or part, in metres, from `height`,
/// `min_height`, `building:levels`, `roof:levels` and `building:min_level`,
/// with a default by building type when nothing says.
pub fn heights(tags: &Tags) -> (f64, f64) {
    let levels = number(tags, "building:levels");
    let roof_levels = number(tags, "roof:levels").unwrap_or(0.0);
    let kind = tag(tags, "building")
        .or_else(|| tag(tags, "building:part"))
        .unwrap_or("yes");
    let default_levels = match kind {
        "garage" | "garages" | "shed" | "carport" | "hut" | "cabin" | "kiosk" | "toilets"
        | "service" | "roof" => 1.0,
        "house" | "detached" | "semidetached_house" | "terrace" | "bungalow" | "residential" => 2.0,
        _ => 3.0,
    };
    let top = number(tags, "height")
        .or_else(|| levels.map(|l| (l + roof_levels) * LEVEL_M))
        .unwrap_or((default_levels + roof_levels) * LEVEL_M)
        .max(1.0);
    let min = number(tags, "min_height")
        .or_else(|| number(tags, "building:min_level").map(|l| l * LEVEL_M))
        .unwrap_or(if kind == "roof" { top - 1.0 } else { 0.0 })
        .clamp(0.0, top - 0.5);
    (min, top)
}

/// `building:colour` / `roof:colour`: `#rgb`, `#rrggbb` or a few names.
pub fn colour(v: &str) -> Option<[f32; 4]> {
    let v = v.trim().to_ascii_lowercase();
    let rgb =
        |r: u8, g: u8, b: u8| Some([r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0]);
    if let Some(hex) = v.strip_prefix('#') {
        let p = |s: &str| u8::from_str_radix(s, 16).ok();
        return match hex.len() {
            6 => rgb(p(&hex[0..2])?, p(&hex[2..4])?, p(&hex[4..6])?),
            3 => {
                let d = |i: usize| p(&hex[i..i + 1]).map(|x| x * 17);
                rgb(d(0)?, d(1)?, d(2)?)
            }
            _ => None,
        };
    }
    match v.as_str() {
        "white" => rgb(245, 245, 240),
        "black" => rgb(50, 50, 50),
        "grey" | "gray" => rgb(150, 150, 150),
        "silver" => rgb(192, 192, 192),
        "red" => rgb(180, 70, 60),
        "brown" => rgb(130, 90, 60),
        "beige" => rgb(225, 210, 180),
        "yellow" => rgb(230, 210, 120),
        "orange" => rgb(220, 140, 70),
        "green" => rgb(110, 150, 100),
        "blue" => rgb(90, 120, 170),
        "tan" => rgb(210, 180, 140),
        _ => None,
    }
}

const DEFAULT_WALL: [f32; 4] = [0.87, 0.85, 0.81, 1.0];
const DEFAULT_ROOF: [f32; 4] = [0.74, 0.72, 0.70, 1.0];

fn signed_area(ring: &[[f64; 2]]) -> f64 {
    let n = ring.len();
    (0..n)
        .map(|i| {
            let (a, b) = (ring[i], ring[(i + 1) % n]);
            a[0] * b[1] - b[0] * a[1]
        })
        .sum::<f64>()
        * 0.5
}

fn point_in_ring(p: [f64; 2], ring: &[[f64; 2]]) -> bool {
    let mut inside = false;
    let n = ring.len();
    let mut j = n - 1;
    for i in 0..n {
        let (a, b) = (ring[i], ring[j]);
        if (a[1] > p[1]) != (b[1] > p[1])
            && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0]
        {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// A point inside the open `ring`, even when its centroid is not (an L or
/// U shape): the centre of its largest triangle.
fn inner_point(ring: &[[f64; 2]]) -> [f64; 2] {
    let n = ring.len() as f64;
    let centroid = [
        ring.iter().map(|p| p[0]).sum::<f64>() / n,
        ring.iter().map(|p| p[1]).sum::<f64>() / n,
    ];
    let flat: Vec<f64> = ring.iter().flat_map(|p| [p[0], p[1]]).collect();
    let Ok(tris) = earcutr::earcut(&flat, &[], 2) else {
        return centroid;
    };
    tris.chunks(3)
        .map(|t| [ring[t[0]], ring[t[1]], ring[t[2]]])
        .max_by(|a, b| tri_area(a).total_cmp(&tri_area(b)))
        .map_or(centroid, |[a, b, c]| {
            [(a[0] + b[0] + c[0]) / 3.0, (a[1] + b[1] + c[1]) / 3.0]
        })
}

fn tri_area([a, b, c]: &[[f64; 2]; 3]) -> f64 {
    ((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])).abs()
}

/// An open ring (no repeated closing point) of at least three points, or
/// `None` for a way that is not a closed area.
fn open_ring(ring: &[[f64; 2]]) -> Option<Vec<[f64; 2]>> {
    if ring.len() < 4 || ring.first() != ring.last() {
        return None;
    }
    let open = ring[..ring.len() - 1].to_vec();
    (signed_area(&open).abs() > 1e-3).then_some(open)
}

/// The solids among `ways`: every closed `building:part`, and every closed
/// building outline with no part inside it (an outline with parts is
/// modelled by its parts, as Simple 3D Buildings says).
pub fn solids(ways: &[WayInput]) -> Vec<Solid> {
    solids_with(ways, &[])
}

/// A building or part to draw, whichever kind of feature it comes from:
/// one solid per polygon (outer ring with its holes).
struct Source<'a> {
    id: i64,
    relation: bool,
    tags: &'a Tags,
    polygons: Vec<Polygon>,
}

/// `solids`, with multipolygon relations too: a relation tagged
/// `building:part` is a part, and one tagged `building` an outline, with
/// its inner rings as courtyards.
pub fn solids_with(ways: &[WayInput], relations: &[RelationInput]) -> Vec<Solid> {
    let mut sources: Vec<Source> = Vec::new();
    for w in ways {
        if let Some(ring) = open_ring(&w.ring) {
            sources.push(Source {
                id: w.id,
                relation: false,
                tags: w.tags,
                polygons: vec![(ring, Vec::new())],
            });
        }
    }
    for r in relations {
        let polygons: Vec<_> = r
            .polygons
            .iter()
            .filter(|(outer, _)| outer.len() >= 3 && signed_area(outer).abs() > 1e-3)
            .map(|(outer, holes)| {
                let holes = holes
                    .iter()
                    .filter(|h| h.len() >= 3 && signed_area(h).abs() > 1e-3)
                    .cloned()
                    .collect();
                (outer.clone(), holes)
            })
            .collect();
        if !polygons.is_empty() {
            sources.push(Source {
                id: r.id,
                relation: true,
                tags: r.tags,
                polygons,
            });
        }
    }
    let make = |s: &Source, ring: &[[f64; 2]], holes: &[Vec<[f64; 2]>]| {
        let (min_m, top_m) = heights(s.tags);
        let wall = tag(s.tags, "building:colour")
            .and_then(colour)
            .unwrap_or(DEFAULT_WALL);
        let roof = tag(s.tags, "roof:colour")
            .and_then(colour)
            .unwrap_or(DEFAULT_ROOF);
        Solid {
            way: s.id,
            relation: s.relation,
            ring: ring.to_vec(),
            holes: holes.to_vec(),
            min_m,
            top_m,
            wall,
            roof,
        }
    };
    let mut out = Vec::new();
    let mut centroids: Vec<[f64; 2]> = Vec::new();
    for s in sources.iter().filter(|s| is_part(s.tags)) {
        for (ring, holes) in &s.polygons {
            centroids.push(inner_point(ring));
            out.push(make(s, ring, holes));
        }
    }
    let parts = RTree::bulk_load(centroids);
    for s in sources
        .iter()
        .filter(|s| is_building(s.tags) && !is_part(s.tags))
    {
        let has_parts = s.polygons.iter().any(|(ring, _)| {
            let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
            for p in ring {
                lo = [lo[0].min(p[0]), lo[1].min(p[1])];
                hi = [hi[0].max(p[0]), hi[1].max(p[1])];
            }
            parts
                .locate_in_envelope(AABB::from_corners(lo, hi))
                .any(|c| point_in_ring(*c, ring))
        });
        if !has_parts {
            for (ring, holes) in &s.polygons {
                out.push(make(s, ring, holes));
            }
        }
    }
    out
}

/// One chunk's mesh: vertices relative to the scene origin, and its extent.
pub struct Chunk {
    pub tile: TileCoord,
    /// Ground box (Mercator) and the tallest top (metres).
    pub min: [f64; 2],
    pub max: [f64; 2],
    pub top_m: f64,
    pub vertices: Vec<MeshVertex>,
    pub indices: Vec<u32>,
    pub solids: usize,
}

/// The chunk (z16 tile) solid `s` is meshed into: the tile of its first
/// point.
pub fn chunk_tile(s: &Solid) -> TileCoord {
    let n = 2f64.powi(CHUNK_ZOOM as i32);
    let half = crate::coordinates::MERCATOR_HALF_WORLD_M;
    let p = s.ring[0];
    let x = ((p[0] + half) / (2.0 * half) * n)
        .floor()
        .clamp(0.0, n - 1.0) as u32;
    let y = ((half - p[1]) / (2.0 * half) * n)
        .floor()
        .clamp(0.0, n - 1.0) as u32;
    TileCoord::new(x, y, CHUNK_ZOOM)
}

/// Mesh `solids` into chunks of the z16 tile grid, positions relative to
/// `origin` (Mercator), heights scaled to Mercator meters by `merc_per_m`.
pub fn mesh_chunks(solids: &[Solid], origin: [f64; 2], merc_per_m: f64) -> Vec<Chunk> {
    let mut chunks: HashMap<TileCoord, Chunk> = HashMap::new();
    for s in solids {
        let tile = chunk_tile(s);
        let chunk = chunks.entry(tile).or_insert_with(|| Chunk {
            tile,
            min: [f64::MAX; 2],
            max: [f64::MIN; 2],
            top_m: 0.0,
            vertices: Vec::new(),
            indices: Vec::new(),
            solids: 0,
        });
        for p in &s.ring {
            chunk.min = [chunk.min[0].min(p[0]), chunk.min[1].min(p[1])];
            chunk.max = [chunk.max[0].max(p[0]), chunk.max[1].max(p[1])];
        }
        chunk.top_m = chunk.top_m.max(s.top_m);
        chunk.solids += 1;
        push_solid(chunk, s, origin, merc_per_m);
    }
    chunks.into_values().collect()
}

fn push_solid(chunk: &mut Chunk, s: &Solid, origin: [f64; 2], merc_per_m: f64) {
    let (z0, z1) = ((s.min_m * merc_per_m) as f32, (s.top_m * merc_per_m) as f32);
    let local = |p: [f64; 2]| [(p[0] - origin[0]) as f32, (p[1] - origin[1]) as f32];
    // Walls around the outer ring and around each courtyard (shading uses
    // the normal's absolute direction, so a hole's winding does not
    // matter, and nothing is culled).
    for ring in std::iter::once(&s.ring).chain(&s.holes) {
        let n = ring.len();
        for i in 0..n {
            let (a, b) = (local(ring[i]), local(ring[(i + 1) % n]));
            let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
            let len = (dx * dx + dy * dy).sqrt();
            if len <= 0.0 {
                continue;
            }
            let normal = [dy / len, -dx / len, 0.0];
            let base = chunk.vertices.len() as u32;
            for (p, z) in [(a, z0), (b, z0), (b, z1), (a, z1)] {
                chunk.vertices.push(MeshVertex {
                    pos: [p[0], p[1], z],
                    normal,
                    color: s.wall,
                });
            }
            chunk
                .indices
                .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }
    // The roof: the outer ring less its courtyards.
    let all: Vec<[f64; 2]> = s
        .ring
        .iter()
        .chain(s.holes.iter().flatten())
        .copied()
        .collect();
    let mut hole_starts = Vec::with_capacity(s.holes.len());
    let mut at = s.ring.len();
    for h in &s.holes {
        hole_starts.push(at);
        at += h.len();
    }
    let flat: Vec<f64> = all.iter().flat_map(|p| [p[0], p[1]]).collect();
    if let Ok(tris) = earcutr::earcut(&flat, &hole_starts, 2) {
        let base = chunk.vertices.len() as u32;
        for p in &all {
            let q = local(*p);
            chunk.vertices.push(MeshVertex {
                pos: [q[0], q[1], z1],
                normal: [0.0, 0.0, 1.0],
                color: s.roof,
            });
        }
        chunk
            .indices
            .extend(tris.into_iter().map(|i| base + i as u32));
    }
}

/// Whether a chunk is drawn in this view: some part of its box (ground to
/// its tallest top) is on screen, and it is near enough that its buildings
/// are not specks. `zoom` is the view's zoom at the centre.
pub fn chunk_visible(
    chunk: &Chunk,
    proj: &MercatorProjector,
    camera: &Camera,
    zoom: f64,
    merc_per_m: f64,
    size: (f64, f64),
) -> bool {
    let (cx, cy) = proj.center();
    let (ppm, _) = proj.pixels_per_meter();
    let corners = [
        [chunk.min[0], chunk.min[1]],
        [chunk.max[0], chunk.min[1]],
        [chunk.max[0], chunk.max[1]],
        [chunk.min[0], chunk.max[1]],
    ];
    let top = chunk.top_m * merc_per_m;
    let pts: Vec<(f64, f64)> = corners
        .iter()
        .flat_map(|c| [0.0, top].map(|z| proj.to_screen_3d(c[0], c[1], z)))
        .map(|(x, y)| (f64::from(x), f64::from(y)))
        .collect();
    let (w, h) = size;
    if pts.iter().all(|p| p.0 < 0.0)
        || pts.iter().all(|p| p.0 > w)
        || pts.iter().all(|p| p.1 < 0.0)
        || pts.iter().all(|p| p.1 > h)
    {
        return false;
    }
    let nearest = corners
        .iter()
        .map(|c| camera.project((c[0] - cx) * ppm, (c[1] - cy) * ppm, 0.0).2)
        .fold(f64::INFINITY, f64::min);
    let effective = zoom + (camera.d / nearest.max(camera.d * 0.02)).log2();
    effective >= MIN_BUILDING_ZOOM
}

/// One building prism, for occlusion: footprint (Mercator, closed) and
/// height range in Mercator meters.
struct Prism {
    way: i64,
    relation: bool,
    /// The chunk it is meshed in (see `chunk_tile`).
    tile: TileCoord,
    /// Closed rings: the outer one, then each courtyard.
    rings: Vec<Vec<[f64; 2]>>,
    min_z: f64,
    top_z: f64,
}

impl Prism {
    /// Whether the ground point `p` is under its roof (even-odd over all
    /// rings, so a courtyard is outside).
    fn holds(&self, p: [f64; 2]) -> bool {
        self.rings.iter().filter(|r| inside(r, p)).count() % 2 == 1
    }

    /// Its walls, numbered along the outer ring first, then each hole.
    fn walls(&self) -> impl Iterator<Item = ([f64; 2], [f64; 2])> + '_ {
        self.rings
            .iter()
            .flat_map(|r| r.windows(2).map(|w| (w[0], w[1])))
    }
}

/// `ring` (open or closed) as a closed ring.
fn closed(ring: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let mut r = ring.to_vec();
    if r.first() != r.last() {
        r.extend(r.first().copied());
    }
    r
}

/// Which face of a building a pick ray hit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Face {
    Roof,
    /// The underside of a part raised off the ground.
    Bottom,
    /// The wall along ring edge `i` (from point `i` to `i + 1`).
    Wall(usize),
}

/// What a ray from the eye hits first among the buildings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pick {
    /// The way drawn as the solid hit (a part, or an outline without
    /// parts), or the multipolygon relation when `relation`.
    pub way: i64,
    pub relation: bool,
    pub face: Face,
    /// The point hit: Mercator x, y and height in Mercator meters.
    pub at: [f64; 3],
    /// Distance along the ray (in units of its direction).
    pub t: f64,
}

impl Pick {
    pub fn id(&self) -> SolidId {
        SolidId {
            id: self.way,
            relation: self.relation,
        }
    }
}

type PrismEntry = rstar::primitives::GeomWithData<rstar::primitives::Rectangle<[f64; 2]>, u32>;

/// The buildings as solid prisms, to tell whether one stands between a
/// point on the ground and the eye: what hides markers behind buildings.
#[derive(Default)]
pub struct Occluders {
    prisms: Vec<Prism>,
    tree: RTree<PrismEntry>,
    tallest_z: f64,
}

impl Occluders {
    /// From `solids`, heights scaled to Mercator meters by `merc_per_m`.
    pub fn new(solids: &[Solid], merc_per_m: f64) -> Self {
        let mut prisms = Vec::with_capacity(solids.len());
        let mut entries = Vec::with_capacity(solids.len());
        let mut tallest_z: f64 = 0.0;
        for s in solids {
            // Solids' rings are open (see `open_ring`); the prism's are
            // closed, so every wall is a window of two points.
            let ring = closed(&s.ring);
            if ring.len() < 4 {
                continue;
            }
            let rings: Vec<Vec<[f64; 2]>> = std::iter::once(ring)
                .chain(s.holes.iter().map(|h| closed(h)).filter(|h| h.len() >= 4))
                .collect();
            let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
            for p in &s.ring {
                lo = [lo[0].min(p[0]), lo[1].min(p[1])];
                hi = [hi[0].max(p[0]), hi[1].max(p[1])];
            }
            let top_z = s.top_m * merc_per_m;
            tallest_z = tallest_z.max(top_z);
            entries.push(PrismEntry::new(
                rstar::primitives::Rectangle::from_corners(lo, hi),
                prisms.len() as u32,
            ));
            prisms.push(Prism {
                way: s.way,
                relation: s.relation,
                tile: chunk_tile(s),
                rings,
                min_z: s.min_m * merc_per_m,
                top_z,
            });
        }
        Self {
            prisms,
            tree: RTree::bulk_load(entries),
            tallest_z,
        }
    }

    /// The first building face the ray `origin + t·dir` (t > 0; Mercator
    /// x, y, height) hits before it reaches the ground.
    pub fn pick(&self, origin: [f64; 3], dir: [f64; 3]) -> Option<Pick> {
        self.pick_in(origin, dir, |_| true)
    }

    /// `pick`, among the buildings of the chunks `drawn` accepts (the ones
    /// on screen: a building too far away to be drawn is not hit).
    pub fn pick_in(
        &self,
        origin: [f64; 3],
        dir: [f64; 3],
        drawn: impl Fn(TileCoord) -> bool,
    ) -> Option<Pick> {
        if self.prisms.is_empty() || dir[2] >= 0.0 {
            return None;
        }
        // Only the stretch of ray below the tallest roof can hit anything:
        // from where it drops to that height to where it meets the ground.
        let t_at = |z: f64| (z - origin[2]) / dir[2];
        let t0 = t_at(self.tallest_z).max(0.0);
        let t1 = t_at(0.0);
        if t1 <= t0 {
            return None;
        }
        let at = |t: f64| {
            [
                origin[0] + dir[0] * t,
                origin[1] + dir[1] * t,
                origin[2] + dir[2] * t,
            ]
        };
        let (a, b) = (at(t0), at(t1));
        let lo = [a[0].min(b[0]), a[1].min(b[1])];
        let hi = [a[0].max(b[0]), a[1].max(b[1])];
        let mut best: Option<Pick> = None;
        let mut consider = |p: Pick| {
            if p.t > 0.0 && best.is_none_or(|b| p.t < b.t) {
                best = Some(p);
            }
        };
        let o2 = [origin[0], origin[1]];
        let d2 = [dir[0], dir[1]];
        for e in self
            .tree
            .locate_in_envelope_intersecting(AABB::from_corners(lo, hi))
        {
            let prism = &self.prisms[e.data as usize];
            if !drawn(prism.tile) {
                continue;
            }
            // Roof (seen from above) and underside (from below).
            for (z, face) in [(prism.top_z, Face::Roof), (prism.min_z, Face::Bottom)] {
                if face == Face::Bottom && prism.min_z <= 0.0 {
                    continue;
                }
                let t = t_at(z);
                let p = at(t);
                let facing = (face == Face::Roof) == (origin[2] > z);
                if facing && prism.holds([p[0], p[1]]) {
                    consider(Pick {
                        way: prism.way,
                        relation: prism.relation,
                        face,
                        at: p,
                        t,
                    });
                }
            }
            for (i, (a, b)) in prism.walls().enumerate() {
                if let Some(t) = segment_cross(o2, d2, a, b) {
                    let p = at(t);
                    if p[2] >= prism.min_z && p[2] <= prism.top_z {
                        consider(Pick {
                            way: prism.way,
                            relation: prism.relation,
                            face: Face::Wall(i),
                            at: p,
                            t,
                        });
                    }
                }
            }
        }
        best
    }

    /// The roof height (Mercator meters) over the ground point `p`: the
    /// highest top of the buildings whose footprints hold it, if any.
    pub fn roof_at(&self, p: [f64; 2]) -> Option<f64> {
        self.tree
            .locate_all_at_point(p)
            .map(|e| &self.prisms[e.data as usize])
            .filter(|prism| prism.holds(p))
            .map(|prism| prism.top_z)
            .reduce(f64::max)
    }

    /// Whether a building stands between the point `p`, `z` Mercator meters
    /// up, and the eye (Mercator x, y, height). Buildings whose footprints
    /// hold `p` do not count: a point lifted onto a roof (see `roof_at`)
    /// is on them, not behind them.
    pub fn hides(&self, p: [f64; 2], z: f64, eye: (f64, f64, f64)) -> bool {
        let climb = eye.2 - z;
        if self.prisms.is_empty() || climb <= 0.0 || z >= self.tallest_z {
            return false;
        }
        let dir = [eye.0 - p[0], eye.1 - p[1]];
        // The ray climbs from `z` to the eye over t = 0..1; past the
        // tallest roof nothing can stand in its way.
        let t_max = ((self.tallest_z - z) / climb).min(1.0);
        let end = [p[0] + dir[0] * t_max, p[1] + dir[1] * t_max];
        let lo = [p[0].min(end[0]), p[1].min(end[1])];
        let hi = [p[0].max(end[0]), p[1].max(end[1])];
        for e in self
            .tree
            .locate_in_envelope_intersecting(AABB::from_corners(lo, hi))
        {
            let prism = &self.prisms[e.data as usize];
            if prism.holds(p) {
                continue;
            }
            // Where the ray's ground track crosses the footprint's edges
            // (courtyard walls included).
            let mut ts: Vec<f64> = Vec::new();
            for (a, b) in prism.walls() {
                if let Some(t) = segment_cross(p, dir, a, b) {
                    if t > 0.0 && t <= t_max {
                        ts.push(t);
                    }
                }
            }
            if ts.is_empty() {
                continue;
            }
            ts.sort_by(f64::total_cmp);
            // `p` is outside, so crossings pair up as enter/leave; the ray is
            // inside the footprint between them, at heights z + t·climb.
            for pair in ts.chunks(2) {
                let t0 = pair[0];
                let t1 = pair.get(1).copied().unwrap_or(t_max);
                let (z0, z1) = (z + t0 * climb, z + t1 * climb);
                if z0 < prism.top_z && z1 > prism.min_z {
                    return true;
                }
            }
        }
        false
    }
}

/// Even-odd point in polygon (closed `ring`).
fn inside(ring: &[[f64; 2]], p: [f64; 2]) -> bool {
    let mut c = false;
    for w in ring.windows(2) {
        let (a, b) = (w[0], w[1]);
        if (a[1] > p[1]) != (b[1] > p[1]) {
            let x = a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]);
            if p[0] < x {
                c = !c;
            }
        }
    }
    c
}

/// Parameter `t` along `p + t·dir` where it crosses segment `a`–`b`.
fn segment_cross(p: [f64; 2], dir: [f64; 2], a: [f64; 2], b: [f64; 2]) -> Option<f64> {
    let e = [b[0] - a[0], b[1] - a[1]];
    let den = dir[0] * e[1] - dir[1] * e[0];
    if den.abs() < 1e-12 {
        return None;
    }
    let ap = [a[0] - p[0], a[1] - p[1]];
    let t = (ap[0] * e[1] - ap[1] * e[0]) / den;
    let u = (ap[0] * dir[1] - ap[1] * dir[0]) / den;
    (0.0..=1.0).contains(&u).then_some(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_building_between_a_point_and_the_eye_hides_it() {
        // A 20 m block 10..20 m north of the origin; the eye 100 m north,
        // 100 m up.
        let solid = Solid {
            way: 1,
            ring: square(-5.0, 10.0, 10.0),
            relation: false,
            holes: Vec::new(),
            min_m: 0.0,
            top_m: 20.0,
            wall: [0.0; 4],
            roof: [0.0; 4],
        };
        let occ = Occluders::new(&[solid], 1.0);
        let eye = (0.0, 100.0, 100.0);
        assert!(occ.hides([0.0, 0.0], 0.0, eye), "right behind the block");
        assert!(!occ.hides([30.0, 0.0], 0.0, eye), "off to the side");
        assert!(!occ.hides([0.0, 30.0], 0.0, eye), "in front of it");
        assert!(!occ.hides([0.0, 15.0], 0.0, eye), "inside it");
        // Far behind, the ray clears the roof: at t where it is over the
        // block it is already above 20 m.
        assert!(!occ.hides([0.0, -200.0], 0.0, eye), "seen over the roof");
        // Raised to 25 m just behind it, the point is seen over it.
        assert!(!occ.hides([0.0, 0.0], 25.0, eye), "raised over the roof");
    }

    #[test]
    fn a_solid_from_a_way_is_picked_across_its_closing_edge() {
        // The way's last segment (10,0)→(10,10) is the right-hand wall,
        // which the solid's open ring leaves implicit.
        let t = tags(&[("building", "yes"), ("height", "10")]);
        let ways = [WayInput {
            id: 7,
            tags: &t,
            ring: vec![
                [10.0, 10.0],
                [0.0, 10.0],
                [0.0, 0.0],
                [10.0, 0.0],
                [10.0, 10.0],
            ],
        }];
        let solids = solids(&ways);
        assert_eq!(solids[0].ring.len(), 4, "solids keep open rings");
        let occ = Occluders::new(&solids, 1.0);
        let p = occ.pick([5.0, 5.0, 100.0], [0.0, 0.0, -1.0]).unwrap();
        assert_eq!((p.way, p.face), (7, Face::Roof));
        // Head-on at the closing wall from the east.
        let p = occ.pick([100.0, 5.0, 5.0], [-1.0, 0.0, -0.01]).unwrap();
        assert_eq!(p.face, Face::Wall(3));
        assert!((p.at[0] - 10.0).abs() < 1e-9);
        assert!(occ.roof_at([5.0, 5.0]).is_some());
    }

    #[test]
    fn a_ray_picks_the_nearest_roof_or_wall() {
        let solid = |way, ring, min_m, top_m| Solid {
            way,
            ring,
            relation: false,
            holes: Vec::new(),
            min_m,
            top_m,
            wall: [0.0; 4],
            roof: [0.0; 4],
        };
        // A 20 m block at y 10..20 and a 40 m tower behind it at y -20..-10.
        let occ = Occluders::new(
            &[
                solid(1, square(-5.0, 10.0, 10.0), 0.0, 20.0),
                solid(2, square(-5.0, -20.0, 10.0), 0.0, 40.0),
            ],
            1.0,
        );
        // Straight down onto the block's roof.
        let p = occ.pick([0.0, 15.0, 100.0], [0.0, 0.0, -1.0]).unwrap();
        assert_eq!((p.way, p.face), (1, Face::Roof));
        assert!((p.at[2] - 20.0).abs() < 1e-9);
        // From the north, low: the block's north wall (ring edge y = 20).
        let p = occ.pick([0.0, 100.0, 10.0], [0.0, -1.0, -0.01]).unwrap();
        assert_eq!(p.way, 1);
        assert!(matches!(p.face, Face::Wall(_)));
        assert!((p.at[1] - 20.0).abs() < 1e-9);
        // High enough to clear the block: the tower behind it.
        let p = occ.pick([0.0, 100.0, 35.0], [0.0, -1.0, -0.01]).unwrap();
        assert_eq!(p.way, 2);
        // Past everything: nothing.
        assert!(occ.pick([100.0, 100.0, 50.0], [0.0, -1.0, -0.1]).is_none());
    }

    #[test]
    fn a_point_in_a_footprint_stands_on_the_tallest_roof_over_it() {
        let solid = |top_m: f64, ring| Solid {
            way: 1,
            ring,
            relation: false,
            holes: Vec::new(),
            min_m: 0.0,
            top_m,
            wall: [0.0; 4],
            roof: [0.0; 4],
        };
        let occ = Occluders::new(
            &[
                solid(10.0, square(0.0, 0.0, 20.0)),
                solid(30.0, square(5.0, 5.0, 5.0)),
            ],
            2.0,
        );
        assert_eq!(occ.roof_at([1.0, 1.0]), Some(20.0));
        assert_eq!(occ.roof_at([6.0, 6.0]), Some(60.0));
        assert_eq!(occ.roof_at([50.0, 50.0]), None);
        // A 60 m (Mercator) tower in front hides a point on a lower roof
        // behind it.
        let tower = Occluders::new(
            &[
                solid(10.0, square(0.0, 0.0, 10.0)),
                solid(60.0, square(0.0, 15.0, 5.0)),
            ],
            1.0,
        );
        assert!(tower.hides([5.0, 5.0], 10.0, (2.5, 100.0, 100.0)));
        assert!(!tower.hides([5.0, 5.0], 10.0, (60.0, 100.0, 100.0)));
    }

    fn tags(kv: &[(&str, &str)]) -> Tags {
        let mut t = Tags::new();
        for (k, v) in kv {
            t.insert(*k, *v);
        }
        t
    }

    fn square(x: f64, y: f64, s: f64) -> Vec<[f64; 2]> {
        vec![[x, y], [x + s, y], [x + s, y + s], [x, y + s], [x, y]]
    }

    #[test]
    fn heights_come_from_height_levels_or_the_building_type() {
        assert_eq!(
            heights(&tags(&[("building", "yes"), ("height", "21 m")])),
            (0.0, 21.0)
        );
        assert_eq!(
            heights(&tags(&[
                ("building", "yes"),
                ("building:levels", "4"),
                ("roof:levels", "1")
            ])),
            (0.0, 15.0)
        );
        assert_eq!(heights(&tags(&[("building", "house")])), (0.0, 6.0));
        assert_eq!(heights(&tags(&[("building", "shed")])), (0.0, 3.0));
        assert_eq!(
            heights(&tags(&[
                ("building:part", "yes"),
                ("height", "30"),
                ("min_height", "12")
            ])),
            (12.0, 30.0)
        );
        assert_eq!(
            heights(&tags(&[("building", "yes"), ("height", "40'")])).1,
            40.0 * 0.3048
        );
    }

    #[test]
    fn colours_parse_hex_and_names() {
        assert_eq!(colour("#ff0000"), Some([1.0, 0.0, 0.0, 1.0]));
        assert_eq!(colour("#0f0"), Some([0.0, 1.0, 0.0, 1.0]));
        assert!(colour("Brown").is_some());
        assert_eq!(colour("plaid"), None);
    }

    #[test]
    fn an_outline_with_parts_is_drawn_as_its_parts() {
        let b = tags(&[("building", "yes")]);
        let p = tags(&[("building:part", "yes"), ("height", "40")]);
        let alone = tags(&[("building", "yes")]);
        let ways = [
            WayInput {
                id: 1,
                tags: &b,
                ring: square(0.0, 0.0, 100.0),
            },
            WayInput {
                id: 2,
                tags: &p,
                ring: square(10.0, 10.0, 30.0),
            },
            WayInput {
                id: 3,
                tags: &alone,
                ring: square(500.0, 0.0, 20.0),
            },
        ];
        let mut ids: Vec<i64> = solids(&ways).iter().map(|s| s.way).collect();
        ids.sort();
        assert_eq!(ids, vec![2, 3]);
    }

    /// A 100 m square relation building, 20 m tall, with a 40 m courtyard in
    /// the middle.
    fn courtyard_building(t: &Tags) -> RelationInput<'_> {
        RelationInput {
            id: 9,
            tags: t,
            polygons: vec![(
                square(0.0, 0.0, 100.0)[..4].to_vec(),
                vec![square(30.0, 30.0, 40.0)[..4].to_vec()],
            )],
        }
    }

    #[test]
    fn a_multipolygon_building_is_a_solid_with_its_courtyard() {
        let t = tags(&[("building", "yes"), ("height", "20")]);
        let out = solids_with(&[], &[courtyard_building(&t)]);
        assert_eq!(out.len(), 1);
        let s = &out[0];
        assert_eq!(
            s.id(),
            SolidId {
                id: 9,
                relation: true
            }
        );
        assert_eq!((s.min_m, s.top_m), (0.0, 20.0));
        assert_eq!(s.holes.len(), 1);
        let c = &mesh_chunks(&out, [0.0, 0.0], 1.0)[0];
        // Walls outside and around the courtyard; a roof of eight
        // triangles (a square frame), none over the courtyard.
        assert_eq!(c.indices.len(), 8 * 6 + 8 * 3);
        let roof_tris: Vec<[f32; 2]> = c
            .indices
            .chunks(3)
            .filter(|t| {
                t.iter()
                    .all(|&i| c.vertices[i as usize].normal == [0.0, 0.0, 1.0])
            })
            .map(|t| {
                let v = |k: usize| c.vertices[t[k] as usize].pos;
                [
                    (v(0)[0] + v(1)[0] + v(2)[0]) / 3.0,
                    (v(0)[1] + v(1)[1] + v(2)[1]) / 3.0,
                ]
            })
            .collect();
        assert_eq!(roof_tris.len(), 8);
        assert!(roof_tris
            .iter()
            .all(|p| !(30.0..70.0).contains(&p[0]) || !(30.0..70.0).contains(&p[1])));
    }

    #[test]
    fn a_courtyard_is_seen_through_and_stood_in() {
        let t = tags(&[("building", "yes"), ("height", "20")]);
        let occ = Occluders::new(&solids_with(&[], &[courtyard_building(&t)]), 1.0);
        // Straight down onto the roof, then into the courtyard.
        let roof = occ.pick([15.0, 50.0, 500.0], [0.0, 0.0, -1.0]).unwrap();
        assert_eq!(
            (roof.id(), roof.face),
            (
                SolidId {
                    id: 9,
                    relation: true
                },
                Face::Roof
            )
        );
        assert_eq!(occ.pick([50.0, 50.0, 500.0], [0.0, 0.0, -1.0]), None);
        // Looking down into the courtyard slantwise, the ray meets its wall
        // (walls 0–3 are the outer ring's, the courtyard's come after).
        let wall = occ.pick([50.0, 50.0, 30.0], [0.0, -1.0, -1.0]).unwrap();
        assert!(matches!(wall.face, Face::Wall(i) if i >= 4), "{wall:?}");
        assert!((wall.at[1] - 30.0).abs() < 1e-9 && (wall.at[2] - 10.0).abs() < 1e-9);
        assert_eq!(occ.roof_at([15.0, 50.0]), Some(20.0));
        assert_eq!(occ.roof_at([50.0, 50.0]), None);
        // A marker in the courtyard is hidden by the wing between it and a
        // low eye, and not by anything from straight above.
        assert!(occ.hides([50.0, 50.0], 0.0, (50.0, -100.0, 10.0)));
        assert!(!occ.hides([50.0, 50.0], 0.0, (50.0, 50.0, 500.0)));
    }

    #[test]
    fn a_multipolygon_part_hides_its_outline_way() {
        let outline = tags(&[("building", "yes")]);
        let part = tags(&[("building:part", "yes"), ("height", "20")]);
        let ways = [WayInput {
            id: 1,
            tags: &outline,
            ring: square(-10.0, -10.0, 120.0),
        }];
        let out = solids_with(&ways, &[courtyard_building(&part)]);
        assert_eq!(
            out.iter().map(Solid::id).collect::<Vec<_>>(),
            vec![SolidId {
                id: 9,
                relation: true
            }]
        );
    }

    #[test]
    fn a_u_shaped_outline_with_a_part_of_its_own_shape_is_drawn_as_the_part() {
        // A U opening north: its centroid is in the open notch.
        let u = vec![
            [0.0, 0.0],
            [30.0, 0.0],
            [30.0, 30.0],
            [20.0, 30.0],
            [20.0, 10.0],
            [10.0, 10.0],
            [10.0, 30.0],
            [0.0, 30.0],
            [0.0, 0.0],
        ];
        let b = tags(&[("building", "yes")]);
        let p = tags(&[("building:part", "yes")]);
        let ways = [
            WayInput {
                id: 1,
                tags: &b,
                ring: u.clone(),
            },
            WayInput {
                id: 2,
                tags: &p,
                ring: u,
            },
        ];
        let ids: Vec<i64> = solids(&ways).iter().map(|s| s.way).collect();
        assert_eq!(ids, vec![2]);
    }

    #[test]
    fn a_box_meshes_into_walls_and_a_roof() {
        let s = Solid {
            way: 1,
            ring: square(0.0, 0.0, 10.0)[..4].to_vec(),
            relation: false,
            holes: Vec::new(),
            min_m: 0.0,
            top_m: 9.0,
            wall: DEFAULT_WALL,
            roof: DEFAULT_ROOF,
        };
        let chunks = mesh_chunks(&[s], [0.0, 0.0], 1.0);
        assert_eq!(chunks.len(), 1);
        let c = &chunks[0];
        // Four walls of two triangles, a roof of two.
        assert_eq!(c.indices.len(), 4 * 6 + 2 * 3);
        assert!(c
            .vertices
            .iter()
            .any(|v| v.pos[2] == 9.0 && v.normal == [0.0, 0.0, 1.0]));
        assert_eq!(c.top_m, 9.0);
    }

    #[test]
    fn open_or_degenerate_ways_are_not_solids() {
        let b = tags(&[("building", "yes")]);
        let ways = [
            WayInput {
                id: 1,
                tags: &b,
                ring: vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0]],
            },
            WayInput {
                id: 2,
                tags: &b,
                ring: vec![[0.0, 0.0], [1.0, 0.0], [2.0, 0.0], [0.0, 0.0]],
            },
        ];
        assert!(solids(&ways).is_empty());
    }
}
