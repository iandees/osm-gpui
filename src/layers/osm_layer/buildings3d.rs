//! The tilted map's extruded buildings for one OSM layer: meshes built from
//! the layer's buildings and parts once per data revision and kept on the
//! GPU, then each frame the chunks in view drawn into one picture painted
//! over the layer's ground features.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;
use std::time::Instant;

use gpui::{Bounds, Corners, Pixels, RenderImage, Window};

use super::OsmLayer;
use crate::coordinates::{mercator_to_lat_lon, Mercator};
use crate::map3d::buildings::{self, Chunk, RelationInput, SolidId, WayInput};
use crate::map3d::edit::Heights;
use crate::map3d::gpu::ViewUniform;
use crate::selection::FeatureKind;
use crate::viewport::Viewport;

/// Buildings are not drawn below this zoom at the view centre.
const MIN_ZOOM: f64 = 14.0;

/// What decides, on the tilted map, whether a marker standing on the
/// ground is drawn: the zoom its spot is effectively drawn at (far ground is
/// drawn smaller, so it gets the rules of a lower zoom), and whether a
/// building stands in front of it. Flat, every point has the view's zoom and
/// nothing is hidden.
pub(super) struct GroundCull<'a> {
    zoom: f64,
    proj: Option<crate::coordinates::MercatorProjector>,
    eye: (f64, f64, f64),
    buildings: Option<std::sync::MutexGuard<'a, Buildings3d>>,
}

impl GroundCull<'_> {
    /// The zoom the ground at Mercator (`mx`, `my`) is drawn at.
    #[inline]
    pub(super) fn zoom_at(&self, mx: f64, my: f64) -> f64 {
        match &self.proj {
            None => self.zoom,
            Some(p) => self.zoom + p.scale_at(mx, my).log2(),
        }
    }

    /// How high (Mercator meters) a point marker at (`mx`, `my`) stands: on
    /// the roof of the building it is in, so a shop inside a building shows
    /// on top of it rather than painted on its walls; 0 elsewhere, and flat.
    #[inline]
    pub(super) fn lift(&self, mx: f64, my: f64) -> f64 {
        self.buildings
            .as_ref()
            .and_then(|b| b.occluders.roof_at([mx, my]))
            .unwrap_or(0.0)
    }

    /// Whether a building hides the point `z` Mercator meters above
    /// (`mx`, `my`).
    #[inline]
    pub(super) fn occluded(&self, mx: f64, my: f64, z: f64) -> bool {
        self.buildings
            .as_ref()
            .is_some_and(|b| b.occluders.hides([mx, my], z, self.eye))
    }
}

/// How a highlighted building is tinted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Tint {
    Selected,
    Hovered,
}

impl Tint {
    /// The colour mixed in, and how much of it.
    fn mix(self) -> ([f32; 3], f32) {
        // The selection blue of the 2D highlight.
        let blue = [0.231, 0.510, 0.965];
        match self {
            Tint::Selected => (blue, 0.55),
            Tint::Hovered => (blue, 0.3),
        }
    }

    fn apply(self, c: [f32; 4]) -> [f32; 4] {
        let (m, k) = self.mix();
        [
            c[0] + (m[0] - c[0]) * k,
            c[1] + (m[1] - c[1]) * k,
            c[2] + (m[2] - c[2]) * k,
            c[3],
        ]
    }
}

/// How a part being dragged is drawn instead of as tagged: its heights and,
/// when its footprint is being reshaped, its new outline (a closed ring of
/// Mercator points). A multipolygon's rings are reshaped by `moves`
/// instead: each corner found at a `from` point is drawn at its `to`
/// point, in whichever ring (outer or courtyard) and polygon it is.
#[derive(Debug, Clone, PartialEq)]
pub struct BuildingPreview {
    pub way: SolidId,
    pub heights: Heights,
    pub ring: Option<Vec<[f64; 2]>>,
    pub moves: Vec<([f64; 2], [f64; 2])>,
}

impl BuildingPreview {
    fn hash_into(&self, h: &mut DefaultHasher) {
        (
            self.way.id,
            self.way.relation,
            self.heights.min.to_bits(),
            self.heights.top.to_bits(),
        )
            .hash(h);
        if let Some(ring) = &self.ring {
            for p in ring {
                (p[0].to_bits(), p[1].to_bits()).hash(h);
            }
        }
        for (from, to) in &self.moves {
            (from[0].to_bits(), from[1].to_bits()).hash(h);
            (to[0].to_bits(), to[1].to_bits()).hash(h);
        }
    }

