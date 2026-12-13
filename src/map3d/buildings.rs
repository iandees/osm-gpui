//! Extruded buildings for the tilted map: which ways are drawn as solids
//! (a building outline, or its `building:part`s when it has any), how tall
//! they are from their tags, and their meshes, grouped into chunks so the
//! view culls and drops detail chunk by chunk.

use std::collections::HashMap;

use rstar::{RTree, AABB};

use crate::coordinates::{Camera, MercatorProjector};
use crate::map3d::gpu::MeshVertex;
pub use crate::map3d::roof::{Roof, RoofShape};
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
    /// The top of the solid: of its roof when that is pitched.
    pub top_m: f64,
    pub wall: [f32; 4],
    pub roof: [f32; 4],
    /// The roof's shape and height (see `roof::plan`).
    pub shape: Roof,
}

/// Which feature a solid is drawn for: a way, or a multipolygon relation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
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

    /// Where its walls stop (metres): under a pitched roof, the eaves.
    pub fn wall_top_m(&self) -> f64 {
        if self.shape.is_flat() {
            return self.top_m;
        }
        (self.top_m - self.shape.height_m).clamp(self.min_m, self.top_m)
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

/// `solids`, with multipolygon relations too: a relation tagged
/// `building:part` is a part, and one tagged `building` an outline, with
/// its inner rings as courtyards.
pub fn solids_with(ways: &[WayInput], relations: &[RelationInput]) -> Vec<Solid> {
    let set = BuildingSet::new(ways, relations);
    let mut ids: Vec<&SolidId> = set.sources.keys().collect();
    ids.sort();
    ids.into_iter()
        .flat_map(|id| set.drawn(*id))
        .cloned()
        .collect()
}

/// One building or part, from a way or a multipolygon relation: the solids
/// of its polygons (outer ring with its holes), whether or not they are
/// drawn.
#[derive(Debug, Clone, PartialEq)]
struct Entry {
    /// A `building:part` (always drawn); otherwise a building outline,
    /// drawn only when no part stands inside it.
    part: bool,
    solids: Vec<Solid>,
    /// For a part: a point inside each polygon, which puts it inside an
    /// outline. Follows from `solids`.
    centroids: Vec<[f64; 2]>,
    /// The ground box of its outer rings. Follows from `solids`.
    lo: [f64; 2],
    hi: [f64; 2],
}

impl Entry {
    /// `polygons` of the feature `id` with `tags`, if it is a building or a
    /// part with an area.
    fn new(id: SolidId, tags: &Tags, polygons: &[Polygon]) -> Option<Self> {
        let part = is_part(tags);
        if polygons.is_empty() || !(part || is_building(tags)) {
            return None;
        }
        let (min_m, top_m) = heights(tags);
        let wall = tag(tags, "building:colour")
            .and_then(colour)
            .unwrap_or(DEFAULT_WALL);
        let roof = tag(tags, "roof:colour")
            .and_then(colour)
            .unwrap_or(DEFAULT_ROOF);
        let explicit_top = number(tags, "height").is_some();
        let solids: Vec<Solid> = polygons
            .iter()
            .map(|(ring, holes)| {
                let (shape, top_m) =
                    crate::map3d::roof::plan(tags, ring, holes, min_m, top_m, explicit_top);
                Solid {
                    way: id.id,
                    relation: id.relation,
                    ring: ring.clone(),
                    holes: holes.clone(),
                    min_m,
                    top_m,
                    wall,
                    roof,
                    shape,
                }
            })
            .collect();
        let centroids = if part {
            solids.iter().map(|s| inner_point(&s.ring)).collect()
        } else {
            Vec::new()
        };
        let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
        for p in solids.iter().flat_map(|s| &s.ring) {
            lo = [lo[0].min(p[0]), lo[1].min(p[1])];
            hi = [hi[0].max(p[0]), hi[1].max(p[1])];
        }
        Some(Self {
            part,
            solids,
            centroids,
            lo,
            hi,
        })
    }

    fn of_way(w: &WayInput) -> Option<Self> {
        let ring = open_ring(&w.ring)?;
        Self::new(SolidId::way(w.id), w.tags, &[(ring, Vec::new())])
    }

    fn of_relation(r: &RelationInput) -> Option<Self> {
        let polygons: Vec<Polygon> = r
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
        Self::new(
            SolidId {
                id: r.id,
                relation: true,
            },
            r.tags,
            &polygons,
        )
    }

    /// Whether a part's point (in `parts`) stands inside one of its outer
    /// rings: then an outline is drawn as its parts instead.
    fn has_parts(&self, parts: &RTree<PartPoint>) -> bool {
        self.solids.iter().any(|s| {
            let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
            for p in &s.ring {
                lo = [lo[0].min(p[0]), lo[1].min(p[1])];
                hi = [hi[0].max(p[0]), hi[1].max(p[1])];
            }
            parts
                .locate_in_envelope(AABB::from_corners(lo, hi))
                .any(|c| point_in_ring(*c.geom(), &s.ring))
        })
    }
}

/// A part's inner point, and the part.
type PartPoint = rstar::primitives::GeomWithData<[f64; 2], SolidId>;

/// Every building and part of a layer, kept by the feature it comes from so
/// an edit replaces only the features it touched (see `update`), and the
/// solids drawn, by chunk.
#[derive(Default)]
pub struct BuildingSet {
    sources: HashMap<SolidId, Entry>,
    /// The parts' inner points.
    parts: RTree<PartPoint>,
    /// The outlines drawn (no part inside them).
    outlines_drawn: std::collections::HashSet<SolidId>,
    /// The solids drawn in each chunk, as (feature, polygon index), in the
    /// order they are meshed.
    tiles: HashMap<TileCoord, std::collections::BTreeSet<(SolidId, u32)>>,
}

impl BuildingSet {
    /// The buildings and parts among `ways` and `relations`.
    pub fn new(ways: &[WayInput], relations: &[RelationInput]) -> Self {
        let mut set = Self::default();
        let entries = ways
            .iter()
            .filter_map(|w| Some((SolidId::way(w.id), Entry::of_way(w)?)))
            .chain(relations.iter().filter_map(|r| {
                Some((
                    SolidId {
                        id: r.id,
                        relation: true,
                    },
                    Entry::of_relation(r)?,
                ))
            }));
        let mut points = Vec::new();
        for (id, e) in entries {
            points.extend(e.centroids.iter().map(|c| PartPoint::new(*c, id)));
            set.sources.insert(id, e);
        }
        set.parts = RTree::bulk_load(points);
        let ids: Vec<SolidId> = set.sources.keys().copied().collect();
        let mut tiles = std::collections::HashSet::new();
        for id in ids {
            set.place(id, &mut tiles);
        }
        set
    }

    /// Whether the feature `id`'s solids are drawn: a part always, an
    /// outline when no part stands inside it.
    fn is_drawn(&self, id: SolidId) -> bool {
        self.sources
            .get(&id)
            .is_some_and(|e| e.part || self.outlines_drawn.contains(&id))
    }

    /// Put the feature `id`'s solids in their chunks if it is drawn (an
    /// outline: if no part stands inside it now), adding those chunks to
    /// `changed`.
    fn place(&mut self, id: SolidId, changed: &mut std::collections::HashSet<TileCoord>) {
        let Some(e) = self.sources.get(&id) else {
            return;
        };
        if !e.part {
            if e.has_parts(&self.parts) {
                return;
            }
            self.outlines_drawn.insert(id);
        }
        for (i, s) in e.solids.iter().enumerate() {
            let tile = chunk_tile(s);
            self.tiles.entry(tile).or_default().insert((id, i as u32));
            changed.insert(tile);
        }
    }

    /// Take the feature `id`'s solids out of their chunks (if drawn),
    /// adding those chunks to `changed`.
    fn unplace(&mut self, id: SolidId, changed: &mut std::collections::HashSet<TileCoord>) {
        if !self.is_drawn(id) {
            return;
        }
        self.outlines_drawn.remove(&id);
        let Some(e) = self.sources.get(&id) else {
            return;
        };
        for (i, s) in e.solids.iter().enumerate() {
            let tile = chunk_tile(s);
            if let Some(set) = self.tiles.get_mut(&tile) {
                set.remove(&(id, i as u32));
                if set.is_empty() {
                    self.tiles.remove(&tile);
                }
            }
            changed.insert(tile);
        }
    }

    /// Replace the features `stale` and those of `ways` and `relations`
    /// with what `ways` and `relations` say now (a feature in `stale` but in
    /// neither is gone, or no longer a building). Returns the chunks whose
    /// drawn solids changed, including ones left empty: a building that
    /// changed, one that moved out of a chunk, and an outline that started
    /// or stopped being drawn because a part inside it came or went.
    pub fn update(
        &mut self,
        stale: &[SolidId],
        ways: &[WayInput],
        relations: &[RelationInput],
    ) -> std::collections::HashSet<TileCoord> {
        let mut fresh: HashMap<SolidId, Option<Entry>> =
            stale.iter().map(|&id| (id, None)).collect();
        for w in ways {
            fresh.insert(SolidId::way(w.id), Entry::of_way(w));
        }
        for r in relations {
            fresh.insert(
                SolidId {
                    id: r.id,
                    relation: true,
                },
                Entry::of_relation(r),
            );
        }
        let mut changed = std::collections::HashSet::new();
        // Where parts came or went: an outline around one may change.
        let mut probes: Vec<[f64; 2]> = Vec::new();
        let mut added: Vec<SolidId> = Vec::new();
        for (id, new) in fresh {
            if self.sources.get(&id) == new.as_ref() {
                continue;
            }
            self.unplace(id, &mut changed);
            if let Some(old) = self.sources.remove(&id) {
                for c in &old.centroids {
                    self.parts.remove(&PartPoint::new(*c, id));
                }
                probes.extend(old.centroids);
            }
            if let Some(new) = new {
                for c in &new.centroids {
                    self.parts.insert(PartPoint::new(*c, id));
                }
                probes.extend(new.centroids.iter().copied());
                self.sources.insert(id, new);
                added.push(id);
            }
        }
        // Placed once every part is in: a new outline is drawn only if
        // none stands inside it.
        for id in added {
            self.place(id, &mut changed);
        }
        if probes.is_empty() {
            return changed;
        }
        // Outlines around a part that came or went: drawn or not again.
        let flips: Vec<SolidId> = self
            .sources
            .iter()
            .filter(|(_, e)| {
                !e.part
                    && probes.iter().any(|p| {
                        p[0] >= e.lo[0] && p[0] <= e.hi[0] && p[1] >= e.lo[1] && p[1] <= e.hi[1]
                    })
            })
            .filter(|(id, e)| e.has_parts(&self.parts) == self.outlines_drawn.contains(id))
            .map(|(id, _)| *id)
            .collect();
        for id in flips {
            if self.outlines_drawn.contains(&id) {
                self.unplace(id, &mut changed);
            } else {
                self.place(id, &mut changed);
            }
        }
        changed
    }

    /// The solids drawn for the feature `id` (none for an outline drawn as
    /// its parts).
    pub fn drawn(&self, id: SolidId) -> &[Solid] {
        match self.sources.get(&id) {
            Some(e) if self.is_drawn(id) => &e.solids,
            _ => &[],
        }
    }

    /// Every solid drawn.
    pub fn all_drawn(&self) -> impl Iterator<Item = &Solid> + '_ {
        self.tiles
            .values()
            .flatten()
            .map(|&(id, i)| self.solid(id, i))
    }

    fn solid(&self, id: SolidId, i: u32) -> &Solid {
        &self.sources[&id].solids[i as usize]
    }

    /// The chunks with solids drawn in them.
    pub fn tiles(&self) -> impl Iterator<Item = TileCoord> + '_ {
        self.tiles.keys().copied()
    }

    /// The solids drawn in chunk `tile`, in the order they are meshed.
    pub fn tile_solids(&self, tile: TileCoord) -> impl Iterator<Item = &Solid> + '_ {
        self.tiles
            .get(&tile)
            .into_iter()
            .flatten()
            .map(|&(id, i)| self.solid(id, i))
    }

    /// How many solids are drawn.
    pub fn len(&self) -> usize {
        self.tiles.values().map(|t| t.len()).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty()
    }

    /// The mesh of chunk `tile` (see `mesh_chunks`); `None` when nothing
    /// is drawn in it.
    pub fn mesh_tile(&self, tile: TileCoord, origin: [f64; 2], merc_per_m: f64) -> Option<Chunk> {
        let mut solids = self.tile_solids(tile).peekable();
        solids.peek()?;
        Some(mesh_chunk(tile, solids, origin, merc_per_m))
    }

    /// Test-only: every chunk's mesh (vertices as bytes), in tile order,
    /// for comparing sets.
    #[cfg(test)]
    pub fn mesh_bytes(
        &self,
        origin: [f64; 2],
        merc_per_m: f64,
    ) -> Vec<(TileCoord, Vec<u8>, Vec<u32>)> {
        let mut tiles: Vec<TileCoord> = self.tiles().collect();
        tiles.sort_by_key(|t| (t.x, t.y));
        tiles
            .into_iter()
            .filter_map(|t| self.mesh_tile(t, origin, merc_per_m))
            .map(|c| {
                let bytes = bytemuck::cast_slice::<MeshVertex, u8>(&c.vertices).to_vec();
                (c.tile, bytes, c.indices)
            })
            .collect()
    }

    /// The relations among the features.
    pub fn relation_ids(&self) -> Vec<SolidId> {
        self.sources
            .keys()
            .filter(|id| id.relation)
            .copied()
            .collect()
    }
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
    let mut by_tile: HashMap<TileCoord, Vec<&Solid>> = HashMap::new();
    for s in solids {
        by_tile.entry(chunk_tile(s)).or_default().push(s);
    }
    by_tile
        .into_iter()
        .map(|(tile, solids)| mesh_chunk(tile, solids.into_iter(), origin, merc_per_m))
        .collect()
}

