use crate::coordinates::Mercator;
use gpui::*;
use gpui_component::ActiveTheme;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::coordinates::MAX_MAP_ZOOM;
use crate::download_bounds::MercRect;
use crate::imagery::AttributionInfo;
use crate::imagery_offset::{offset_to_mercator, ImageryOffset};
use crate::layers::{ImageryLayer, LayerId, LayerKind, MapLayer};
use crate::tile_cache::TileCache;
use crate::tiles::{tiles_covering_placed, url_from_template, PlacedTile, TileCoord};
use crate::viewport::Viewport;

/// The built-in OpenStreetMap Carto tile URL template.
pub const OSM_CARTO_TEMPLATE: &str = "https://tile.openstreetmap.org/{z}/{x}/{y}.png";

/// Attribution text required for the built-in OSM Carto layer, which is not in the ELI index.
pub const OSM_CARTO_ATTRIBUTION: &str = "© OpenStreetMap contributors";

/// The imagery id under which the built-in OSM Carto layer's offset is kept.
pub const OSM_CARTO_IMAGERY_ID: &str = "osm-carto";

/// Link target for the built-in OpenStreetMap Carto attribution.
pub const OSM_CARTO_ATTRIBUTION_URL: &str = "https://www.openstreetmap.org/copyright";

/// Layer for rendering raster map tiles
pub struct TileLayer {
    id: LayerId,
    name: String,
    url_template: String,
    source_key: String,
    visible: bool,
    tile_cache: Arc<Mutex<TileCache>>,
    min_zoom: Option<u32>,
    max_zoom: Option<u32>,
    attribution: Option<AttributionInfo>,
    /// Stable key of the imagery source, under which offsets are remembered.
    imagery_id: String,
    /// How far the imagery is painted from where its tiles say it is.
    offset: ImageryOffset,
    /// Width of the source's tile images in pixels. A 512 tile is a
    /// high-resolution image of the same grid cell a 256 tile covers, so on
    /// a Hi-DPI display it is already sharp at the normal zoom.
    tile_size: u32,
    /// Which tiles are fading in (see `TileFade`).
    fade: Mutex<TileFade>,
    /// The tilted view's last GPU-drawn picture (see `render_tilted`).
    tilted: Mutex<TiltedPicture>,
}

/// The last picture of a tilted view's tiles, and the key of what it shows:
/// an unchanged view reuses it instead of drawing again.
#[derive(Default)]
struct TiltedPicture {
    key: u64,
    image: Option<Arc<RenderImage>>,
    /// Pictures replaced last frame, freed from the window's sprite atlas
    /// once the frame that showed them is gone.
    retired: Vec<Arc<RenderImage>>,
}

/// How long a freshly loaded tile takes to fade from transparent to opaque.
pub const TILE_FADE: Duration = Duration::from_millis(160);

/// Tracks tiles that were not ready when first drawn so that they fade in
/// when their image arrives. A tile that is ready the first time it is seen
/// (already loaded for an earlier frame) is opaque at once.
#[derive(Default)]
struct TileFade {
    /// Tiles seen while still loading.
    pending: HashSet<String>,
    /// When each such tile became ready.
    born: HashMap<String, Instant>,
}

impl TileFade {
    /// Opacity of tile `url` at `now`. `ready` is whether its image is loaded.
    fn alpha(&mut self, url: &str, ready: bool, now: Instant) -> f32 {
        if !ready {
            self.pending.insert(url.to_string());
            return 0.0;
        }
        if self.pending.remove(url) {
            self.born.insert(url.to_string(), now);
        }
        match self.born.get(url) {
            None => 1.0,
            Some(&b) => {
                let a = (now.saturating_duration_since(b).as_secs_f32() / TILE_FADE.as_secs_f32())
                    .clamp(0.0, 1.0);
                if a >= 1.0 {
                    self.born.remove(url);
                }
                a
            }
        }
    }

    /// Forget tiles that are no longer wanted.
    fn retain(&mut self, keep: &HashSet<String>) {
        self.pending.retain(|u| keep.contains(u));
        self.born.retain(|u, _| keep.contains(u));
    }
}

/// Whether a tile needs another animation frame: it is loaded and part-way
/// through its fade-in. A tile that is still loading, or never will (it
/// failed, or the server has none), sits at alpha 0 with nothing to animate;
/// asking for frames for it would redraw the whole window as fast as it can,
/// for as long as the tile stays unloaded. Its arrival redraws the window.
fn needs_animation_frame(ready: bool, alpha: f32) -> bool {
    ready && alpha < 1.0
}

/// Whether the parent tile is drawn behind a tile of opacity `alpha`. It stays
/// until the tile has fully faded in, so it shows through the fade instead of
/// the bare placeholder background.
fn shows_parent_fallback(alpha: f32) -> bool {
    alpha < 1.0
}

/// Standard XYZ raster tile width in pixels.
pub const STANDARD_TILE_SIZE: u32 = 256;

impl TileLayer {
    pub fn new(id: LayerId, tile_cache: Arc<Mutex<TileCache>>) -> Self {
        Self::new_with_template(
            id,
            "OpenStreetMap Carto".to_string(),
            OSM_CARTO_TEMPLATE.to_string(),
            tile_cache,
        )
        .with_attribution(Some(AttributionInfo {
            text: OSM_CARTO_ATTRIBUTION.to_string(),
            url: Some(OSM_CARTO_ATTRIBUTION_URL.to_string()),
        }))
        .with_imagery_id(OSM_CARTO_IMAGERY_ID)
    }

    pub fn new_with_name(id: LayerId, name: String, tile_cache: Arc<Mutex<TileCache>>) -> Self {
        Self::new_with_template(id, name, OSM_CARTO_TEMPLATE.to_string(), tile_cache)
    }

    pub fn new_with_template(
        id: LayerId,
        name: String,
        url_template: String,
        tile_cache: Arc<Mutex<TileCache>>,
    ) -> Self {
        let source_key = crate::tile_cache::source_key_for_template(&url_template);
        let imagery_id = format!("custom:{url_template}");
        Self {
            id,
            name,
            url_template,
            source_key,
            visible: true,
            tile_cache,
            min_zoom: None,
            max_zoom: None,
            attribution: None,
            imagery_id,
            offset: ImageryOffset::ZERO,
            tile_size: STANDARD_TILE_SIZE,
            fade: Mutex::new(TileFade::default()),
            tilted: Mutex::new(TiltedPicture::default()),
        }
    }

