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
use crate::map3d::buildings::{self, Chunk, WayInput};
use crate::map3d::gpu::ViewUniform;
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
        let solids = buildings::solids(&inputs);
        let origin = match &self.derived.layer_bbox {
            Some(b) => [(b.min_x + b.max_x) * 0.5, (b.min_y + b.max_y) * 0.5],
            None => [0.0, 0.0],
        };
        let lat = mercator_to_lat_lon(Mercator::new(origin[0], origin[1])).lat;
        let merc_per_m = 1.0 / lat.to_radians().cos().max(0.01);
        let chunks = buildings::mesh_chunks(&solids, origin, merc_per_m);
        state.occluders = buildings::Occluders::new(&solids, merc_per_m);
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
        let keys: Vec<u64> = state
            .chunks
            .iter()
            .filter(|c| {
                buildings::chunk_visible(&c.chunk, &proj, &camera, zoom, state.merc_per_m, (w, h))
            })
            .map(|c| c.key)
            .collect();
        if keys.is_empty() {
            state.release(window);
            return;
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