/// The mesh of chunk `tile` holding `solids`, in that order.
fn mesh_chunk<'a>(
    tile: TileCoord,
    solids: impl Iterator<Item = &'a Solid>,
    origin: [f64; 2],
    merc_per_m: f64,
) -> Chunk {
    let mut chunk = Chunk {
        tile,
        min: [f64::MAX; 2],
        max: [f64::MIN; 2],
        top_m: 0.0,
        vertices: Vec::new(),
        indices: Vec::new(),
        solids: 0,
    };
    for s in solids {
        for p in &s.ring {
            chunk.min = [chunk.min[0].min(p[0]), chunk.min[1].min(p[1])];
            chunk.max = [chunk.max[0].max(p[0]), chunk.max[1].max(p[1])];
        }
        chunk.top_m = chunk.top_m.max(s.top_m);
        chunk.solids += 1;
        push_solid(&mut chunk, s, origin, merc_per_m);
    }
    chunk
}

fn push_solid(chunk: &mut Chunk, s: &Solid, origin: [f64; 2], merc_per_m: f64) {
    if !s.shape.is_flat() && s.holes.is_empty() {
        let ring: Vec<[f64; 2]> = s
            .ring
            .iter()
            .map(|p| [p[0] - origin[0], p[1] - origin[1]])
            .collect();
        if crate::map3d::roof::push_pitched(
            &mut chunk.vertices,
            &mut chunk.indices,
            &ring,
            &s.shape,
            s.min_m * merc_per_m,
            s.wall_top_m() * merc_per_m,
            s.top_m * merc_per_m,
            s.wall,
            s.roof,
        ) {
            return;
        }
    }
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
    /// Where its walls stop: under a pitched roof, its eaves. The prism
    /// stands to `top_z` all the same; above this it is roof.
    eave_z: f64,
    /// Its ground box (the outer ring's), as it is in the R-tree.
    lo: [f64; 2],
    hi: [f64; 2],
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
    /// `None`: a slot freed by `replace_tiles`, listed in `free`.
    prisms: Vec<Option<Prism>>,
    free: Vec<u32>,
    /// The prisms of each chunk.
    by_tile: HashMap<TileCoord, Vec<u32>>,
    tree: RTree<PrismEntry>,
    tallest_z: f64,
}