    /// `render_elements` for a tilted or turned view: the tiles chosen by
    /// [`crate::map3d::tiles::select`] drawn in perspective on the GPU, as one
    /// picture the size of the map. A tile still loading shows its nearest
    /// loaded ancestor.
    fn render_tilted(
        &self,
        viewport: &Viewport,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<AnyElement> {
        use std::hash::{Hash, Hasher};
        let _scope = crate::frame_stats::Scoped::new("map3d.tiles", crate::frame_stats::start());
        let scale = window.scale_factor();
        let Some(tile_zoom) = self.render_tile_zoom(viewport.zoom_level(), scale) else {
            return Vec::new();
        };
        let min_z = self.min_zoom.unwrap_or(0);
        let max_z = self.max_zoom.unwrap_or(GLOBAL_MAX_TILE_ZOOM).max(min_z);
        let offset = self.mercator_offset(viewport);
        let coords = crate::map3d::tiles::select(viewport, tile_zoom, min_z, max_z, offset);

        let wanted = wanted_urls(&self.url_template, &coords);
        for key in crate::tile_cache::set_wanted_tiles(&self.source_key, wanted) {
            cx.remove_asset::<crate::tile_cache::TileAsset>(&key);
        }
        for (key, image) in crate::tile_cache::take_unwanted_loaded_tiles() {
            cx.remove_asset::<crate::tile_cache::TileAsset>(&key);
            let _ = window.drop_image(image);
        }

        // Each tile's picture: its own, or a loaded ancestor's corner of it.
        let mut images: Vec<(TileCoord, String, Arc<RenderImage>, [f32; 4])> = Vec::new();
        for &coord in &coords {
            let mut at = coord;
            for _ in 0..=4 {
                let url = url_from_template(&self.url_template, &at);
                let key = crate::tile_cache::TileAssetKey {
                    url: url.clone(),
                    source_key: self.source_key.clone(),
                };
                if let Some(Ok(image)) = window.use_asset::<crate::tile_cache::TileAsset>(&key, cx)
                {
                    let levels = coord.z - at.z;
                    let n = (1u32 << levels) as f32;
                    let (qx, qy) = (
                        (coord.x - (at.x << levels)) as f32,
                        (coord.y - (at.y << levels)) as f32,
                    );
                    images.push((
                        coord,
                        url,
                        image,
                        [qx / n, qy / n, (qx + 1.0) / n, (qy + 1.0) / n],
                    ));
                    break;
                }
                match at.parent() {
                    Some(p) => at = p,
                    None => break,
                }
            }
        }

        let size = viewport.transform.screen_size;
        let (w_dev, h_dev) = (
            (f32::from(size.width) * scale).round().max(1.0) as u32,
            (f32::from(size.height) * scale).round().max(1.0) as u32,
        );
        let proj = viewport.projector();
        let (cx_m, cy_m) = proj.center();
        let (ppm, _) = proj.pixels_per_meter();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (w_dev, h_dev, cx_m.to_bits(), cy_m.to_bits(), ppm.to_bits()).hash(&mut hasher);
        (viewport.pitch().to_bits(), viewport.bearing().to_bits()).hash(&mut hasher);
        for (coord, url, _, uv) in &images {
            (coord, url, uv.map(f32::to_bits)).hash(&mut hasher);
        }
        let key = hasher.finish();

        let mut pic = self.tilted.lock().unwrap_or_else(|e| e.into_inner());
        for old in pic.retired.drain(..) {
            let _ = window.drop_image(old);
        }
        if pic.key != key || pic.image.is_none() {
            let placeholder = cx.theme().muted.to_rgb();
            let quads: Vec<crate::map3d::gpu::TileQuad> = images
                .iter()
                .filter_map(|(coord, url, image, uv)| {
                    let bgra = image.as_bytes(0)?;
                    let s = image.size(0);
                    let r = coord.mercator_bounds();
                    let mut h = std::collections::hash_map::DefaultHasher::new();
                    url.hash(&mut h);
                    Some(crate::map3d::gpu::TileQuad {
                        key: h.finish(),
                        bgra,
                        size: (s.width.0 as u32, s.height.0 as u32),
                        rect: [
                            r.min_x + offset.x - cx_m,
                            r.min_y + offset.y - cy_m,
                            r.max_x + offset.x - cx_m,
                            r.max_y + offset.y - cy_m,
                        ],
                        uv: *uv,
                    })
                })
                .collect();
            let view = crate::map3d::gpu::ViewUniform::new(
                proj.camera(),
                ppm,
                f64::from(scale),
                w_dev,
                h_dev,
                (0.0, 0.0),
            );
            let clear = [
                f64::from(placeholder.r),
                f64::from(placeholder.g),
                f64::from(placeholder.b),
                1.0,
            ];
            let frame =
                crate::map3d::with_renderer(|r| r.render_tiles(view, w_dev, h_dev, clear, &quads));
            if let Some(Ok(frame)) = frame {
                let (gpu_ms, readback_ms) = (frame.gpu_ms, frame.readback_ms);
                crate::map3d::record_times(|t| {
                    t.tiles_gpu_ms = gpu_ms;
                    t.tiles_readback_ms = readback_ms;
                    t.tiles = quads.len();
                    t.width = w_dev;
                    t.height = h_dev;
                });
                if let Some(image) = crate::map3d::frame_image(frame) {
                    if let Some(old) = pic.image.replace(image) {
                        pic.retired.push(old);
                    }
                    pic.key = key;
                }
            }
        }
        let Some(image) = pic.image.clone() else {
            return Vec::new();
        };
        vec![div()
            .absolute()
            .left(px(0.0))
            .top(px(0.0))
            .w(size.width)
            .h(size.height)
            .child(
                img(ImageSource::Render(image))
                    .size_full()
                    .object_fit(ObjectFit::Fill),
            )
            .into_any_element()]
    }

    /// Set the width of the source's tile images (see `tile_size`).
    pub fn with_tile_size(mut self, tile_size: u32) -> Self {
        self.tile_size = tile_size.max(1);
        self
    }

    /// Set the stable id of the imagery source (see `MapLayer::imagery_id`).
    pub fn with_imagery_id(mut self, id: impl Into<String>) -> Self {
        self.imagery_id = id.into();
        self
    }

    pub fn with_offset(mut self, offset: ImageryOffset) -> Self {
        self.offset = offset;
        self
    }

    /// The tiles to fetch and paint for `viewport` at `tile_zoom`, allowing
    /// for the layer's offset: these are the tiles that are visible *after*
    /// the shift, so no strip at the viewport edge is left empty.
    fn visible_tiles(&self, viewport: &Viewport, tile_zoom: u32) -> Vec<PlacedTile> {
        tiles_covering_placed(
            viewport.mercator_view_rect(),
            self.mercator_offset(viewport),
            tile_zoom,
        )
    }

    /// The offset as a Web Mercator shift, scaled for the view's latitude.
    fn mercator_offset(&self, viewport: &Viewport) -> Mercator {
        offset_to_mercator(self.offset, viewport.center().lat)
    }

    pub fn with_min_zoom(mut self, min_zoom: Option<u32>) -> Self {
        self.min_zoom = min_zoom;
        self
    }

    pub fn with_max_zoom(mut self, max_zoom: Option<u32>) -> Self {
        self.max_zoom = max_zoom;
        self
    }

    /// Set the required source-credit (text and optional link) for this
    /// layer's tiles.
    pub fn with_attribution(mut self, attribution: Option<AttributionInfo>) -> Self {
        self.attribution = attribution;
        self
    }

    /// Compute the tile zoom level to request for a given viewport zoom,
    /// honoring the layer's optional `min_zoom` / `max_zoom` ELI bounds.
    pub fn effective_tile_zoom(&self, viewport_z: f64) -> Option<u32> {
        compute_effective_tile_zoom(viewport_z, self.min_zoom, self.max_zoom)
    }

    /// The tile zoom to actually request for a display with `scale_factor`
    /// device pixels per logical pixel: `effective_tile_zoom`, one level
    /// deeper on Hi-DPI displays when the source has tiles that deep and its
    /// tiles are not already high-resolution.
    fn render_tile_zoom(&self, viewport_z: f64, scale_factor: f32) -> Option<u32> {
        render_tile_zoom(
            &self.url_template,
            self.tile_size,
            self.min_zoom,
            self.max_zoom,
            viewport_z,
            scale_factor,
        )
    }
}

/// `TileLayer::render_tile_zoom` for a source with `url_template`, tiles
/// `tile_size` pixels wide and the given zoom bounds.
fn render_tile_zoom(
    url_template: &str,
    tile_size: u32,
    min_zoom: Option<u32>,
    max_zoom: Option<u32>,
    viewport_z: f64,
    scale_factor: f32,
) -> Option<u32> {
    compute_effective_tile_zoom(viewport_z, min_zoom, max_zoom).map(|z| {
        // A high-resolution tile already has a device pixel per texel at 2x:
        // one request per grid cell instead of four deeper ones.
        if tile_size < 2 * STANDARD_TILE_SIZE && template_supports_hidpi(url_template) {
            hidpi_tile_zoom(z, scale_factor, max_zoom)
        } else {
            z
        }
    })
}

/// The URLs a layer needs right now: its visible tiles and their parents (the
/// fallbacks shown while a tile loads).
fn wanted_urls(url_template: &str, visible_tiles: &[TileCoord]) -> HashSet<String> {
    visible_tiles
        .iter()
        .flat_map(|t| std::iter::once(*t).chain(t.parent()))
        .map(|t| url_from_template(url_template, &t))
        .collect()
}

/// Whether requesting tiles one zoom deeper on Hi-DPI displays is appropriate
/// for this source. OSM Carto tiles are not designed as "retina" tiles: their
/// labels and symbols are sized for 256px at 1x, so deeper tiles would render
/// everything at half its intended logical size. Such sources are instead
/// stretched (slightly soft, right size).
fn template_supports_hidpi(url_template: &str) -> bool {
    url_template != OSM_CARTO_TEMPLATE
}

/// Scale factor from which tiles are requested one zoom level deeper.
const HIDPI_MIN_SCALE: f32 = 1.5;

/// Global tile zoom cap used when a source advertises no max zoom (the same
/// cap `compute_effective_tile_zoom` applies).
const GLOBAL_MAX_TILE_ZOOM: u32 = 19;

/// Hi-DPI tile selection. A 256px tile spans 256 logical pixels, i.e. 512
/// device pixels at 2x, so it would be upscaled and look soft. Requesting the
/// tiles one zoom level deeper covers the same screen area with four sharp
/// 256px tiles per logical tile slot instead. Falls back to `tile_zoom`
/// (stretching) on standard-DPI displays and when `tile_zoom + 1` would
/// exceed the source's max zoom (or the global cap if it advertises none).
fn hidpi_tile_zoom(tile_zoom: u32, scale_factor: f32, max_zoom: Option<u32>) -> u32 {
    let limit = max_zoom.unwrap_or(GLOBAL_MAX_TILE_ZOOM);
    if scale_factor >= HIDPI_MIN_SCALE && tile_zoom < limit {
        tile_zoom + 1
    } else {
        tile_zoom
    }
}

/// Compute the tile zoom level to request for a given viewport zoom,
/// honoring optional `min_zoom` / `max_zoom` ELI bounds.
///
/// Returns `None` when the layer should not draw at all (viewport is
/// below `min_zoom`). Past the source's `max_zoom` (or the global cap of 19
/// when it advertises none) returns that max, so the deepest tiles are
/// over-zoomed (scaled up) however far the map is zoomed in.
fn compute_effective_tile_zoom(
    viewport_z: f64,
    min_zoom: Option<u32>,
    max_zoom: Option<u32>,
) -> Option<u32> {
    let rounded = viewport_z.round().clamp(0.0, MAX_MAP_ZOOM) as u32;
    if let Some(min_z) = min_zoom {
        if rounded < min_z {
            return None;
        }
    }
    Some(rounded.min(max_zoom.unwrap_or(GLOBAL_MAX_TILE_ZOOM)))
}

/// Every tile is drawn this many pixels larger so neighbours overlap instead of
/// abutting; a gap would show the dark fallback behind as a hairline seam.
/// Fixed, not proportional to tile size: `object_fit: Cover` magnifies the
/// image to fill a bigger box, which crops real edge content.
const TILE_OVERLAP_PX: f32 = 0.5;

/// How far (in screen pixels) to extend a tile's image past the tile's own
/// box on every side, so the box's clip removes the image's outermost
/// half-texel.
///
/// Bilinear sampling from the texture atlas blends the edge texel with transparent padding,
/// giving a dark edge row half a texel thick. That is negligible at 1x but shows as a seam
/// when tiles are overzoomed; extending and clipping discards it.
fn edge_bleed_margin(tile_width_px: f32, tile_texels: u32) -> f32 {
    (0.5 * tile_width_px / tile_texels as f32).clamp(0.0, 16.0)
}

/// Screen rect (x, y, width, height) for one tile with no imagery offset.
#[cfg(test)]
fn tile_screen_rect(viewport: &Viewport, tile: &TileCoord) -> (Pixels, Pixels, Pixels, Pixels) {
    tile_screen_rect_shifted(viewport, tile, Mercator::new(0.0, 0.0))
}

/// Screen rect (x, y, width, height) for one tile, for imagery painted
/// `offset` (Web Mercator metres) away from where the tile says it is
/// (the layer's imagery offset).
///
/// Each tile is projected independently at its exact sub-pixel position, not rounded, so
/// tiles move in lockstep as the viewport pans or zooms. The box is grown by
/// `TILE_OVERLAP_PX` split evenly on all four sides; one-sided growth would leave the corner
/// shared by a 2×2 block uncovered.
fn tile_screen_rect_shifted(
    viewport: &Viewport,
    tile: &TileCoord,
    offset: Mercator,
) -> (Pixels, Pixels, Pixels, Pixels) {
    let MercRect {
        min_x,
        max_x,
        min_y,
        max_y,
    } = tile.mercator_bounds();
    let top_left = viewport.mercator_to_screen(Mercator::new(min_x + offset.x, max_y + offset.y));
    let bottom_right =
        viewport.mercator_to_screen(Mercator::new(max_x + offset.x, min_y + offset.y));

    let half_overlap = px(TILE_OVERLAP_PX / 2.0);
    let width = (bottom_right.x - top_left.x).abs() + px(TILE_OVERLAP_PX);
    let height = (bottom_right.y - top_left.y).abs() + px(TILE_OVERLAP_PX);
    (
        top_left.x - half_overlap,
        top_left.y - half_overlap,
        width,
        height,
    )
}

impl ImageryLayer for TileLayer {
    fn attribution(&self) -> Option<&AttributionInfo> {
        self.attribution.as_ref()
    }