    /// `ring` with the corners `moves` names moved.
    fn moved(&self, ring: &mut [[f64; 2]]) {
        // Corners match to well under a millimetre (the solid's points and
        // the drag's may be projected from lat/lon a little differently).
        const NEAR: f64 = 1e-4;
        for p in ring.iter_mut() {
            if let Some((_, to)) = self
                .moves
                .iter()
                .find(|(from, _)| (from[0] - p[0]).abs() < NEAR && (from[1] - p[1]).abs() < NEAR)
            {
                *p = *to;
            }
        }
    }
}

/// A part being dragged: drawn as `shape` says (in the highlight mesh)
/// while its chunk is swapped for one meshed without it.
struct Preview {
    shape: BuildingPreview,
    /// The chunk key replaced, and the key of its stand-in.
    swap: Option<(u64, u64)>,
}

/// A chunk on the GPU: its key there and its extent (its vertices are
/// dropped once uploaded).
struct GpuChunk {
    key: u64,
    chunk: Chunk,
}

#[derive(Default)]
pub(super) struct Buildings3d {
    /// The layer revision the meshes were built for (`None`: never built).
    revision: Option<u64>,
    origin: [f64; 2],
    merc_per_m: f64,
    chunks: Vec<GpuChunk>,
    /// The same buildings as prisms, for hiding markers behind them.
    occluders: buildings::Occluders,
    /// The solids the meshes were built from, for re-meshing the
    /// highlighted ones.
    solids: Vec<buildings::Solid>,
    /// The highlighted solids' ways (selected, hovered) and the key of
    /// their tinted mesh on the GPU (0: none).
    highlight: Vec<(SolidId, Tint)>,
    highlight_key: u64,
    /// The shape the highlight mesh was built with for a part being
    /// dragged, if any.
    highlight_preview: Option<BuildingPreview>,
    /// A part being dragged to new heights (see `set_building_preview`).
    preview: Option<Preview>,
    /// The chunks drawn last frame: only their buildings can be picked.
    drawn: std::collections::HashSet<crate::tiles::TileCoord>,
    /// The last picture and the key of what it shows.
    picture_key: u64,
    picture: Option<Arc<RenderImage>>,
    /// Pictures replaced last frame, freed one frame later.
    retired: Vec<Arc<RenderImage>>,
}

impl Buildings3d {
    /// Free the pictures (the view went flat or the layer has no buildings).
    fn release(&mut self, window: &mut Window) {
        let mut old = std::mem::take(&mut self.retired);
        old.extend(self.picture.take());
        self.picture_key = 0;
        self.drawn.clear();
        for image in old {
            let _ = window.drop_image(image);
        }
    }
}

