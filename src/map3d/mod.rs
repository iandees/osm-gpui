//! The tilted map's GPU side: raster tiles warped onto the ground and
//! extruded buildings, drawn offscreen (see [`gpu`]) and handed to gpui as
//! images. The flat map does not use any of it.

pub mod buildings;
pub mod edit;
pub mod gpu;
pub mod ground;
pub mod lidar;
pub mod part_ops;
pub mod relation_walls;
pub mod roof;
pub mod tiles;

use std::sync::{Arc, Mutex, OnceLock};

use gpui::RenderImage;

use gpu::{Frame, Renderer};

/// The one renderer, created on first use. `None` inside once creating it
/// failed (no GPU): the tilted map then draws without tiles and buildings.
static RENDERER: OnceLock<Mutex<Option<Renderer>>> = OnceLock::new();

/// Run `f` with the renderer, or return `None` when there is no GPU.
pub fn with_renderer<R>(f: impl FnOnce(&mut Renderer) -> R) -> Option<R> {
    let cell = RENDERER.get_or_init(|| {
        Mutex::new(match Renderer::new() {
            Ok(r) => Some(r),
            Err(e) => {
                eprintln!("tilted map: {e}; drawing without GPU layers");
                None
            }
        })
    });
    let mut guard = cell.lock().unwrap_or_else(|e| e.into_inner());
    guard.as_mut().map(f)
}

/// A rendered frame as an image gpui can paint.
pub fn frame_image(frame: Frame) -> Option<Arc<RenderImage>> {
    let buffer = image::RgbaImage::from_raw(frame.width, frame.height, frame.bgra)?;
    Some(Arc::new(RenderImage::new(smallvec::smallvec![
        image::Frame::new(buffer)
    ])))
}

/// Timings of the last frames' GPU passes, for the frame-stats overlay and
/// the spike's measurements.
#[derive(Debug, Default, Clone, Copy)]
pub struct PassTimes {
    pub tiles_gpu_ms: f64,
    pub tiles_readback_ms: f64,
    pub buildings_gpu_ms: f64,
    pub buildings_readback_ms: f64,
    pub buildings_mesh_ms: f64,
    pub tiles: usize,
    pub buildings: usize,
    pub width: u32,
    pub height: u32,
}

static TIMES: Mutex<PassTimes> = Mutex::new(PassTimes {
    tiles_gpu_ms: 0.0,
    tiles_readback_ms: 0.0,
    buildings_gpu_ms: 0.0,
    buildings_readback_ms: 0.0,
    buildings_mesh_ms: 0.0,
    tiles: 0,
    buildings: 0,
    width: 0,
    height: 0,
});

/// Update the recorded pass timings.
pub fn record_times(f: impl FnOnce(&mut PassTimes)) {
    let mut t = TIMES.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut t);
    if std::env::var_os("OSM_GPUI_MAP3D_TIMES").is_some() {
        eprintln!(
            "map3d {}x{}: tiles {} gpu {:.2} ms copy {:.2} ms | buildings {} mesh {:.2} ms gpu {:.2} ms copy {:.2} ms",
            t.width,
            t.height,
            t.tiles,
            t.tiles_gpu_ms,
            t.tiles_readback_ms,
            t.buildings,
            t.buildings_mesh_ms,
            t.buildings_gpu_ms,
            t.buildings_readback_ms
        );
    }
}

/// The last recorded pass timings.
pub fn times() -> PassTimes {
    *TIMES.lock().unwrap_or_else(|e| e.into_inner())
}