    fn imagery_offset(&self) -> ImageryOffset {
        self.offset
    }

    fn set_imagery_offset(&mut self, offset: ImageryOffset) {
        self.offset = offset;
    }

    fn imagery_id(&self) -> &str {
        &self.imagery_id
    }

    fn cached_file_count(&self) -> usize {
        self.tile_cache
            .try_lock()
            .map_or(0, |tile_cache| tile_cache.stats().0)
    }

    fn tile_source(&self) -> Option<(String, Option<u32>)> {
        Some((self.url_template.clone(), self.max_zoom))
    }
}

impl Drop for TileLayer {
    /// A removed layer's downloads are no longer wanted (see `set_visible`).
    fn drop(&mut self) {
        crate::tile_cache::release_wanted_tiles(&self.source_key);
    }
}

impl MapLayer for TileLayer {
    fn name(&self) -> &str {
        &self.name
    }

    fn id(&self) -> LayerId {
        self.id
    }

    fn kind(&self) -> LayerKind {
        LayerKind::Tile
    }

    fn is_visible(&self) -> bool {
        self.visible
    }

    fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
        // A hidden layer stops rendering, so its last wanted set would keep
        // its downloads alive; drop them instead.
        if !visible {
            crate::tile_cache::release_wanted_tiles(&self.source_key);
        }
    }