impl OsmLayer {
    /// Mesh the layer's buildings for its current revision and put the
    /// chunks on the GPU, replacing the last revision's.
    fn rebuild_buildings_3d(&self, state: &mut Buildings3d) {
        let start = Instant::now();
        let revision = self.store.revision;
        let old_keys: Vec<u64> = state.chunks.drain(..).map(|c| c.key).collect();
        state.revision = Some(revision);
        let Some(data) = self.store.osm_data.as_ref() else {
            crate::map3d::with_renderer(|r| old_keys.iter().for_each(|k| r.remove_mesh(*k)));
            return;
        };
        let mut inputs: Vec<WayInput> = Vec::new();
        for (i, id) in self.derived.way_ids.iter().enumerate() {
            if self.way_hidden_at(i) {
                continue;
            }
            let Some(way) = data.ways.get(id) else {
                continue;
            };
            let tags = &way.tags;
            let building = tags.get("building").is_some_and(|v| v != "no")
                || tags.get("building:part").is_some_and(|v| v != "no");
            if !building {
                continue;
            }
            let Some(geom) = self.derived.way_vertices.get(i) else {
                continue;
            };
            inputs.push(WayInput {
                id: id.0,
                tags,
                ring: geom.verts.iter().map(|&(_, x, y)| [x, y]).collect(),
            });
        }
        // Multipolygon buildings and parts, as the multipolygon cache
        // assembled them (outer rings with their courtyards).
        let relations: Vec<RelationInput> = self
            .derived
            .mp
            .entries
            .iter()
            .filter(|(_, e)| e.tagged)
            .filter(|(_, e)| {
                e.tags.get("building").is_some_and(|v| v != "no")
                    || e.tags.get("building:part").is_some_and(|v| v != "no")
            })
            .map(|(id, e)| RelationInput {
                id: id.0,
                tags: &e.tags,
                polygons: e
                    .polygons
                    .iter()
                    .map(|p| {
                        let ring = |k: usize| -> Vec<[f64; 2]> {
                            p.ring(k).iter().map(|&(_, x, y)| [x, y]).collect()
                        };
                        (ring(0), (1..p.ring_count()).map(ring).collect())
                    })
                    .collect(),
            })
            .collect();
        let solids = buildings::solids_with(&inputs, &relations);
        let origin = match &self.derived.layer_bbox {
            Some(b) => [(b.min_x + b.max_x) * 0.5, (b.min_y + b.max_y) * 0.5],
            None => [0.0, 0.0],
        };
        let lat = mercator_to_lat_lon(Mercator::new(origin[0], origin[1])).lat;
        let merc_per_m = 1.0 / lat.to_radians().cos().max(0.01);
        let chunks = buildings::mesh_chunks(&solids, origin, merc_per_m);
        state.occluders = buildings::Occluders::new(&solids, merc_per_m);
        // The highlight mesh is of the old solids: build it again.
        let old_highlight = std::mem::take(&mut state.highlight_key);
        state.highlight.clear();
        if old_highlight != 0 {
            crate::map3d::with_renderer(|r| r.remove_mesh(old_highlight));
        }
        // A drag preview was of the old meshes; its owner sets it again.
        if let Some(Preview {
            swap: Some((_, temp)),
            ..
        }) = state.preview.take()
        {
            crate::map3d::with_renderer(|r| r.remove_mesh(temp));
        }
        state.origin = origin;
        state.merc_per_m = merc_per_m;
        state.picture_key = 0;
        let layer = self.id;
        crate::map3d::with_renderer(|r| {
            for k in &old_keys {
                r.remove_mesh(*k);
            }
            for mut chunk in chunks {
                let mut h = DefaultHasher::new();
                (layer, revision, chunk.tile).hash(&mut h);
                let key = h.finish();
                r.upload_mesh(key, &chunk.vertices, &chunk.indices);
                chunk.vertices = Vec::new();
                chunk.indices = Vec::new();
                state.chunks.push(GpuChunk { key, chunk });
            }
        });
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        crate::map3d::record_times(|t| {
            t.buildings_mesh_ms = ms;
            t.buildings = solids.len();
        });
        state.solids = solids;
    }

    /// The building ways to tint and how: the selected ones, then the one
    /// under the pointer.
    fn building_highlight(&self) -> Vec<(SolidId, Tint)> {
        let mut out: Vec<(SolidId, Tint)> = self
            .view
            .highlight
            .iter()
            .filter(|f| f.layer_id == self.id)
            .filter_map(|f| match f.kind {
                FeatureKind::Way => Some(SolidId::way(f.id)),
                FeatureKind::Relation => Some(SolidId {
                    id: f.id,
                    relation: true,
                }),
                FeatureKind::Node => None,
            })
            .map(|id| (id, Tint::Selected))
            .collect();
        if let Some(w) = self.view.hovered_way {
            if !out.iter().any(|&(id, _)| id == w) {
                out.push((w, Tint::Hovered));
            }
        }
        out
    }

