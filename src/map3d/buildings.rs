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
    pub way: i64,
    pub ring: Vec<[f64; 2]>,
    pub min_m: f64,
    pub top_m: f64,
    pub wall: [f32; 4],
    pub roof: [f32; 4],
}

/// One way the layer knows: its id, tags and ring (Mercator meters, as the
/// way lists its nodes; closed ways repeat the first point).
pub struct WayInput<'a> {
    pub id: i64,
    pub tags: &'a Tags,
    pub ring: Vec<[f64; 2]>,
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
    let make = |w: &WayInput, ring: Vec<[f64; 2]>| {
        let (min_m, top_m) = heights(w.tags);
        let wall = tag(w.tags, "building:colour")
            .and_then(colour)
            .unwrap_or(DEFAULT_WALL);
        let roof = tag(w.tags, "roof:colour")
            .and_then(colour)
            .unwrap_or(DEFAULT_ROOF);
        Solid {
            way: w.id,
            ring,
            min_m,
            top_m,
            wall,
            roof,
        }
    };
    let mut out = Vec::new();
    let mut centroids: Vec<[f64; 2]> = Vec::new();
    for w in ways.iter().filter(|w| is_part(w.tags)) {
        if let Some(ring) = open_ring(&w.ring) {
            let n = ring.len() as f64;
            centroids.push([
                ring.iter().map(|p| p[0]).sum::<f64>() / n,
                ring.iter().map(|p| p[1]).sum::<f64>() / n,
            ]);
            out.push(make(w, ring));
        }
    }
    let parts = RTree::bulk_load(centroids);
    for w in ways
        .iter()
        .filter(|w| is_building(w.tags) && !is_part(w.tags))
    {
        let Some(ring) = open_ring(&w.ring) else {
            continue;
        };
        let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
        for p in &ring {
            lo = [lo[0].min(p[0]), lo[1].min(p[1])];
            hi = [hi[0].max(p[0]), hi[1].max(p[1])];
        }
        let has_parts = parts
            .locate_in_envelope(AABB::from_corners(lo, hi))
            .any(|c| point_in_ring(*c, &ring));
        if !has_parts {
            out.push(make(w, ring));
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

/// Mesh `solids` into chunks of the z16 tile grid, positions relative to
/// `origin` (Mercator), heights scaled to Mercator meters by `merc_per_m`.
pub fn mesh_chunks(solids: &[Solid], origin: [f64; 2], merc_per_m: f64) -> Vec<Chunk> {
    let n = 2f64.powi(CHUNK_ZOOM as i32);
    let half = crate::coordinates::MERCATOR_HALF_WORLD_M;
    let tile_of = |p: [f64; 2]| {
        let x = ((p[0] + half) / (2.0 * half) * n)
            .floor()
            .clamp(0.0, n - 1.0) as u32;
        let y = ((half - p[1]) / (2.0 * half) * n)
            .floor()
            .clamp(0.0, n - 1.0) as u32;
        TileCoord::new(x, y, CHUNK_ZOOM)
    };
    let mut chunks: HashMap<TileCoord, Chunk> = HashMap::new();
    for s in solids {
        let c = s.ring[0];
        let chunk = chunks.entry(tile_of(c)).or_insert_with(|| Chunk {
            tile: tile_of(c),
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
    let n = s.ring.len();
    for i in 0..n {
        let (a, b) = (local(s.ring[i]), local(s.ring[(i + 1) % n]));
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
    let flat: Vec<f64> = s.ring.iter().flat_map(|p| [p[0], p[1]]).collect();
    if let Ok(tris) = earcutr::earcut(&flat, &[], 2) {
        let base = chunk.vertices.len() as u32;
        for p in &s.ring {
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

    #[test]
    fn a_box_meshes_into_walls_and_a_roof() {
        let s = Solid {
            way: 1,
            ring: square(0.0, 0.0, 10.0)[..4].to_vec(),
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