    fn as_imagery(&self) -> Option<&dyn ImageryLayer> {
        Some(self)
    }

    fn as_imagery_mut(&mut self) -> Option<&mut dyn ImageryLayer> {
        Some(self)
    }

    fn render_elements(
        &self,
        viewport: &Viewport,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<AnyElement> {
        if viewport.is_perspective() {
            return self.render_tilted(viewport, window, cx);
        }
        // Back to the flat map: the tilted picture is no longer shown.
        {
            let mut pic = self.tilted.lock().unwrap_or_else(|e| e.into_inner());
            let mut old = std::mem::take(&mut pic.retired);
            old.extend(pic.image.take());
            pic.key = 0;
            for image in old {
                let _ = window.drop_image(image);
            }
        }
        let mut elements = Vec::new();

        let zoom_level = viewport.zoom_level();
        let Some(tile_zoom) = self.render_tile_zoom(zoom_level, window.scale_factor()) else {
            return elements;
        };
        let visible_tiles = self.visible_tiles(viewport, tile_zoom);
        let merc_offset = self.mercator_offset(viewport);

        // Downloads for tiles that scrolled off the map are cancelled; ones
        // cancelled but visible again are re-requested.
        let coords: Vec<TileCoord> = visible_tiles.iter().map(|t| t.coord).collect();
        let wanted = wanted_urls(&self.url_template, &coords);
        let mut fade = self.fade.lock().unwrap_or_else(|e| e.into_inner());
        fade.retain(&wanted);
        let now = Instant::now();
        let mut fading = false;
        let (placeholder, badge_bg, badge_fg) = {
            let theme = cx.theme();
            (theme.muted, theme.danger, theme.danger_foreground)
        };
        for key in crate::tile_cache::set_wanted_tiles(&self.source_key, wanted) {
            cx.remove_asset::<crate::tile_cache::TileAsset>(&key);
        }
        // Decoded tiles that scrolled off the map are dropped from memory (and
        // the window's sprite atlas) once too many pile up; gpui never evicts.
        for (key, image) in crate::tile_cache::take_unwanted_loaded_tiles() {
            cx.remove_asset::<crate::tile_cache::TileAsset>(&key);
            let _ = window.drop_image(image);
        }

        for placed in &visible_tiles {
            let tile_coord = &placed.coord;
            // A tile of the other side of the antimeridian is painted a whole
            // world east or west of where its coordinates put it.
            let (tile_x, tile_y, tile_width, tile_height) = tile_screen_rect_shifted(
                viewport,
                tile_coord,
                Mercator::new(merc_offset.x + placed.x_shift_m(), merc_offset.y),
            );

            let tile_url = url_from_template(&self.url_template, tile_coord);

            let asset_key = crate::tile_cache::TileAssetKey {
                url: tile_url.clone(),
                source_key: self.source_key.clone(),
            };

            // Probe the child tile first: the parent fallback is only built (and requested)
            // until the child has fully faded in.
            let child_ready = window
                .use_asset::<crate::tile_cache::TileAsset>(&asset_key, cx)
                .is_some();
            let alpha = fade.alpha(&tile_url, child_ready, now);
            fading |= needs_animation_frame(child_ready, alpha);

            // Parent-tile fallback: while the child tile is loading, show the
            // already-cached parent (z-1) tile scaled 2x and clipped to this
            // child's quadrant. Prevents the dark "downloading" flash.
            let parent_fallback = if !shows_parent_fallback(alpha) {
                None
            } else {
                tile_coord.parent().map(|parent_coord| {
                    let (qx, qy) = tile_coord.quadrant_in_parent();
                    let parent_url = url_from_template(&self.url_template, &parent_coord);
                    let parent_key = crate::tile_cache::TileAssetKey {
                        url: parent_url,
                        source_key: self.source_key.clone(),
                    };
                    div()
                        .absolute()
                        .left(-tile_width * qx as f32)
                        .top(-tile_height * qy as f32)
                        .w(tile_width * 2.0)
                        .h(tile_height * 2.0)
                        .child(
                            img(move |window: &mut gpui::Window, cx: &mut gpui::App| {
                                window.use_asset::<crate::tile_cache::TileAsset>(&parent_key, cx)
                            })
                            .size_full()
                            .object_fit(gpui::ObjectFit::Cover),
                        )
                        .into_any_element()
                })
            };

            let mut tile_element = div()
                .absolute()
                .left(tile_x)
                .top(tile_y)
                .w(tile_width)
                .h(tile_height)
                .overflow_hidden()
                .bg(placeholder); // Ultimate fallback background

            if let Some(parent_el) = parent_fallback {
                tile_element = tile_element.child(parent_el);
            }

            let bleed = px(edge_bleed_margin(f32::from(tile_width), self.tile_size));
            // Character budget for the fallback message: roughly one char per
            // 6 px of tile width, clamped so very small tiles still get some.
            let char_budget = ((f32::from(tile_width) / 6.0) as usize).clamp(8, 40);
            let fallback_url = tile_url;

            let tile_element = tile_element
                .child(
                    // Extended past the tile box by `edge_bleed_margin` (see
                    // its docs) and clipped by the box's overflow_hidden.
                    // The wrapper carries the fade-in opacity.
                    div()
                        .absolute()
                        .left(-bleed)
                        .top(-bleed)
                        .w(tile_width + bleed * 2.0)
                        .h(tile_height + bleed * 2.0)
                        .opacity(if child_ready { alpha } else { 1.0 })
                        .child(
                            img(move |window: &mut gpui::Window, cx: &mut gpui::App| {
                                window.use_asset::<crate::tile_cache::TileAsset>(&asset_key, cx)
                            })
                            .size_full()
                            .object_fit(gpui::ObjectFit::Fill)
                            .with_fallback(move || {
                                let reason = crate::tile_cache::last_error(&fallback_url)
                                    .unwrap_or_else(|| "Failed".to_string());
                                let display =
                                    crate::tile_cache::truncate_middle(&reason, char_budget);
                                // A small corner badge: the failed tile keeps
                                // the placeholder (and any parent tile) behind.
                                div()
                                    .size_full()
                                    .child(
                                        div()
                                            .absolute()
                                            .top(bleed + px(4.0))
                                            .left(bleed + px(4.0))
                                            .px_1()
                                            .rounded_sm()
                                            .bg(badge_bg)
                                            .text_color(badge_fg)
                                            .text_xs()
                                            .whitespace_nowrap()
                                            .child(format!("! {display}")),
                                    )
                                    .into_any_element()
                            }),
                        )
                        .into_any_element(),
                )
                .into_any_element();

            elements.push(tile_element);
        }

        drop(fade);
        if fading {
            crate::frame_pacing::request_frame(window);
        }
        elements
    }

    fn render_canvas(&self, _viewport: &Viewport, _bounds: Bounds<Pixels>, _window: &mut Window) {}

    fn stats(&self) -> Vec<(String, String)> {
        let (cached_files, active_downloads) = if let Ok(tile_cache) = self.tile_cache.try_lock() {
            tile_cache.stats()
        } else {
            (0, 0)
        };

        let mut stats = vec![
            ("Cached Files".to_string(), cached_files.to_string()),
            ("Active Downloads".to_string(), active_downloads.to_string()),
        ];
        if let Some(min_z) = self.min_zoom {
            stats.push(("Min Zoom".to_string(), min_z.to_string()));
        }
        if let Some(max_z) = self.max_zoom {
            stats.push(("Max Zoom".to_string(), max_z.to_string()));
        }
        stats.push(("Tile Size".to_string(), format!("{} px", self.tile_size)));
        stats
    }
}

#[cfg(test)]
mod tests {
    use super::{
        compute_effective_tile_zoom, edge_bleed_margin, hidpi_tile_zoom, needs_animation_frame,
        render_tile_zoom, shows_parent_fallback, tile_screen_rect, wanted_urls, TileFade,
        OSM_CARTO_TEMPLATE, TILE_FADE, TILE_OVERLAP_PX,
    };
    use crate::coordinates::{LatLon, Mercator};
    use crate::tiles::TileCoord;
    use crate::viewport::Viewport;
    use gpui::{px, size};
    use std::collections::HashSet;
    use std::time::Instant;