    /// Put the tinted mesh of the `want` solids on the GPU, if it is not
    /// there already. Drawn after the chunks with the same depth, it covers
    /// those solids' own faces exactly.
    fn update_highlight_mesh(&self, state: &mut Buildings3d, mut want: Vec<(SolidId, Tint)>) {
        let preview = state.preview.as_ref().map(|p| p.shape.clone());
        // A part being dragged is drawn from the highlight mesh (its chunk
        // is swapped for one without it), so it is in there, selected.
        if let Some(p) = &preview {
            if !want.iter().any(|&(w, _)| w == p.way) {
                want.push((p.way, Tint::Selected));
            }
        }
        if want == state.highlight
            && preview == state.highlight_preview
            && (want.is_empty() || state.highlight_key != 0)
        {
            return;
        }
        let mut tinted: Vec<buildings::Solid> = Vec::new();
        for &(way, tint) in &want {
            for s in state.solids.iter().filter(|s| s.id() == way) {
                let mut s = s.clone();
                s.wall = tint.apply(s.wall);
                s.roof = tint.apply(s.roof);
                if let Some(p) = preview.as_ref().filter(|p| p.way == way) {
                    s.min_m = p.heights.min;
                    s.top_m = p.heights.top;
                    if let Some(ring) = &p.ring {
                        // Solids keep open rings.
                        let mut ring = ring.clone();
                        if ring.len() > 1 && ring.first() == ring.last() {
                            ring.pop();
                        }
                        s.ring = ring;
                    }
                    if !p.moves.is_empty() {
                        p.moved(&mut s.ring);
                        for h in &mut s.holes {
                            p.moved(h);
                        }
                    }
                }
                tinted.push(s);
            }
        }
        state.highlight_preview = preview.clone();
        let mut vertices = Vec::new();
        let mut indices = Vec::new();
        for c in buildings::mesh_chunks(&tinted, state.origin, state.merc_per_m) {
            let base = vertices.len() as u32;
            vertices.extend(c.vertices);
            indices.extend(c.indices.iter().map(|i| i + base));
        }
        let old = state.highlight_key;
        let key = if indices.is_empty() {
            0
        } else {
            let mut h = DefaultHasher::new();
            (self.id, "highlight", self.store.revision, &want).hash(&mut h);
            if let Some(p) = &preview {
                p.hash_into(&mut h);
            }
            h.finish()
        };
        crate::map3d::with_renderer(|r| {
            if old != 0 {
                r.remove_mesh(old);
            }
            if key != 0 {
                r.upload_mesh(key, &vertices, &indices);
            }
        });
        state.highlight = want;
        state.highlight_key = key;
    }

    /// The heights a building way is drawn with on the tilted map (its
    /// solid as last meshed), if it is drawn as one.
    pub fn building_heights(&self, way: SolidId) -> Option<Heights> {
        let state = self
            .render
            .buildings3d
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        state
            .solids
            .iter()
            .find(|s| s.id() == way)
            .map(|s| Heights {
                min: s.min_m,
                top: s.top_m,
            })
    }

    /// The solids drawn for a building way or relation (one per polygon),
    /// as last meshed.
    pub fn building_solids(&self, way: SolidId) -> Vec<buildings::Solid> {
        let state = self
            .render
            .buildings3d
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        state
            .solids
            .iter()
            .filter(|s| s.id() == way)
            .cloned()
            .collect()
    }

    /// Other buildings' tops and bottoms near Mercator (`mx`, `my`), within
    /// `reach` Mercator meters, for a height drag to snap to.
    pub fn building_heights_near(&self, way: SolidId, mx: f64, my: f64, reach: f64) -> Vec<f64> {
        let state = self
            .render
            .buildings3d
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        state
            .solids
            .iter()
            .filter(|s| s.id() != way)
            .filter(|s| {
                s.ring
                    .iter()
                    .any(|p| (p[0] - mx).abs() < reach && (p[1] - my).abs() < reach)
            })
            .flat_map(|s| [s.min_m, s.top_m])
            .filter(|h| *h > 0.0)
            .collect()
    }

    /// Mercator meters per real metre where the buildings are drawn.
    pub fn building_merc_per_m(&self) -> f64 {
        self.render
            .buildings3d
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .merc_per_m
    }