/// `s` as a prism, with its ground box, if its ring has an area.
fn prism_of(s: &Solid, merc_per_m: f64) -> Option<(Prism, PrismBox)> {
    // Solids' rings are open (see `open_ring`); the prism's are closed, so
    // every wall is a window of two points.
    let ring = closed(&s.ring);
    if ring.len() < 4 {
        return None;
    }
    let rings: Vec<Vec<[f64; 2]>> = std::iter::once(ring)
        .chain(s.holes.iter().map(|h| closed(h)).filter(|h| h.len() >= 4))
        .collect();
    let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for p in &s.ring {
        lo = [lo[0].min(p[0]), lo[1].min(p[1])];
        hi = [hi[0].max(p[0]), hi[1].max(p[1])];
    }
    let prism = Prism {
        way: s.way,
        relation: s.relation,
        tile: chunk_tile(s),
        rings,
        min_z: s.min_m * merc_per_m,
        top_z: s.top_m * merc_per_m,
        eave_z: s.wall_top_m() * merc_per_m,
        lo,
        hi,
    };
    Some((prism, rstar::primitives::Rectangle::from_corners(lo, hi)))
}

type PrismBox = rstar::primitives::Rectangle<[f64; 2]>;

impl Occluders {
    /// From `solids`, heights scaled to Mercator meters by `merc_per_m`.
    pub fn new(solids: &[Solid], merc_per_m: f64) -> Self {
        Self::from_solids(solids.iter(), merc_per_m)
    }