    #[test]
    fn tile_loaded_after_pending_fades_in_then_stays_opaque() {
        let mut f = TileFade::default();
        let t0 = Instant::now();
        assert_eq!(f.alpha("a", false, t0), 0.0);
        let ready = t0 + std::time::Duration::from_millis(10);
        assert_eq!(f.alpha("a", true, ready), 0.0);
        let mid = f.alpha("a", true, ready + TILE_FADE / 2);
        assert!((mid - 0.5).abs() < 0.01, "{mid}");
        assert_eq!(f.alpha("a", true, ready + TILE_FADE * 2), 1.0);
        assert_eq!(f.alpha("a", true, ready + TILE_FADE * 3), 1.0);
    }

    #[test]
    fn tile_ready_on_first_sight_is_opaque() {
        let mut f = TileFade::default();
        assert_eq!(f.alpha("a", true, Instant::now()), 1.0);
    }

    #[test]
    fn only_a_loaded_tile_mid_fade_asks_for_frames() {
        let mut f = TileFade::default();
        let t0 = Instant::now();
        // Never loads: no frames, however long it waits.
        for ms in [0, 500, 60_000] {
            let at = t0 + std::time::Duration::from_millis(ms);
            let alpha = f.alpha("stuck", false, at);
            assert!(!needs_animation_frame(false, alpha));
        }
        // Loads while being watched: frames during the fade, none after.
        f.alpha("a", false, t0);
        let ready = t0 + std::time::Duration::from_millis(10);
        assert!(needs_animation_frame(true, f.alpha("a", true, ready)));
        assert!(!needs_animation_frame(
            true,
            f.alpha("a", true, ready + TILE_FADE * 2)
        ));
    }