    /// Draw a building way as `preview` says instead of as tagged, for a
    /// drag in progress; `None` ends the preview. Nothing is edited.
    pub fn set_building_preview(&self, preview: Option<BuildingPreview>) {
        let mut state = self
            .render
            .buildings3d
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Some(shape) = preview else {
            if let Some(Preview {
                swap: Some((_, temp)),
                ..
            }) = state.preview.take()
            {
                crate::map3d::with_renderer(|r| r.remove_mesh(temp));
            }
            return;
        };
        let way = shape.way;
        if let Some(p) = state.preview.as_mut().filter(|p| p.shape.way == way) {
            p.shape = shape;
            return;
        }
        // A new part: swap its chunk for one meshed without it.
        if let Some(Preview {
            swap: Some((_, temp)),
            ..
        }) = state.preview.take()
        {
            crate::map3d::with_renderer(|r| r.remove_mesh(temp));
        }
        let swap = state
            .solids
            .iter()
            .find(|s| s.id() == way)
            .map(buildings::chunk_tile)
            .and_then(|tile| {
                let orig = state.chunks.iter().find(|c| c.chunk.tile == tile)?.key;
                let others: Vec<buildings::Solid> = state
                    .solids
                    .iter()
                    .filter(|s| s.id() != way && buildings::chunk_tile(s) == tile)
                    .cloned()
                    .collect();
                let mut vertices = Vec::new();
                let mut indices = Vec::new();
                for c in buildings::mesh_chunks(&others, state.origin, state.merc_per_m) {
                    let base = vertices.len() as u32;
                    vertices.extend(c.vertices);
                    indices.extend(c.indices.iter().map(|i| i + base));
                }
                let mut h = DefaultHasher::new();
                (self.id, "preview-swap", self.store.revision, way).hash(&mut h);
                let temp = h.finish();
                crate::map3d::with_renderer(|r| r.upload_mesh(temp, &vertices, &indices));
                Some((orig, temp))
            });
        state.preview = Some(Preview { shape, swap });
    }

    /// `hits` (ground hit candidates at `pt`) as the tilted map shows them:
    /// when a building stands under the pointer, it is what was hit, and the
    /// ways and areas on the ground behind it are out of reach. Markers are
    /// drawn over the buildings and stay hittable.
    pub(super) fn with_building_in_front(
        &self,
        viewport: &Viewport,
        pt: gpui::Point<Pixels>,
        hits: Vec<crate::selection::HitCandidate>,
    ) -> Vec<crate::selection::HitCandidate> {
        let Some(pick) = self.pick_building(viewport, pt) else {
            return hits;
        };
        let mut out: Vec<_> = hits
            .into_iter()
            .filter(|h| h.kind == FeatureKind::Node)
            .collect();
        let kind = if pick.relation {
            FeatureKind::Relation
        } else {
            FeatureKind::Way
        };
        out.push(crate::selection::HitCandidate {
            feature: crate::selection::FeatureRef {
                layer_id: self.id,
                kind,
                id: pick.way,
            },
            kind,
            dist_px: 0.0,
        });
        out
    }

    /// The building face under the view-relative screen point `pt`, when
    /// the view is tilted and buildings are drawn.
    pub fn pick_building(
        &self,
        viewport: &Viewport,
        pt: gpui::Point<Pixels>,
    ) -> Option<buildings::Pick> {
        if !viewport.is_perspective() || viewport.zoom_level() < MIN_ZOOM {
            return None;
        }
        let state = self
            .render
            .buildings3d
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if state.revision != Some(self.store.revision) {
            return None;
        }
        let (origin, dir) = viewport.projector().ray(f32::from(pt.x), f32::from(pt.y));
        // Only what is drawn: hidden ways are never meshed, and chunks too
        // far away for their zoom are skipped.
        state
            .occluders
            .pick_in(origin, dir, |tile| state.drawn.contains(&tile))
    }

    /// How high node `id` at (`mx`, `my`) is drawn (see
    /// [`GroundCull::lift`]): only a standalone point is lifted; a vertex of
    /// a way (an entrance on a wall, a crossing) stays on the ground with
    /// its way.
    pub(super) fn marker_height(
        &self,
        cull: &GroundCull<'_>,
        id: crate::ids::NodeId,
        mx: f64,
        my: f64,
    ) -> f64 {
        if cull.buildings.is_none() || self.derived.node_to_ways.in_any_way(id) {
            return 0.0;
        }
        cull.lift(mx, my)
    }

    /// Screen position (view-relative) of a marker `z` Mercator meters
    /// above (`mx`, `my`).
    pub(super) fn marker_screen(
        viewport: &Viewport,
        mx: f64,
        my: f64,
        z: f64,
    ) -> gpui::Point<Pixels> {
        if z > 0.0 && viewport.is_perspective() {
            let (x, y) = viewport.projector().to_screen_3d(mx, my, z);
            if x.is_finite() && y.is_finite() {
                return gpui::point(gpui::px(x), gpui::px(y));
            }
        }
        viewport.mercator_to_screen(Mercator::new(mx, my))
    }