    /// From the solids drawn in `set`.
    pub fn of_set(set: &BuildingSet, merc_per_m: f64) -> Self {
        Self::from_solids(set.all_drawn(), merc_per_m)
    }

    fn from_solids<'a>(solids: impl Iterator<Item = &'a Solid>, merc_per_m: f64) -> Self {
        let mut occ = Self::default();
        let mut entries = Vec::new();
        for s in solids {
            let Some((prism, rect)) = prism_of(s, merc_per_m) else {
                continue;
            };
            let i = occ.prisms.len() as u32;
            occ.tallest_z = occ.tallest_z.max(prism.top_z);
            occ.by_tile.entry(prism.tile).or_default().push(i);
            entries.push(PrismEntry::new(rect, i));
            occ.prisms.push(Some(prism));
        }
        occ.tree = RTree::bulk_load(entries);
        occ
    }

    /// Replace the prisms of the chunks `tiles` with the solids `set` draws
    /// in them now, so the prisms stay the solids drawn after
    /// `BuildingSet::update` changed those chunks.
    pub fn replace_tiles(
        &mut self,
        set: &BuildingSet,
        tiles: &std::collections::HashSet<TileCoord>,
        merc_per_m: f64,
    ) {
        for tile in tiles {
            for i in self.by_tile.remove(tile).unwrap_or_default() {
                if let Some(p) = self.prisms[i as usize].take() {
                    let rect = PrismBox::from_corners(p.lo, p.hi);
                    self.tree.remove(&PrismEntry::new(rect, i));
                    self.free.push(i);
                }
            }
        }
        for tile in tiles {
            for s in set.tile_solids(*tile) {
                let Some((prism, rect)) = prism_of(s, merc_per_m) else {
                    continue;
                };
                // A solid is meshed in the chunk of its first point, so it
                // is one of this chunk's.
                let i = match self.free.pop() {
                    Some(i) => i,
                    None => {
                        self.prisms.push(None);
                        (self.prisms.len() - 1) as u32
                    }
                };
                self.by_tile.entry(prism.tile).or_default().push(i);
                self.tree.insert(PrismEntry::new(rect, i));
                self.prisms[i as usize] = Some(prism);
            }
        }
        self.tallest_z = self
            .prisms
            .iter()
            .flatten()
            .map(|p| p.top_z)
            .fold(0.0, f64::max);
    }

    fn prism(&self, i: u32) -> Option<&Prism> {
        self.prisms.get(i as usize).and_then(Option::as_ref)
    }

    /// How many prisms there are.
    pub fn len(&self) -> usize {
        self.prisms.len() - self.free.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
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
        if self.is_empty() || dir[2] >= 0.0 {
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
            let Some(prism) = self.prism(e.data) else {
                continue;
            };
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
                        // Over the eaves of a pitched roof: the roof (the
                        // prism's side there stands in for its slope).
                        let face = if p[2] > prism.eave_z + 1e-9 {
                            Face::Roof
                        } else {
                            Face::Wall(i)
                        };
                        consider(Pick {
                            way: prism.way,
                            relation: prism.relation,
                            face,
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
            .filter_map(|e| self.prism(e.data))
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
        if self.is_empty() || climb <= 0.0 || z >= self.tallest_z {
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
            let Some(prism) = self.prism(e.data) else {
                continue;
            };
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
            shape: Roof::FLAT,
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
            shape: Roof::FLAT,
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
            shape: Roof::FLAT,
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
            shape: Roof::FLAT,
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

    /// A chunk (z16 tile) is about 611 m wide, and x = 0 and y = 0 are tile
    /// edges: the chunk of a building with its first point at (x, y).
    fn tile_at(x: f64, y: f64) -> TileCoord {
        chunk_tile(&Solid {
            way: 0,
            relation: false,
            ring: vec![[x, y]],
            holes: Vec::new(),
            min_m: 0.0,
            top_m: 1.0,
            wall: [0.0; 4],
            roof: [0.0; 4],
            shape: Roof::FLAT,
        })
    }

    fn meshes(set: &BuildingSet) -> Vec<(TileCoord, Vec<u8>, Vec<u32>)> {
        set.mesh_bytes([100.0, 50.0], 1.3)
    }

    #[test]
    fn an_edit_to_one_building_changes_only_its_chunk() {
        let low = tags(&[("building", "yes"), ("height", "10")]);
        let high = tags(&[("building", "yes"), ("height", "30")]);
        let way = |id, t, x| WayInput {
            id,
            tags: t,
            ring: square(x, 100.0, 20.0),
        };
        // Three buildings, each in a chunk of its own.
        let mut set = BuildingSet::new(
            &[
                way(1, &low, 100.0),
                way(2, &low, 800.0),
                way(3, &low, 1500.0),
            ],
            &[],
        );
        assert_eq!(set.tiles().count(), 3);
        // Nothing changed: nothing to re-mesh.
        assert!(set
            .update(&[SolidId::way(2)], &[way(2, &low, 800.0)], &[])
            .is_empty());
        // Building 2 made taller: only its chunk.
        let changed = set.update(&[SolidId::way(2)], &[way(2, &high, 800.0)], &[]);
        assert_eq!(
            changed.into_iter().collect::<Vec<_>>(),
            vec![tile_at(800.0, 100.0)]
        );
        assert_eq!(set.drawn(SolidId::way(2))[0].top_m, 30.0);
        // Building 3 deleted: its chunk, now empty.
        let changed = set.update(&[SolidId::way(3)], &[], &[]);
        assert_eq!(
            changed.into_iter().collect::<Vec<_>>(),
            vec![tile_at(1500.0, 100.0)]
        );
        assert!(set
            .mesh_tile(tile_at(1500.0, 100.0), [0.0; 2], 1.0)
            .is_none());
        assert_eq!(set.len(), 2);
    }

    #[test]
    fn a_building_moved_across_a_chunk_boundary_changes_both_chunks() {
        let t = tags(&[("building", "yes")]);
        let other = WayInput {
            id: 2,
            tags: &t,
            ring: square(-300.0, 100.0, 20.0),
        };
        let mut set = BuildingSet::new(
            &[
                WayInput {
                    id: 1,
                    tags: &t,
                    ring: square(10.0, 100.0, 20.0),
                },
                other,
            ],
            &[],
        );
        let (east, west) = (tile_at(10.0, 100.0), tile_at(-30.0, 100.0));
        assert_ne!(east, west);
        let moved = WayInput {
            id: 1,
            tags: &t,
            ring: square(-30.0, 100.0, 20.0),
        };
        let changed = set.update(&[SolidId::way(1)], &[moved], &[]);
        let mut changed: Vec<TileCoord> = changed.into_iter().collect();
        changed.sort_by_key(|t| t.x);
        assert_eq!(changed, vec![west, east]);
        assert!(set.mesh_tile(east, [0.0; 2], 1.0).is_none());
        assert_eq!(set.mesh_tile(west, [0.0; 2], 1.0).unwrap().solids, 2);
    }

    #[test]
    fn a_part_added_or_removed_inside_an_outline_hides_or_shows_it() {
        let b = tags(&[("building", "yes")]);
        let p = tags(&[("building:part", "yes"), ("height", "40")]);
        // The outline starts west of x = 0, the part east of it: different
        // chunks.
        let outline = WayInput {
            id: 1,
            tags: &b,
            ring: square(-50.0, 100.0, 100.0),
        };
        let part = WayInput {
            id: 2,
            tags: &p,
            ring: square(10.0, 110.0, 30.0),
        };
        let mut set = BuildingSet::new(&[outline], &[]);
        assert_eq!(set.drawn(SolidId::way(1)).len(), 1);
        let changed = set.update(&[], &[part], &[]);
        assert!(set.drawn(SolidId::way(1)).is_empty());
        assert_eq!(set.drawn(SolidId::way(2)).len(), 1);
        let (west, east) = (tile_at(-50.0, 100.0), tile_at(10.0, 110.0));
        assert_eq!(changed, [west, east].into_iter().collect());
        // The part retagged as something else: the outline is back.
        let shed = tags(&[("amenity", "shelter")]);
        let changed = set.update(
            &[SolidId::way(2)],
            &[WayInput {
                id: 2,
                tags: &shed,
                ring: square(10.0, 110.0, 30.0),
            }],
            &[],
        );
        assert_eq!(set.drawn(SolidId::way(1)).len(), 1);
        assert_eq!(changed, [west, east].into_iter().collect());
    }

    #[test]
    fn edits_patched_in_mesh_and_pick_as_a_full_rebuild_does() {
        let leak = |kv: &[(&str, &str)]| -> &'static Tags { Box::leak(Box::new(tags(kv))) };
        let b = leak(&[("building", "yes")]);
        let b2 = leak(&[
            ("building", "yes"),
            ("building:levels", "7"),
            ("roof:shape", "hipped"),
        ]);
        let p = leak(&[("building:part", "yes"), ("height", "40")]);
        let rel_b = leak(&[("building", "yes"), ("height", "20")]);
        let rel_p = leak(&[("building:part", "yes"), ("height", "25")]);
        // Ways 1..=40 on a grid across four chunks; way 100 an outline with
        // part 101 inside; relation 9 a courtyard building.
        let grid: Vec<(i64, Vec<[f64; 2]>)> = (0..40)
            .map(|k| {
                let (x, y) = ((k % 8) as f64 * 90.0 - 350.0, (k / 8) as f64 * 90.0 - 200.0);
                (k as i64 + 1, square(x, y, 30.0))
            })
            .collect();
        struct World {
            ways: Vec<(i64, &'static Tags, Vec<[f64; 2]>)>,
            rel: Option<(&'static Tags, Vec<Polygon>)>,
        }
        impl World {
            fn ways(&self) -> Vec<WayInput<'_>> {
                self.ways
                    .iter()
                    .map(|(id, t, ring)| WayInput {
                        id: *id,
                        tags: t,
                        ring: ring.clone(),
                    })
                    .collect()
            }
            fn rels(&self) -> Vec<RelationInput<'_>> {
                self.rel
                    .iter()
                    .map(|(t, polygons)| RelationInput {
                        id: 9,
                        tags: t,
                        polygons: polygons.clone(),
                    })
                    .collect()
            }
        }
        let courtyard = |x: f64| {
            vec![(
                square(x, 400.0, 100.0)[..4].to_vec(),
                vec![square(x + 30.0, 430.0, 40.0)[..4].to_vec()],
            )]
        };
        let mut world = World {
            ways: grid.iter().map(|(id, r)| (*id, b, r.clone())).collect(),
            rel: Some((rel_b, courtyard(-50.0))),
        };
        world.ways.push((100, b, square(700.0, 700.0, 200.0)));
        world.ways.push((101, p, square(750.0, 750.0, 50.0)));
        let mut set = BuildingSet::new(&world.ways(), &world.rels());
        let mut occ = Occluders::of_set(&set, 1.3);

        // Each edit: the ways it touches, and what it does to the world.
        type Edit = (Vec<i64>, Box<dyn Fn(&mut World)>);
        let set_way = |id: i64, t: &'static Tags, ring: Vec<[f64; 2]>| -> Box<dyn Fn(&mut World)> {
            Box::new(move |w: &mut World| {
                w.ways.retain(|(i, _, _)| *i != id);
                w.ways.push((id, t, ring.clone()));
            })
        };
        let moved_rel = courtyard(-150.0);
        let edits: Vec<Edit> = vec![
            // Retag one.
            (vec![5], set_way(5, b2, grid[4].1.clone())),
            // Move one across x = 0.
            (vec![4], set_way(4, b, square(20.0, -200.0, 30.0))),
            // Delete the part: the outline shows.
            (
                vec![101],
                Box::new(|w: &mut World| w.ways.retain(|(i, _, _)| *i != 101)),
            ),
            // A new part inside a grid building: it hides.
            (vec![200], set_way(200, p, square(-345.0, -195.0, 10.0))),
            // The relation becomes a part and moves.
            (
                vec![],
                Box::new(move |w: &mut World| w.rel = Some((rel_p, moved_rel.clone()))),
            ),
            // The new part moves out to open ground: the grid one shows.
            (vec![200], set_way(200, p, square(-900.0, 900.0, 10.0))),
            // The relation is deleted.
            (vec![], Box::new(|w: &mut World| w.rel = None)),
        ];
        for (k, (touched, edit)) in edits.into_iter().enumerate() {
            edit(&mut world);
            let ways: Vec<WayInput> = world
                .ways()
                .into_iter()
                .filter(|w| touched.contains(&w.id))
                .collect();
            let stale: Vec<SolidId> = touched
                .iter()
                .map(|&id| SolidId::way(id))
                .chain(set.relation_ids())
                .collect();
            let changed = set.update(&stale, &ways, &world.rels());
            occ.replace_tiles(&set, &changed, 1.3);
            // The edits do what they say.
            let outline_shown = !set.drawn(SolidId::way(100)).is_empty();
            let grid_one_shown = !set.drawn(SolidId::way(1)).is_empty();
            assert_eq!(outline_shown, k >= 2, "edit {k}: outline 100");
            assert_eq!(grid_one_shown, k != 3 && k != 4, "edit {k}: way 1");
            let full = BuildingSet::new(&world.ways(), &world.rels());
            assert_eq!(meshes(&set), meshes(&full), "edit {k}: meshes");
            // The same buildings are picked from above and from the side.
            let full_occ = Occluders::of_set(&full, 1.3);
            assert_eq!(occ.len(), full_occ.len(), "edit {k}: prisms");
            for i in 0..60 {
                for j in 0..60 {
                    let (x, y) = (i as f64 * 35.0 - 1000.0, j as f64 * 35.0 - 1000.0);
                    for dir in [[0.0, 0.0, -1.0], [0.3, -1.0, -0.4]] {
                        let at = [x, y, 300.0];
                        let ids = |o: &Occluders| o.pick(at, dir).map(|p| (p.id(), p.face));
                        assert_eq!(ids(&occ), ids(&full_occ), "edit {k}: pick at {x},{y}");
                    }
                    assert_eq!(occ.roof_at([x, y]), full_occ.roof_at([x, y]));
                }
            }
        }
    }

    #[test]
    fn a_pitched_roof_is_meshed_and_picked_as_roof_above_its_eaves() {
        let t = tags(&[
            ("building", "house"),
            ("height", "10"),
            ("roof:shape", "gabled"),
            ("roof:height", "4"),
        ]);
        let ways = [WayInput {
            id: 3,
            tags: &t,
            ring: vec![
                [0.0, 0.0],
                [20.0, 0.0],
                [20.0, 10.0],
                [0.0, 10.0],
                [0.0, 0.0],
            ],
        }];
        let out = solids(&ways);
        assert_eq!(out[0].shape.shape, RoofShape::Gabled);
        assert_eq!((out[0].wall_top_m(), out[0].top_m), (6.0, 10.0));
        let c = &mesh_chunks(&out, [0.0, 0.0], 1.0)[0];
        let top = c.vertices.iter().map(|v| v.pos[2]).fold(0.0f32, f32::max);
        assert_eq!(top, 10.0);
        let occ = Occluders::new(&out, 1.0);
        // From the east into the gable end: low, the wall; high, the roof.
        let wall = occ.pick([100.0, 5.0, 3.0], [-1.0, 0.0, -0.0001]).unwrap();
        assert_eq!(wall.face, Face::Wall(1));
        let roof = occ.pick([100.0, 5.0, 8.0], [-1.0, 0.0, -0.0001]).unwrap();
        assert_eq!((roof.way, roof.face), (3, Face::Roof));
        // From above onto a slope.
        let down = occ.pick([5.0, 2.0, 50.0], [0.0, 0.0, -1.0]).unwrap();
        assert_eq!((down.way, down.face), (3, Face::Roof));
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