    #[test]
    fn parent_shows_through_the_whole_fade_and_goes_when_opaque() {
        let mut f = TileFade::default();
        let t0 = Instant::now();
        // Loading: alpha 0, parent shown.
        assert!(shows_parent_fallback(f.alpha("a", false, t0)));
        // Image just arrived: still alpha 0, parent must still be shown
        // (the flash happened here when it was dropped).
        let ready = t0 + std::time::Duration::from_millis(10);
        assert!(shows_parent_fallback(f.alpha("a", true, ready)));
        // Mid-fade.
        assert!(shows_parent_fallback(f.alpha(
            "a",
            true,
            ready + TILE_FADE / 2
        )));
        // Fully faded in: parent dropped.
        assert!(!shows_parent_fallback(f.alpha(
            "a",
            true,
            ready + TILE_FADE * 2
        )));
    }

    #[test]
    fn tile_ready_on_first_sight_needs_no_parent() {
        let mut f = TileFade::default();
        assert!(!shows_parent_fallback(f.alpha("a", true, Instant::now())));
    }

    #[test]
    fn fade_state_is_dropped_for_unwanted_tiles() {
        let mut f = TileFade::default();
        f.alpha("a", false, Instant::now());
        f.retain(&HashSet::new());
        assert!(f.pending.is_empty());
    }

    fn adjacent_tiles(z: u32) -> [TileCoord; 4] {
        [
            TileCoord::new(1206, 1539, z),
            TileCoord::new(1207, 1539, z),
            TileCoord::new(1206, 1540, z),
            TileCoord::new(1207, 1540, z),
        ]
    }

    /// The point where four tiles meet (top-right corner of the top-left
    /// tile) must be covered by all four rendered boxes, regardless of paint
    /// order.
    #[test]
    fn shared_corner_of_four_tiles_is_covered_from_every_side() {
        let screen_size = size(px(801.0), px(600.0));
        let viewport = Viewport::new(LatLon::new(40.71277, -74.00591), 12.37, screen_size);
        let tiles = adjacent_tiles(12);

        // Corner mercator coordinate shared by all four tiles: top-left
        // tile's right edge / bottom edge.
        let a = tiles[0].mercator_bounds();
        let corner = viewport.mercator_to_screen(Mercator::new(a.max_x, a.min_y));

        // The corner must be interior to each box: exact abutment (margin == 0) causes an
        // antialiased seam.
        let min_margin = 0.2;
        for (i, tile) in tiles.iter().enumerate() {
            let (x, y, w, h) = tile_screen_rect(&viewport, tile);
            let margin_left = corner.x.as_f32() - x.as_f32();
            let margin_right = (x + w).as_f32() - corner.x.as_f32();
            let margin_top = corner.y.as_f32() - y.as_f32();
            let margin_bottom = (y + h).as_f32() - corner.y.as_f32();
            assert!(
                margin_left >= min_margin
                    && margin_right >= min_margin
                    && margin_top >= min_margin
                    && margin_bottom >= min_margin,
                "tile {i} ({tile:?}) does not comfortably cover the shared 4-tile corner at \
                 {corner:?} (margins: left={margin_left}, right={margin_right}, \
                 top={margin_top}, bottom={margin_bottom}): tile rect = ({x:?}, {y:?}, {w:?}, {h:?})"
            );
        }
    }

    /// Adjacent tiles must overlap (or at minimum touch) at their shared
    /// edge — never leave a gap, or the dark fallback background behind
    /// the tiles shows through as a hairline seam.
    #[test]
    fn adjacent_tiles_overlap_with_no_gap() {
        let screen_size = size(px(801.0), px(600.0));
        let viewport = Viewport::new(LatLon::new(40.71277, -74.00591), 12.37, screen_size);
        let tiles = adjacent_tiles(12);

        let (x_a, _, width_a, _) = tile_screen_rect(&viewport, &tiles[0]);
        let (x_b, _, _, _) = tile_screen_rect(&viewport, &tiles[1]);

        assert!(
            (x_a + width_a).as_f32() >= x_b.as_f32(),
            "adjacent tiles must overlap or touch, not leave a gap: \
             tile_a right={:?} tile_b left={:?}",
            x_a + width_a,
            x_b
        );
        assert!(
            (x_a + width_a).as_f32() - x_b.as_f32() <= TILE_OVERLAP_PX + 0.01,
            "overlap is larger than the deliberate margin — likely a real position bug"
        );
    }

    /// During a pure pan, every visible tile must shift by the *same*
    /// amount each frame. The tiles are several columns/rows apart, which
    /// exposes an `anchor + index * rounded_width` scheme: it jumps a tile in
    /// proportion to its distance from the anchor whenever the rounded width
    /// ticks over.
    #[test]
    fn tiles_pan_in_lockstep_without_relative_jiggle() {
        let screen_size = size(px(801.0), px(600.0));
        let mut viewport = Viewport::new(LatLon::new(40.71277, -74.00591), 12.37, screen_size);
        let tiles = adjacent_tiles(12);

        let mut prev_x: Vec<f32> = tiles
            .iter()
            .map(|t| tile_screen_rect(&viewport, t).0.as_f32())
            .collect();

        for _ in 0..40 {
            viewport.transform.pan_by_pixels(px(0.3), px(0.0));
            let cur_x: Vec<f32> = tiles
                .iter()
                .map(|t| tile_screen_rect(&viewport, t).0.as_f32())
                .collect();

            let deltas: Vec<f32> = cur_x
                .iter()
                .zip(prev_x.iter())
                .map(|(c, p)| c - p)
                .collect();
            let first = deltas[0];
            for (i, d) in deltas.iter().enumerate() {
                assert!(
                    (*d - first).abs() < 0.001,
                    "tile {i} moved by {d}px but tile 0 moved by {first}px in the same frame \
                     (tiles desynced during pan)"
                );
            }
            prev_x = cur_x;
        }
    }