    /// How markers on the ground are culled in this view (see
    /// [`GroundCull`]). Call after `paint_buildings_3d`, which builds the
    /// buildings it tests against.
    pub(super) fn ground_cull(&self, viewport: &Viewport) -> GroundCull<'_> {
        let zoom = viewport.zoom_level();
        if !viewport.is_perspective() {
            return GroundCull {
                zoom,
                proj: None,
                eye: (0.0, 0.0, 0.0),
                buildings: None,
            };
        }
        let proj = viewport.projector();
        let buildings = (zoom >= MIN_ZOOM).then(|| {
            self.render
                .buildings3d
                .lock()
                .unwrap_or_else(|e| e.into_inner())
        });
        GroundCull {
            zoom,
            proj: Some(proj),
            eye: proj.eye(),
            buildings,
        }
    }

    /// Draw the layer's buildings standing on the ground, when the view is
    /// tilted (flat, the map draws them as areas as before).
    pub(super) fn paint_buildings_3d(
        &self,
        viewport: &Viewport,
        bounds: Bounds<Pixels>,
        window: &mut Window,
    ) {
        let _scope =
            crate::frame_stats::Scoped::new("map3d.buildings", crate::frame_stats::start());
        let mut state = self
            .render
            .buildings3d
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !viewport.is_perspective() || viewport.zoom_level() < MIN_ZOOM {
            state.release(window);
            return;
        }
        for old in state.retired.drain(..) {
            let _ = window.drop_image(old);
        }
        if state.revision != Some(self.store.revision) {
            self.rebuild_buildings_3d(&mut state);
        }

        let proj = viewport.projector();
        let camera = proj.camera();
        let size = viewport.transform.screen_size;
        let (w, h) = (f64::from(size.width), f64::from(size.height));
        let zoom = viewport.zoom_level();
        let visible: Vec<(u64, crate::tiles::TileCoord)> = state
            .chunks
            .iter()
            .filter(|c| {
                buildings::chunk_visible(&c.chunk, &proj, &camera, zoom, state.merc_per_m, (w, h))
            })
            .map(|c| (c.key, c.chunk.tile))
            .collect();
        state.drawn = visible.iter().map(|&(_, t)| t).collect();
        let mut keys: Vec<u64> = visible.into_iter().map(|(k, _)| k).collect();
        if keys.is_empty() {
            state.release(window);
            return;
        }
        // A part being dragged: its chunk without it.
        if let Some((orig, temp)) = state.preview.as_ref().and_then(|p| p.swap) {
            for k in keys.iter_mut().filter(|k| **k == orig) {
                *k = temp;
            }
        }
        // Selected and hovered buildings, tinted, over their own faces.
        self.update_highlight_mesh(&mut state, self.building_highlight());
        if state.highlight_key != 0 {
            keys.push(state.highlight_key);
        }

        let scale = window.scale_factor();
        let (w_dev, h_dev) = (
            (w as f32 * scale).round().max(1.0) as u32,
            (h as f32 * scale).round().max(1.0) as u32,
        );
        let (cx, cy) = proj.center();
        let (ppm, _) = proj.pixels_per_meter();
        let mut hasher = DefaultHasher::new();
        (w_dev, h_dev, cx.to_bits(), cy.to_bits(), ppm.to_bits()).hash(&mut hasher);
        (viewport.pitch().to_bits(), viewport.bearing().to_bits()).hash(&mut hasher);
        keys.hash(&mut hasher);
        let key = hasher.finish();
        if key != state.picture_key || state.picture.is_none() {
            let view = ViewUniform::new(
                camera,
                ppm,
                f64::from(scale),
                w_dev,
                h_dev,
                (state.origin[0] - cx, state.origin[1] - cy),
            );
            let frame = crate::map3d::with_renderer(|r| r.render_meshes(view, w_dev, h_dev, &keys));
            if let Some(Ok(frame)) = frame {
                let (gpu_ms, readback_ms) = (frame.gpu_ms, frame.readback_ms);
                crate::map3d::record_times(|t| {
                    t.buildings_gpu_ms = gpu_ms;
                    t.buildings_readback_ms = readback_ms;
                    t.width = w_dev;
                    t.height = h_dev;
                });
                if let Some(image) = crate::map3d::frame_image(frame) {
                    if let Some(old) = state.picture.replace(image) {
                        state.retired.push(old);
                    }
                    state.picture_key = key;
                }
            }
        }
        if let Some(image) = state.picture.clone() {
            let _ = window.paint_image(bounds, Corners::default(), image, 0, false);
        }
    }
}