    /// During a slow zoom, each small step must produce a small position change. The tile is
    /// several tiles from the center, where an anchor-plus-rounded-size scheme would jump the
    /// most.
    #[test]
    fn tiles_zoom_smoothly_without_disproportionate_jumps() {
        let screen_size = size(px(801.0), px(600.0));
        let mut viewport = Viewport::new(LatLon::new(40.71277, -74.00591), 12.37, screen_size);
        let tile = TileCoord::new(1206, 1539, 12);

        let mut prev_x = tile_screen_rect(&viewport, &tile).0.as_f32();
        for _ in 0..60 {
            let next_zoom = viewport.transform.zoom_level + 0.002;
            viewport.transform.zoom_to(next_zoom);
            let cur_x = tile_screen_rect(&viewport, &tile).0.as_f32();

            let delta = (cur_x - prev_x).abs();
            assert!(
                delta < 2.0,
                "tile position jumped {delta}px for a 0.002 zoom-level step — \
                 expected a smooth, small change"
            );
            prev_x = cur_x;
        }
    }

    /// An offset in metres moves a tile on screen by exactly the pixels the
    /// pure conversion says, at the view's zoom and latitude.
    #[test]
    fn offset_shifts_tiles_by_the_converted_pixels() {
        use super::tile_screen_rect_shifted;
        use crate::imagery_offset::{metres_to_pixels, offset_to_mercator, ImageryOffset};

        let viewport = Viewport::new(
            LatLon::new(40.71277, -74.00591),
            18.0,
            size(px(900.0), px(600.0)),
        );
        let tile = TileCoord::new(77_000, 98_500, 18);
        let offset = ImageryOffset::new(3.2, -1.75);
        let (zero_x, zero_y, _, _) = tile_screen_rect(&viewport, &tile);
        let (x, y, _, _) = tile_screen_rect_shifted(
            &viewport,
            &tile,
            offset_to_mercator(offset, viewport.center().lat),
        );
        let (dx, dy) = metres_to_pixels(offset, 18.0, viewport.center().lat);
        assert!((x.as_f32() - zero_x.as_f32() - dx as f32).abs() < 0.01);
        assert!((y.as_f32() - zero_y.as_f32() - dy as f32).abs() < 0.01);
        assert!(dx > 0.0 && dy > 0.0, "east is right, south is down");
    }

    #[test]
    fn edge_bleed_margin_is_half_a_texel_and_bounded() {
        assert_eq!(edge_bleed_margin(256.0, 256), 0.5);
        assert_eq!(edge_bleed_margin(1024.0, 256), 2.0);
        assert_eq!(edge_bleed_margin(0.0, 256), 0.0);
        assert_eq!(edge_bleed_margin(1.0e6, 256), 16.0);
    }

    #[test]
    fn hidpi_goes_one_zoom_deeper() {
        assert_eq!(hidpi_tile_zoom(12, 2.0, Some(19)), 13);
        assert_eq!(hidpi_tile_zoom(12, 3.0, None), 13);
        assert_eq!(hidpi_tile_zoom(12, 1.5, None), 13);
    }

    #[test]
    fn osm_carto_is_not_treated_as_hidpi() {
        assert!(!super::template_supports_hidpi(super::OSM_CARTO_TEMPLATE));
        assert!(super::template_supports_hidpi(
            "https://example.com/{z}/{x}/{y}.png"
        ));
    }

    #[test]
    fn standard_dpi_is_unchanged() {
        assert_eq!(hidpi_tile_zoom(12, 1.0, Some(19)), 12);
        assert_eq!(hidpi_tile_zoom(12, 1.25, None), 12);
    }

    #[test]
    fn hidpi_respects_max_zoom() {
        // z+1 would exceed the source's max: stretch instead.
        assert_eq!(hidpi_tile_zoom(14, 2.0, Some(14)), 14);
        assert_eq!(hidpi_tile_zoom(13, 2.0, Some(14)), 14);
        // No advertised max: the global cap of 19 applies.
        assert_eq!(hidpi_tile_zoom(19, 2.0, None), 19);
        assert_eq!(hidpi_tile_zoom(18, 2.0, None), 19);
    }

    #[test]
    fn hidpi_slot_is_four_subtiles_of_same_area() {
        use crate::download_bounds::MercRect;
        use crate::tiles::tiles_covering;
        // One logical tile slot at z covers exactly 4 tiles at z+1.
        let slot = TileCoord::new(5, 7, 4).mercator_bounds();
        let eps = 1.0;
        let tiles = tiles_covering(
            MercRect::new(
                slot.min_x + eps,
                slot.max_x - eps,
                slot.min_y + eps,
                slot.max_y - eps,
            ),
            Mercator::new(0.0, 0.0),
            5,
        );
        assert_eq!(tiles.len(), 4);
        assert!(tiles
            .iter()
            .all(|t| t.parent() == Some(TileCoord::new(5, 7, 4))));
    }

    #[test]
    fn no_bounds_passthrough() {
        assert_eq!(compute_effective_tile_zoom(0.0, None, None), Some(0));
        assert_eq!(compute_effective_tile_zoom(5.4, None, None), Some(5));
        assert_eq!(compute_effective_tile_zoom(12.0, None, None), Some(12));
        // Global cap when the source advertises no max zoom.
        assert_eq!(compute_effective_tile_zoom(20.0, None, None), Some(19));
    }

    #[test]
    fn below_min_returns_none() {
        assert_eq!(compute_effective_tile_zoom(3.0, Some(5), None), None);
        assert_eq!(compute_effective_tile_zoom(4.49, Some(5), None), None);
    }

    #[test]
    fn at_min_uses_viewport_z() {
        assert_eq!(compute_effective_tile_zoom(5.0, Some(5), None), Some(5));
        assert_eq!(compute_effective_tile_zoom(4.5, Some(5), None), Some(5));
    }

    #[test]
    fn at_max_uses_viewport_z() {
        assert_eq!(compute_effective_tile_zoom(14.0, None, Some(14)), Some(14));
        assert_eq!(compute_effective_tile_zoom(13.5, None, Some(14)), Some(14));
    }

    #[test]
    fn one_above_max_clamps() {
        assert_eq!(compute_effective_tile_zoom(15.0, None, Some(14)), Some(14));
    }

    #[test]
    fn far_above_max_overzooms() {
        assert_eq!(compute_effective_tile_zoom(16.0, None, Some(14)), Some(14));
        assert_eq!(compute_effective_tile_zoom(23.0, None, Some(14)), Some(14));
    }

    #[test]
    fn deep_source_fetches_to_its_own_max() {
        assert_eq!(compute_effective_tile_zoom(21.0, None, Some(23)), Some(21));
        assert_eq!(compute_effective_tile_zoom(23.0, None, Some(23)), Some(23));
    }

    #[test]
    fn min_and_max_combined() {
        assert_eq!(compute_effective_tile_zoom(4.0, Some(5), Some(14)), None);
        assert_eq!(compute_effective_tile_zoom(5.0, Some(5), Some(14)), Some(5));
        assert_eq!(
            compute_effective_tile_zoom(10.0, Some(5), Some(14)),
            Some(10)
        );
        assert_eq!(
            compute_effective_tile_zoom(14.0, Some(5), Some(14)),
            Some(14)
        );
        assert_eq!(
            compute_effective_tile_zoom(15.0, Some(5), Some(14)),
            Some(14)
        );
        assert_eq!(
            compute_effective_tile_zoom(16.0, Some(5), Some(14)),
            Some(14)
        );
    }

    /// A layer built via `TileLayer::new` (the built-in OSM Carto layer)
    /// derives its `source_key` from the same template it uses to resolve
    /// tile URLs.
    #[gpui::test]
    fn built_in_layer_source_key_matches_template_derivation(cx: &mut gpui::TestAppContext) {
        use crate::idle_tracker::IdleTracker;
        use crate::layers::LayerId;
        use crate::tile_cache::{source_key_for_template, TileCache};
        use std::sync::{Arc, Mutex};

        let executor = cx.executor();
        let idle = IdleTracker::new();
        let cache = Arc::new(Mutex::new(TileCache::new(executor, idle)));
        let layer = super::TileLayer::new(LayerId(1), cache);
        assert_eq!(
            layer.source_key,
            source_key_for_template(super::OSM_CARTO_TEMPLATE)
        );
    }

    const CUSTOM: &str = "https://example.com/{z}/{x}/{y}.png";

    #[test]
    fn osm_carto_requests_the_viewport_zoom_even_on_hidpi() {
        assert_eq!(
            render_tile_zoom(OSM_CARTO_TEMPLATE, 256, None, None, 12.4, 2.0),
            Some(12)
        );
        assert_eq!(
            render_tile_zoom(OSM_CARTO_TEMPLATE, 256, None, None, 12.6, 1.0),
            Some(13)
        );
    }

    #[test]
    fn other_sources_go_one_zoom_deeper_on_hidpi_only() {
        assert_eq!(
            render_tile_zoom(CUSTOM, 256, None, None, 12.0, 1.0),
            Some(12)
        );
        assert_eq!(
            render_tile_zoom(CUSTOM, 256, None, None, 12.0, 2.0),
            Some(13)
        );
    }

    #[test]
    fn high_resolution_tiles_are_requested_at_the_viewport_zoom_on_hidpi() {
        // One 512 px tile per grid cell instead of four 256 px ones a zoom deeper.
        assert_eq!(
            render_tile_zoom(CUSTOM, 512, None, None, 12.0, 2.0),
            Some(12)
        );
        assert_eq!(
            render_tile_zoom(CUSTOM, 512, None, None, 12.0, 1.0),
            Some(12)
        );
        assert_eq!(render_tile_zoom(CUSTOM, 512, Some(8), None, 7.0, 2.0), None);
    }

    #[test]
    fn a_high_resolution_tile_bleeds_half_of_its_own_texel() {
        assert_eq!(edge_bleed_margin(256.0, 512), 0.25);
    }

    #[test]
    fn render_zoom_is_none_below_the_sources_min_zoom() {
        assert_eq!(render_tile_zoom(CUSTOM, 256, Some(8), None, 7.0, 2.0), None);
        assert_eq!(
            render_tile_zoom(CUSTOM, 256, Some(8), None, 8.0, 1.0),
            Some(8)
        );
    }

    #[test]
    fn render_zoom_stays_within_the_sources_max_zoom_on_hidpi() {
        assert_eq!(
            render_tile_zoom(CUSTOM, 256, None, Some(14), 16.0, 2.0),
            Some(14)
        );
        assert_eq!(
            render_tile_zoom(CUSTOM, 256, None, Some(14), 13.0, 2.0),
            Some(14)
        );
        assert_eq!(
            render_tile_zoom(CUSTOM, 256, None, None, 19.0, 3.0),
            Some(19)
        );
    }

    #[test]
    fn bing_never_asks_for_the_empty_zoom_21_tiles_on_hidpi() {
        // Bing (AerialOSM) has no imagery past zoom 20, and its entry's max is 20.
        let bing = "https://ecn.{switch:t0,t1}.tiles.virtualearth.net/tiles/a{quadkey}.jpeg?g=1";
        for viewport in [19.0, 20.0, 21.0, 23.0] {
            assert_eq!(
                render_tile_zoom(bing, 256, Some(1), Some(20), viewport, 2.0),
                Some(20),
                "viewport zoom {viewport}"
            );
        }
    }

    #[test]
    fn wanted_urls_are_the_visible_tiles_and_their_parents() {
        let tiles = [TileCoord::new(2, 3, 2), TileCoord::new(3, 3, 2)];
        let wanted = wanted_urls(CUSTOM, &tiles);
        let expected: std::collections::HashSet<String> = [
            "https://example.com/2/2/3.png",
            "https://example.com/2/3/3.png",
            // Both share one parent.
            "https://example.com/1/1/1.png",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        assert_eq!(wanted, expected);
    }

    #[test]
    fn wanted_urls_of_a_world_tile_has_no_parent() {
        let wanted = wanted_urls(CUSTOM, &[TileCoord::new(0, 0, 0)]);
        assert_eq!(wanted.len(), 1);
        assert!(wanted.contains("https://example.com/0/0/0.png"));
    }

    #[test]
    fn no_visible_tiles_want_nothing() {
        assert!(wanted_urls(CUSTOM, &[]).is_empty());
    }
}
