use gpui::{px, Pixels, Point as GpuiPoint, Size};
use std::f64::consts::PI;

/// A geographic position in degrees. Named fields carry the order, and the
/// type keeps it from being passed where Web Mercator metres are expected.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct LatLon {
    pub lat: f64,
    pub lon: f64,
}

impl LatLon {
    #[inline]
    pub const fn new(lat: f64, lon: f64) -> Self {
        Self { lat, lon }
    }
}

/// A position in Web Mercator (EPSG:3857) metres: `x` grows east, `y` north.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Mercator {
    pub x: f64,
    pub y: f64,
}

impl Mercator {
    #[inline]
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

/// Represents a geographic bounding box (axis-aligned, inclusive).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GeoBounds {
    pub min_lat: f64,
    pub max_lat: f64,
    pub min_lon: f64,
    pub max_lon: f64,
}

impl GeoBounds {
    pub fn new(min_lat: f64, max_lat: f64, min_lon: f64, max_lon: f64) -> Self {
        Self {
            min_lat,
            max_lat,
            min_lon,
            max_lon,
        }
    }

    pub fn contains(&self, at: LatLon) -> bool {
        at.lat >= self.min_lat
            && at.lat <= self.max_lat
            && at.lon >= self.min_lon
            && at.lon <= self.max_lon
    }

    /// Grow `bounds` to include `at`; `None` becomes the box of that one point.
    pub fn extend(bounds: &mut Option<GeoBounds>, at: LatLon) {
        let b = bounds.get_or_insert(GeoBounds::new(at.lat, at.lat, at.lon, at.lon));
        b.min_lat = b.min_lat.min(at.lat);
        b.max_lat = b.max_lat.max(at.lat);
        b.min_lon = b.min_lon.min(at.lon);
        b.max_lon = b.max_lon.max(at.lon);
    }

    /// The smallest box holding both `self` and `other`.
    pub fn union(&self, other: &GeoBounds) -> GeoBounds {
        GeoBounds::new(
            self.min_lat.min(other.min_lat),
            self.max_lat.max(other.max_lat),
            self.min_lon.min(other.min_lon),
            self.max_lon.max(other.max_lon),
        )
    }

    pub fn width(&self) -> f64 {
        self.max_lon - self.min_lon
    }

    pub fn height(&self) -> f64 {
        self.max_lat - self.min_lat
    }

    pub fn center(&self) -> LatLon {
        LatLon::new(
            (self.min_lat + self.max_lat) / 2.0,
            (self.min_lon + self.max_lon) / 2.0,
        )
    }
}

pub fn lat_lon_to_mercator(at: LatLon) -> Mercator {
    // Clamp latitude to avoid projection issues at poles
    let clamped_lat = at.lat.clamp(-85.051128779807, 85.051128779807);

    let x = at.lon * MERCATOR_HALF_WORLD_M / 180.0;
    let y = ((PI / 4.0) + (clamped_lat * PI / 360.0)).tan().ln() * MERCATOR_HALF_WORLD_M / PI;

    let x = if x.is_finite() { x } else { 0.0 };
    let y = if y.is_finite() { y } else { 0.0 };

    Mercator { x, y }
}

/// Half the width of the Web Mercator world in metres (the projection's
/// radius times pi); the extent of EPSG:3857 on both axes.
pub const MERCATOR_HALF_WORLD_M: f64 = 20037508.34;

/// Equatorial circumference in metres, as the zoom-to-scale maths uses it.
/// Slightly different from `2 * MERCATOR_HALF_WORLD_M`; both are kept because
/// each is the value its callers are calibrated against.
pub const WORLD_WIDTH_M: f64 = 40075016.686;

/// Latitude where Web Mercator ends: the projection is undefined beyond it.
const MAX_MERCATOR_LAT: f64 = 85.051128779807;

/// Inverse of `lat_lon_to_mercator`: latitude clamped to the projection's
/// limit, longitude clamped to [-180, 180].
pub fn mercator_to_lat_lon(at: Mercator) -> LatLon {
    let LatLon { lat, lon } = unproject(at);
    let lon = if lon.is_finite() {
        lon.clamp(-180.0, 180.0)
    } else {
        0.0
    };
    LatLon { lat, lon }
}

/// Like `mercator_to_lat_lon`, but a longitude beyond the antimeridian wraps
/// around into [-180, 180] instead of sticking to the edge.
pub fn mercator_to_lat_lon_wrapped(at: Mercator) -> LatLon {
    let LatLon { lat, mut lon } = unproject(at);
    if !(-180.0..=180.0).contains(&lon) {
        lon = (lon + 180.0).rem_euclid(360.0) - 180.0;
    }
    LatLon {
        lat,
        lon: if lon.is_finite() { lon } else { 0.0 },
    }
}

/// Latitude (clamped, 0 if not finite) and unclamped longitude of a point.
fn unproject(at: Mercator) -> LatLon {
    let lon = at.x * 180.0 / MERCATOR_HALF_WORLD_M;
    let lat = (2.0 * (at.y * PI / MERCATOR_HALF_WORLD_M).exp().atan() - PI / 2.0) * 180.0 / PI;
    let lat = if lat.is_finite() {
        lat.clamp(-MAX_MERCATOR_LAT, MAX_MERCATOR_LAT)
    } else {
        0.0
    };
    LatLon { lat, lon }
}

/// Converts between geographic and screen coordinates via Web Mercator (EPSG:3857).
#[derive(Debug, Clone)]
pub struct CoordinateTransform {
    pub bounds: GeoBounds,
    pub screen_size: Size<Pixels>,
    pub zoom_level: f64,
    pub center_lat: f64,
    pub center_lon: f64,
    pub pixels_per_meter_x: f64,
    pub pixels_per_meter_y: f64,
    /// Visible extent in Web Mercator (EPSG:3857) meters. Cached so hot
    /// render paths can cull and project without recomputing lat/lon→mercator
    /// per node.
    pub mercator_min_x: f64,
    pub mercator_max_x: f64,
    pub mercator_min_y: f64,
    pub mercator_max_y: f64,
    pub mercator_center_x: f64,
    pub mercator_center_y: f64,
    /// Camera tilt from straight down, in degrees, `0..=MAX_PITCH_DEG`.
    pub pitch_deg: f64,
    /// Compass direction the top of the screen faces, in degrees clockwise
    /// from north.
    pub bearing_deg: f64,
}

/// Steepest camera tilt. With the camera [`CAMERA_DISTANCE_SCREENS`] screen
/// heights from the ground the horizon stays above the top edge up to about
/// 63°, so at this cap every screen pixel sees ground and the far edge of the
/// view is about 2.4 screen heights away (about 1.3 zoom levels coarser than
/// the centre).
pub const MAX_PITCH_DEG: f64 = 60.0;

/// How far the eye is from the view centre, in screen heights (Mapbox's
/// field of view: tan(fov/2) = 1/3).
pub const CAMERA_DISTANCE_SCREENS: f64 = 1.5;

/// The perspective part of a view: everything the projection needs besides
/// the Mercator centre and scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera {
    /// No tilt and no rotation: the projection is the plain affine one.
    pub flat: bool,
    /// Eye-to-centre distance in screen pixels.
    pub d: f64,
    pub sin_p: f64,
    pub cos_p: f64,
    pub sin_b: f64,
    pub cos_b: f64,
}

impl Camera {
    pub fn new(pitch_deg: f64, bearing_deg: f64, screen_height_px: f64) -> Self {
        let p = pitch_deg.to_radians();
        let b = bearing_deg.to_radians();
        Self {
            flat: pitch_deg == 0.0 && bearing_deg == 0.0,
            d: CAMERA_DISTANCE_SCREENS * screen_height_px.max(1.0),
            sin_p: p.sin(),
            cos_p: p.cos(),
            sin_b: b.sin(),
            cos_b: b.cos(),
        }
    }

    /// Ground offset from the view centre (`gx` east, `gy` north, `z` up, all
    /// in centre-scale pixels) to the screen offset from the screen centre
    /// (`u` right, `v` up) and the depth along the view axis. Depth is
    /// clamped a little in front of the eye, so a point behind the camera
    /// lands far off screen on the side it is on rather than mirrored.
    #[inline(always)]
    pub fn project(&self, gx: f64, gy: f64, z: f64) -> (f64, f64, f64) {
        let rx = gx * self.cos_b - gy * self.sin_b;
        let ry = gx * self.sin_b + gy * self.cos_b;
        let depth = (self.d + ry * self.sin_p - z * self.cos_p).max(self.d * 0.02);
        let yc = ry * self.cos_p + z * self.sin_p;
        let k = self.d / depth;
        (rx * k, yc * k, depth)
    }

    /// The ground point (centre-scale pixels from the view centre) seen at
    /// screen offset (`u` right, `v` up), or `None` above the horizon.
    #[inline]
    pub fn unproject(&self, u: f64, v: f64) -> Option<(f64, f64)> {
        let den = self.d * self.cos_p - v * self.sin_p;
        if den <= self.d * 1e-3 {
            return None;
        }
        let ry = v * self.d / den;
        let rx = u * (self.d + ry * self.sin_p) / self.d;
        Some((
            rx * self.cos_b + ry * self.sin_b,
            -rx * self.sin_b + ry * self.cos_b,
        ))
    }

    /// Screen offset `v` of the horizon, above which no ground is seen.
    pub fn horizon_v(&self) -> f64 {
        if self.sin_p <= 0.0 {
            f64::INFINITY
        } else {
            self.d * self.cos_p / self.sin_p
        }
    }
}

impl CoordinateTransform {
    pub fn new(center: LatLon, zoom_level: f64, screen_size: Size<Pixels>) -> Self {
        Self::with_camera(center, zoom_level, screen_size, 0.0, 0.0)
    }

    /// A view of `center` at `zoom_level` (the scale at the screen centre),
    /// tilted `pitch_deg` and rotated `bearing_deg`.
    pub fn with_camera(
        center: LatLon,
        zoom_level: f64,
        screen_size: Size<Pixels>,
        pitch_deg: f64,
        bearing_deg: f64,
    ) -> Self {
        let pitch_deg = if pitch_deg.is_finite() {
            pitch_deg.clamp(0.0, MAX_PITCH_DEG)
        } else {
            0.0
        };
        let bearing_deg = if bearing_deg.is_finite() {
            bearing_deg.rem_euclid(360.0)
        } else {
            0.0
        };
        let LatLon {
            lat: center_lat,
            lon: center_lon,
        } = center;
        let Mercator {
            x: center_x,
            y: center_y,
        } = lat_lon_to_mercator(center);

        // At zoom level 0, the entire world (40075016.686 m) fits in 256 pixels
        let world_width_meters = WORLD_WIDTH_M;
        let tile_size = 256.0;
        let world_width_pixels = tile_size * 2.0_f64.powf(zoom_level);
        let meters_per_pixel = world_width_meters / world_width_pixels;

        let half_width_meters = (screen_size.width.to_f64() / 2.0) * meters_per_pixel;
        let half_height_meters = (screen_size.height.to_f64() / 2.0) * meters_per_pixel;

        let epsilon = 1e-6;
        let pixels_per_meter_x =
            screen_size.width.to_f64() / (2.0 * half_width_meters).abs().max(epsilon);
        let pixels_per_meter_y =
            screen_size.height.to_f64() / (2.0 * half_height_meters).abs().max(epsilon);

        let camera = Camera::new(pitch_deg, bearing_deg, screen_size.height.to_f64());
        let (mercator_min_x, mercator_max_x, mercator_min_y, mercator_max_y) = if camera.flat {
            (
                center_x - half_width_meters,
                center_x + half_width_meters,
                center_y - half_height_meters,
                center_y + half_height_meters,
            )
        } else {
            // The box around the ground the four screen corners see. Below
            // MAX_PITCH_DEG every corner sees ground; a corner past the
            // horizon (never, at the cap) is clamped just under it.
            let (hw, hh) = (
                screen_size.width.to_f64() * 0.5,
                screen_size.height.to_f64() * 0.5,
            );
            let top = hh.min(camera.horizon_v() * 0.98);
            let mut b = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
            for (u, v) in [(-hw, -hh), (hw, -hh), (hw, top), (-hw, top)] {
                if let Some((gx, gy)) = camera.unproject(u, v) {
                    let (mx, my) = (
                        center_x + gx / pixels_per_meter_x,
                        center_y + gy / pixels_per_meter_y,
                    );
                    b = (b.0.min(mx), b.1.max(mx), b.2.min(my), b.3.max(my));
                }
            }
            b
        };

        let min = mercator_to_lat_lon(Mercator::new(mercator_min_x, mercator_min_y));
        let max = mercator_to_lat_lon(Mercator::new(mercator_max_x, mercator_max_y));
        let bounds = GeoBounds::new(
            min.lat.min(max.lat),
            max.lat.max(min.lat),
            min.lon.min(max.lon),
            max.lon.max(min.lon),
        );

        Self {
            bounds,
            screen_size,
            zoom_level,
            center_lat,
            center_lon,
            pixels_per_meter_x,
            pixels_per_meter_y,
            mercator_min_x,
            mercator_max_x,
            mercator_min_y,
            mercator_max_y,
            mercator_center_x: center_x,
            mercator_center_y: center_y,
            pitch_deg,
            bearing_deg,
        }
    }

    /// This view's perspective.
    #[inline]
    pub fn camera(&self) -> Camera {
        Camera::new(
            self.pitch_deg,
            self.bearing_deg,
            self.screen_size.height.to_f64(),
        )
    }

    /// This view with the same camera at another centre, zoom or size.
    fn rebuilt(&self, center: LatLon, zoom_level: f64, screen_size: Size<Pixels>) -> Self {
        Self::with_camera(
            center,
            zoom_level,
            screen_size,
            self.pitch_deg,
            self.bearing_deg,
        )
    }

    /// This view tilted to `pitch_deg` and turned to `bearing_deg`, keeping
    /// its centre and scale.
    pub fn set_camera(&mut self, pitch_deg: f64, bearing_deg: f64) {
        *self = Self::with_camera(
            self.center(),
            self.zoom_level,
            self.screen_size,
            pitch_deg,
            bearing_deg,
        );
    }

    /// The Mercator point on the ground seen at `point`, or `None` above the
    /// horizon.
    pub fn screen_to_ground(&self, point: GpuiPoint<Pixels>) -> Option<Mercator> {
        let u = (point.x - self.screen_size.width * 0.5).to_f64();
        let v = -(point.y - self.screen_size.height * 0.5).to_f64();
        let (gx, gy) = if self.pitch_deg == 0.0 && self.bearing_deg == 0.0 {
            (u, v)
        } else {
            self.camera().unproject(u, v)?
        };
        let mx = self.mercator_center_x + gx / self.pixels_per_meter_x;
        let my = self.mercator_center_y + gy / self.pixels_per_meter_y;
        (mx.is_finite() && my.is_finite()).then_some(Mercator::new(mx, my))
    }

    /// `screen_to_ground`, with a point above the horizon taken from just
    /// under it on the same column.
    fn screen_to_ground_clamped(&self, point: GpuiPoint<Pixels>) -> Mercator {
        if let Some(m) = self.screen_to_ground(point) {
            return m;
        }
        let hv = self.camera().horizon_v() * 0.98;
        let y = self.screen_size.height * 0.5 - px(hv as f32);
        self.screen_to_ground(GpuiPoint { x: point.x, y })
            .unwrap_or(Mercator::new(
                self.mercator_center_x,
                self.mercator_center_y,
            ))
    }

    /// Project a point given in Mercator (EPSG:3857) meters directly to
    /// screen pixels: the trig-free path for layers that cache Mercator
    /// coordinates.
    #[inline]
    pub fn mercator_to_screen(&self, at: Mercator) -> GpuiPoint<Pixels> {
        let half_w = self.screen_size.width * 0.5;
        let half_h = self.screen_size.height * 0.5;
        let (x, y) = self.projector().to_screen(at.x, at.y);
        let x = if x.is_finite() { px(x) } else { half_w };
        let y = if y.is_finite() { px(y) } else { half_h };
        GpuiPoint { x, y }
    }

    /// A copyable snapshot of the Mercator-to-screen mapping, for hot loops
    /// that project hundreds of thousands of vertices per frame.
    pub fn projector(&self) -> MercatorProjector {
        MercatorProjector {
            cx: self.mercator_center_x,
            cy: self.mercator_center_y,
            ppm_x: self.pixels_per_meter_x,
            ppm_y: self.pixels_per_meter_y,
            half_w: self.screen_size.width.as_f32() * 0.5,
            half_h: self.screen_size.height.as_f32() * 0.5,
            camera: self.camera(),
        }
    }

    /// The view centre.
    #[inline]
    pub fn center(&self) -> LatLon {
        LatLon::new(self.center_lat, self.center_lon)
    }

    pub fn geo_to_screen(&self, at: LatLon) -> GpuiPoint<Pixels> {
        self.mercator_to_screen(lat_lon_to_mercator(at))
    }

    /// The ground position seen at `point`. Above the horizon (never below
    /// [`MAX_PITCH_DEG`] on screen) the point just under it is used.
    pub fn screen_to_geo(&self, point: GpuiPoint<Pixels>) -> LatLon {
        mercator_to_lat_lon(self.screen_to_ground_clamped(point))
    }

    /// Convert screen coordinates directly to Web Mercator (EPSG:3857) meters,
    /// skipping the final lat/lon conversion `screen_to_geo` does. Used by
    /// box-select hit-testing, which queries an R-tree built in Mercator space.
    pub fn screen_to_mercator(&self, point: GpuiPoint<Pixels>) -> Mercator {
        self.screen_to_ground_clamped(point)
    }

    /// Move the view so the ground seen at `from` is seen at `to` instead,
    /// keeping zoom and camera: a drag that holds the map under the pointer.
    pub fn drag_ground(&mut self, from: GpuiPoint<Pixels>, to: GpuiPoint<Pixels>) {
        let (Some(a), Some(b)) = (self.screen_to_ground(from), self.screen_to_ground(to)) else {
            return;
        };
        let c = Mercator::new(
            self.mercator_center_x + (a.x - b.x),
            self.mercator_center_y + (a.y - b.y),
        );
        if c.x.is_finite() && c.y.is_finite() {
            self.pan_to(mercator_to_lat_lon(c));
        }
    }

    pub fn pan_to(&mut self, new_center: LatLon) {
        let lat = if new_center.lat.is_finite() {
            new_center.lat.clamp(-85.0, 85.0)
        } else {
            self.center_lat
        };
        let lon = if new_center.lon.is_finite() {
            new_center.lon.clamp(-180.0, 180.0)
        } else {
            self.center_lon
        };

        *self = self.rebuilt(LatLon::new(lat, lon), self.zoom_level, self.screen_size);
    }

    pub fn zoom_to(&mut self, new_zoom_level: f64) {
        let zoom = if new_zoom_level.is_finite() {
            new_zoom_level.clamp(1.0, MAX_MAP_ZOOM)
        } else {
            self.zoom_level
        };

        *self = self.rebuilt(self.center(), zoom, self.screen_size);
    }

    /// Zoom in/out by a delta while keeping the ground under a specific
    /// screen point where it is.
    pub fn zoom_at_point(&mut self, screen_point: GpuiPoint<Pixels>, zoom_delta: f64) {
        if !zoom_delta.is_finite() {
            return;
        }
        let Some(before) = self.screen_to_ground(screen_point) else {
            return;
        };
        let new_zoom = (self.zoom_level + zoom_delta).clamp(1.0, MAX_MAP_ZOOM);
        let zoomed = self.rebuilt(self.center(), new_zoom, self.screen_size);
        let Some(after) = zoomed.screen_to_ground(screen_point) else {
            *self = zoomed;
            return;
        };
        // Zooming about the centre moved the ground under the pointer from
        // `before` to `after`; shift the centre back by the difference.
        let c = Mercator::new(
            zoomed.mercator_center_x + (before.x - after.x),
            zoomed.mercator_center_y + (before.y - after.y),
        );
        *self = self.rebuilt(mercator_to_lat_lon(c), new_zoom, self.screen_size);
    }

    /// Pan by a screen distance. Tilted, this is the ground at the screen
    /// centre moving by (`dx`, `dy`), so the map follows the pointer there.
    pub fn pan_by_pixels(&mut self, dx: Pixels, dy: Pixels) {
        if !dx.as_f32().is_finite() || !dy.as_f32().is_finite() {
            return;
        }
        if self.pitch_deg != 0.0 || self.bearing_deg != 0.0 {
            let mid = GpuiPoint {
                x: self.screen_size.width * 0.5,
                y: self.screen_size.height * 0.5,
            };
            let from = GpuiPoint {
                x: mid.x + dx,
                y: mid.y + dy,
            };
            self.drag_ground(from, mid);
            return;
        }

        let mercator_dx = dx.to_f64() / self.pixels_per_meter_x;
        let mercator_dy = -dy.to_f64() / self.pixels_per_meter_y; // Negative because screen Y increases downward

        let mercator_dx = if mercator_dx.is_finite() {
            mercator_dx
        } else {
            0.0
        };
        let mercator_dy = if mercator_dy.is_finite() {
            mercator_dy
        } else {
            0.0
        };

        let center_merc = lat_lon_to_mercator(self.center());
        let new_center_merc_x = center_merc.x + mercator_dx;
        let new_center_merc_y = center_merc.y + mercator_dy;
        let new_center = mercator_to_lat_lon(Mercator::new(new_center_merc_x, new_center_merc_y));

        self.pan_to(new_center);
    }

    pub fn is_visible(&self, at: LatLon) -> bool {
        self.bounds.contains(at)
    }

    pub fn visible_bounds(&self) -> GeoBounds {
        self.bounds
    }

    /// Get the current zoom level as used by tile servers (integer)
    pub fn tile_zoom_level(&self) -> u32 {
        self.zoom_level.round().clamp(0.0, MAX_MAP_ZOOM) as u32
    }
}

/// The zoom [`fit_bounds_to_viewport`] uses for bounds with no extent.
pub const POINT_ZOOM: f64 = 19.0;

/// Deepest zoom the map can be zoomed to. Tile layers over-zoom (scale their
/// deepest tiles) past their own max zoom.
pub const MAX_MAP_ZOOM: f64 = 23.0;

/// Compute the centre and zoom level that fit a geographic bounding box
/// within a viewport of `screen_width`×`screen_height` pixels, with a 20%
/// margin and zoom clamped to `[1, 18]`.
///
/// Degenerate bounds: with no extent on one axis (all data at one latitude)
/// only the other axis decides the zoom; with none on either (a single
/// point) the result is centred on it at [`POINT_ZOOM`].
pub fn fit_bounds_to_viewport(
    bounds: GeoBounds,
    screen_width: f64,
    screen_height: f64,
) -> (LatLon, f64) {
    let GeoBounds {
        min_lat,
        max_lat,
        min_lon,
        max_lon,
    } = bounds;
    let mut center_lat = (min_lat + max_lat) / 2.0;
    let mut center_lon = (min_lon + max_lon) / 2.0;

    // An axis with no extent does not constrain the zoom: padding it (say by
    // 0.005 degrees, about a kilometre) would zoom a point or a perfectly
    // horizontal or vertical way out to about z16. Both axes without extent
    // is a single point: centre on it at an editing zoom.
    let flat_lat = (max_lat - min_lat).abs() < 1e-6;
    let flat_lon = (max_lon - min_lon).abs() < 1e-6;
    if flat_lat && flat_lon {
        return (LatLon::new(center_lat, center_lon), POINT_ZOOM);
    }
    if flat_lat {
        center_lat = min_lat;
    }
    if flat_lon {
        center_lon = min_lon;
    }

    let margin = 1.2; // 20% margin

    let min = lat_lon_to_mercator(LatLon::new(min_lat, min_lon));
    let max = lat_lon_to_mercator(LatLon::new(max_lat, max_lon));
    let bbox_width = (max.x - min.x).abs();
    let bbox_height = (max.y - min.y).abs();

    let world_width_meters = WORLD_WIDTH_M;
    let tile_size = 256.0;
    let zoom_x = if flat_lon {
        f64::INFINITY
    } else {
        ((screen_width * world_width_meters) / (bbox_width * tile_size * margin)).log2()
    };
    let zoom_y = if flat_lat {
        f64::INFINITY
    } else {
        ((screen_height * world_width_meters) / (bbox_height * tile_size * margin)).log2()
    };
    let zoom_level = zoom_x.min(zoom_y).clamp(1.0, 18.0);

    (LatLon::new(center_lat, center_lon), zoom_level)
}

/// The Mercator-to-screen mapping of a [`CoordinateTransform`] as plain
/// numbers: the same arithmetic as `mercator_to_screen`, without the
/// `Pixels` wrapping and the per-call finite checks, so a hot loop can inline
/// it and test finiteness once per point.
#[derive(Debug, Clone, Copy)]
pub struct MercatorProjector {
    cx: f64,
    cy: f64,
    ppm_x: f64,
    ppm_y: f64,
    half_w: f32,
    half_h: f32,
    camera: Camera,
}

impl MercatorProjector {
    /// Screen position (view-relative pixels) of a Web Mercator point on the
    /// ground. The result is not finite only if the input is not.
    #[inline(always)]
    pub fn to_screen(&self, mx: f64, my: f64) -> (f32, f32) {
        let gx = (mx - self.cx) * self.ppm_x;
        let gy = (my - self.cy) * self.ppm_y;
        if self.camera.flat {
            return (self.half_w + gx as f32, self.half_h - gy as f32);
        }
        let (u, v, _) = self.camera.project(gx, gy, 0.0);
        (self.half_w + u as f32, self.half_h - v as f32)
    }

    /// Screen position of a point `z_m` Mercator meters above the ground
    /// (a real height times the Mercator scale factor at its latitude).
    #[inline(always)]
    pub fn to_screen_3d(&self, mx: f64, my: f64, z_m: f64) -> (f32, f32) {
        let gx = (mx - self.cx) * self.ppm_x;
        let gy = (my - self.cy) * self.ppm_y;
        let (u, v, _) = self.camera.project(gx, gy, z_m * self.ppm_y);
        (self.half_w + u as f32, self.half_h - v as f32)
    }

    /// The perspective this projector applies.
    pub fn camera(&self) -> Camera {
        self.camera
    }

    /// Whether this is the plain top-down map (no tilt, no rotation).
    #[inline]
    pub fn is_flat(&self) -> bool {
        self.camera.flat
    }

    /// Where a Mercator point would be on the flat map with this centre and
    /// scale. Geometry built in these coordinates (offset lanes, area bands)
    /// is put on the tilted ground with [`Self::flat_to_screen`], which keeps
    /// straight lines straight. Flat, this is `to_screen`.
    #[inline(always)]
    pub fn to_flat(&self, mx: f64, my: f64) -> (f64, f64) {
        (
            f64::from(self.half_w) + (mx - self.cx) * self.ppm_x,
            f64::from(self.half_h) - (my - self.cy) * self.ppm_y,
        )
    }

    /// The flat-map point (`to_flat`'s output) on this view's screen.
    #[inline(always)]
    pub fn flat_to_screen(&self, fx: f64, fy: f64) -> (f32, f32) {
        let (gx, gy) = (fx - f64::from(self.half_w), f64::from(self.half_h) - fy);
        if self.camera.flat {
            return (fx as f32, fy as f32);
        }
        let (u, v, _) = self.camera.project(gx, gy, 0.0);
        (self.half_w + u as f32, self.half_h - v as f32)
    }

    /// Distance along the view axis (pixels) of a flat-map point on the
    /// ground: the eye is at 0, the view centre at the eye distance.
    #[inline(always)]
    pub fn flat_depth(&self, fx: f64, fy: f64) -> f64 {
        let (gx, gy) = (fx - f64::from(self.half_w), f64::from(self.half_h) - fy);
        let ry = gx * self.camera.sin_b + gy * self.camera.cos_b;
        self.camera.d + ry * self.camera.sin_p
    }

    /// How much larger than at the view centre things on the ground at
    /// Mercator (`mx`, `my`) are drawn: above 1 nearer the eye.
    #[inline]
    pub fn scale_at(&self, mx: f64, my: f64) -> f64 {
        if self.camera.flat {
            return 1.0;
        }
        let (fx, fy) = self.to_flat(mx, my);
        self.camera.d / self.flat_depth(fx, fy).max(self.camera.d * 0.02)
    }

    /// The largest [`Self::scale_at`] of any ground on screen: the bottom
    /// edge's, nearest the eye. 1 flat.
    pub fn max_scale(&self) -> f64 {
        if self.camera.flat {
            return 1.0;
        }
        self.to_ground(self.half_w, 2.0 * self.half_h)
            .map_or(1.0, |(mx, my)| self.scale_at(mx, my).max(1.0))
    }

    /// The zoom-level offset (log2 of [`Self::scale_at`]) of the nearest
    /// ground inside the Mercator box `b` = (min x, max x, min y, max y)
    /// that is also inside `view` (same form): how many zoom levels closer
    /// than the view centre the nearest part of a feature with that bounding
    /// box is drawn. 0 flat or out of view.
    pub fn nearest_zoom_offset(&self, b: (f64, f64, f64, f64), view: (f64, f64, f64, f64)) -> f64 {
        if self.camera.flat {
            return 0.0;
        }
        let (x0, x1) = (b.0.max(view.0), b.1.min(view.1));
        let (y0, y1) = (b.2.max(view.2), b.3.min(view.3));
        if x0 > x1 || y0 > y1 {
            return 0.0;
        }
        // Scale grows toward the eye along the view axis, so the nearest
        // point of a box is one of its corners; no ground on screen is
        // nearer than the bottom edge.
        let k = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)]
            .iter()
            .map(|&(x, y)| self.scale_at(x, y))
            .fold(0.0, f64::max)
            .min(self.max_scale());
        k.max(1e-6).log2()
    }

    /// The Mercator point on the ground seen at the view-relative screen
    /// point (`x`, `y`), or `None` above the horizon: `to_screen` undone.
    #[inline]
    pub fn to_ground(&self, x: f32, y: f32) -> Option<(f64, f64)> {
        let u = f64::from(x - self.half_w);
        let v = f64::from(self.half_h - y);
        let (gx, gy) = if self.camera.flat {
            (u, v)
        } else {
            self.camera.unproject(u, v)?
        };
        Some((self.cx + gx / self.ppm_x, self.cy + gy / self.ppm_y))
    }

    /// The ray from the eye through the view-relative screen point
    /// (`x`, `y`): origin and direction in Mercator x, y and height
    /// (Mercator meters). Points on it are `origin + t·dir`, t > 0; at
    /// t = 1 it is level with the view centre's depth.
    pub fn ray(&self, x: f32, y: f32) -> ([f64; 3], [f64; 3]) {
        let c = self.camera;
        let u = f64::from(x - self.half_w);
        let v = f64::from(self.half_h - y);
        // In the camera's ground-aligned frame (rx across, ry ahead on the
        // ground, z up): forward is (ry: sinp, z: -cosp), screen-up is
        // (ry: cosp, z: sinp).
        let rx = u;
        let ry = c.d * c.sin_p + v * c.cos_p;
        let z = -c.d * c.cos_p + v * c.sin_p;
        let gx = rx * c.cos_b + ry * c.sin_b;
        let gy = -rx * c.sin_b + ry * c.cos_b;
        let (ex, ey, ez) = self.eye();
        (
            [ex, ey, ez],
            [gx / self.ppm_x, gy / self.ppm_y, z / self.ppm_y],
        )
    }

    /// The eye: Mercator x, y and height in Mercator meters.
    pub fn eye(&self) -> (f64, f64, f64) {
        let c = self.camera;
        let ry = -c.d * c.sin_p;
        let (gx, gy) = (ry * c.sin_b, ry * c.cos_b);
        (
            self.cx + gx / self.ppm_x,
            self.cy + gy / self.ppm_y,
            c.d * c.cos_p / self.ppm_y,
        )
    }

    /// Web Mercator centre of the view.
    pub fn center(&self) -> (f64, f64) {
        (self.cx, self.cy)
    }

    /// Pixels per Web Mercator meter along x and y.
    pub fn pixels_per_meter(&self) -> (f64, f64) {
        (self.ppm_x, self.ppm_y.abs())
    }
}

/// Validates that a point has finite coordinates
pub fn is_point_valid(point: GpuiPoint<Pixels>) -> bool {
    point.x.as_f32().is_finite() && point.y.as_f32().is_finite()
}

/// `Some(at)` when both are finite and within [-90, 90] / [-180, 180].
pub fn validate_coords(at: LatLon) -> Option<LatLon> {
    if at.lat.is_finite()
        && at.lon.is_finite()
        && (-90.0..=90.0).contains(&at.lat)
        && (-180.0..=180.0).contains(&at.lon)
    {
        Some(at)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{px, size};

    fn view(pitch: f64, bearing: f64) -> CoordinateTransform {
        CoordinateTransform::with_camera(
            LatLon::new(44.98, -93.27),
            17.0,
            size(px(800.0), px(600.0)),
            pitch,
            bearing,
        )
    }

    #[test]
    fn to_ground_undoes_to_screen_flat_and_tilted() {
        for (pitch, bearing) in [(0.0, 0.0), (0.0, 30.0), (55.0, 20.0)] {
            let p = view(pitch, bearing).projector();
            let (cx, cy) = p.center();
            for (dx, dy) in [(0.0, 0.0), (40.0, -25.0), (-70.0, 90.0)] {
                let (x, y) = p.to_screen(cx + dx, cy + dy);
                let (mx, my) = p.to_ground(x, y).unwrap();
                assert!((mx - cx - dx).abs() < 0.05 && (my - cy - dy).abs() < 0.05);
            }
        }
    }

    #[test]
    fn the_nearest_zoom_of_a_box_is_closer_near_the_eye_and_the_view_zoom_flat() {
        let flat = view(0.0, 0.0);
        let fp = flat.projector();
        let vb = (
            flat.mercator_min_x,
            flat.mercator_max_x,
            flat.mercator_min_y,
            flat.mercator_max_y,
        );
        assert_eq!(fp.max_scale(), 1.0);
        assert_eq!(fp.nearest_zoom_offset(vb, vb), 0.0);

        let t = view(60.0, 0.0);
        let p = t.projector();
        let vb = (
            t.mercator_min_x,
            t.mercator_max_x,
            t.mercator_min_y,
            t.mercator_max_y,
        );
        assert!(p.max_scale() > 1.2);
        let (cx, cy) = p.center();
        let small = |y: f64| (cx - 5.0, cx + 5.0, y - 5.0, y + 5.0);
        // Looking north: south of the centre is nearer the eye.
        let near = p.nearest_zoom_offset(small(cy - 60.0), vb);
        let far = p.nearest_zoom_offset(small(cy + 200.0), vb);
        assert!(near > 0.0 && far < 0.0, "near {near} far {far}");
        // Never closer than the bottom edge of the screen.
        assert!(p.nearest_zoom_offset(vb, vb) <= p.max_scale().log2() + 1e-9);
    }

    #[test]
    fn a_camera_at_pitch_zero_projects_like_the_flat_map() {
        let flat = view(0.0, 0.0);
        let cam = Camera::new(0.0, 0.0, 600.0);
        for (gx, gy) in [(0.0, 0.0), (123.0, -45.0), (-400.0, 300.0)] {
            let (u, v, _) = cam.project(gx, gy, 0.0);
            assert!((u - gx).abs() < 1e-9 && (v - gy).abs() < 1e-9);
        }
        let p = flat.geo_to_screen(LatLon::new(44.981, -93.271));
        let back = flat.screen_to_geo(p);
        assert!((back.lat - 44.981).abs() < 1e-7 && (back.lon + 93.271).abs() < 1e-7);
    }

    #[test]
    fn tilted_and_turned_views_round_trip_screen_and_ground() {
        for (pitch, bearing) in [(30.0, 0.0), (60.0, 0.0), (45.0, 37.0), (60.0, 250.0)] {
            let t = view(pitch, bearing);
            for (x, y) in [(400.0, 300.0), (10.0, 10.0), (790.0, 590.0), (200.0, 500.0)] {
                let p = GpuiPoint { x: px(x), y: px(y) };
                let m = t.screen_to_ground(p).expect("ground at the cap");
                let q = t.mercator_to_screen(m);
                assert!(
                    (q.x.as_f32() - x).abs() < 0.05 && (q.y.as_f32() - y).abs() < 0.05,
                    "{pitch}/{bearing}: {x},{y} -> {q:?}"
                );
            }
        }
    }

    #[test]
    fn tilting_shrinks_the_far_side_and_keeps_the_centre() {
        let t = view(60.0, 0.0);
        let centre = t.screen_to_ground(GpuiPoint {
            x: px(400.0),
            y: px(300.0),
        });
        let c = centre.unwrap();
        assert!((c.x - t.mercator_center_x).abs() < 1e-6);
        // The top edge sees about 2.4 screen heights of ground north.
        let top = t
            .screen_to_ground(GpuiPoint {
                x: px(400.0),
                y: px(0.0),
            })
            .unwrap();
        let screens = (top.y - c.y) * t.pixels_per_meter_y / 600.0;
        assert!((2.0..3.0).contains(&screens), "{screens}");
        assert!(t.mercator_max_y > c.y + 2.0 * 600.0 / t.pixels_per_meter_y);
    }

    #[test]
    fn pitch_is_capped() {
        assert_eq!(view(89.0, 0.0).pitch_deg, MAX_PITCH_DEG);
        assert_eq!(view(-5.0, 0.0).pitch_deg, 0.0);
        assert_eq!(view(0.0, -90.0).bearing_deg, 270.0);
    }

    #[test]
    fn tilted_zoom_keeps_the_ground_under_the_pointer() {
        let mut t = view(50.0, 20.0);
        let at = GpuiPoint {
            x: px(150.0),
            y: px(120.0),
        };
        let before = t.screen_to_ground(at).unwrap();
        t.zoom_at_point(at, 1.3);
        let after = t.screen_to_ground(at).unwrap();
        assert!((before.x - after.x).abs() < 0.01 && (before.y - after.y).abs() < 0.01);
        let mut d = view(50.0, 20.0);
        let to = GpuiPoint {
            x: px(500.0),
            y: px(400.0),
        };
        d.drag_ground(at, to);
        let moved = d.screen_to_ground(to).unwrap();
        assert!((moved.x - before.x).abs() < 0.05 && (moved.y - before.y).abs() < 0.05);
    }

    #[test]
    fn mercator_to_lat_lon_clamps_longitude_past_the_antimeridian() {
        let at = mercator_to_lat_lon(Mercator::new(MERCATOR_HALF_WORLD_M * 1.5, 0.0));
        assert_eq!(at.lon, 180.0);
        let at = mercator_to_lat_lon_wrapped(Mercator::new(MERCATOR_HALF_WORLD_M * 1.5, 0.0));
        assert!((at.lon - -90.0).abs() < 1e-9);
    }

    #[test]
    fn mercator_round_trips_over_a_grid() {
        let lats = [
            -85.0, -80.0, -60.0, -33.9, -1e-6, 0.0, 1e-6, 0.5, 35.0, 51.5, 70.0, 85.0,
        ];
        let lons = [
            -180.0,
            -179.999999,
            -179.5,
            -120.0,
            -0.000001,
            0.0,
            0.5,
            90.0,
            179.5,
            179.999999,
            180.0,
        ];
        for &lat in &lats {
            for &lon in &lons {
                let m = lat_lon_to_mercator(LatLon::new(lat, lon));
                let back = mercator_to_lat_lon(m);
                assert!(
                    (lat - back.lat).abs() < 1e-7 && (lon - back.lon).abs() < 1e-7,
                    "({lat}, {lon}) -> ({}, {})",
                    back.lat,
                    back.lon
                );
            }
        }
    }

    #[test]
    fn mercator_clamps_beyond_the_poles() {
        let y_max = lat_lon_to_mercator(LatLon::new(85.051128779807, 0.0)).y;
        let y_over = lat_lon_to_mercator(LatLon::new(89.9, 0.0)).y;
        assert_eq!(y_max, y_over);
        let at = mercator_to_lat_lon(Mercator::new(0.0, y_over));
        assert!((at.lat - 85.051128779807).abs() < 1e-6);
    }

    #[test]
    fn longitude_maps_to_x_and_latitude_to_y() {
        // Longitude drives x, latitude drives y: the order the two types
        // exist to keep straight.
        let east = lat_lon_to_mercator(LatLon::new(0.0, 180.0));
        assert!((east.x - MERCATOR_HALF_WORLD_M).abs() < 1e-6);
        assert!(east.y.abs() < 1e-6);
        let north = lat_lon_to_mercator(LatLon::new(45.0, 0.0));
        assert!(north.x.abs() < 1e-6);
        assert!(north.y > 5.0e6);
        let back = mercator_to_lat_lon(Mercator::new(MERCATOR_HALF_WORLD_M / 2.0, 0.0));
        assert!((back.lon - 90.0).abs() < 1e-9 && back.lat.abs() < 1e-9);
    }

    #[test]
    fn non_finite_input_projects_to_the_origin() {
        let m = lat_lon_to_mercator(LatLon::new(f64::NAN, f64::NAN));
        assert_eq!((m.x, m.y), (0.0, 0.0));
        let at = mercator_to_lat_lon(Mercator::new(f64::NAN, f64::NAN));
        assert_eq!((at.lat, at.lon), (0.0, 0.0));
    }

    #[test]
    fn validate_coords_keeps_the_position_or_rejects_it() {
        let ok = LatLon::new(40.0, -74.0);
        assert_eq!(validate_coords(ok), Some(ok));
        assert_eq!(validate_coords(LatLon::new(91.0, 0.0)), None);
        assert_eq!(validate_coords(LatLon::new(0.0, 181.0)), None);
        assert_eq!(validate_coords(LatLon::new(f64::NAN, 0.0)), None);
        // A swapped pair is only caught when a value does not fit the other range.
        assert_eq!(validate_coords(LatLon::new(120.0, -74.0)), None);
    }

    #[test]
    fn geo_bounds_contains_center_and_extend() {
        let b = GeoBounds::new(10.0, 20.0, 30.0, 50.0);
        assert!(b.contains(LatLon::new(15.0, 40.0)));
        assert!(!b.contains(LatLon::new(40.0, 15.0)));
        assert_eq!(b.center(), LatLon::new(15.0, 40.0));

        let mut grown = None;
        GeoBounds::extend(&mut grown, LatLon::new(1.0, 2.0));
        assert_eq!(grown, Some(GeoBounds::new(1.0, 1.0, 2.0, 2.0)));
        GeoBounds::extend(&mut grown, LatLon::new(-3.0, 5.0));
        GeoBounds::extend(&mut grown, LatLon::new(0.0, -1.0));
        assert_eq!(grown, Some(GeoBounds::new(-3.0, 1.0, -1.0, 5.0)));
    }

    #[test]
    fn projector_agrees_with_mercator_to_screen() {
        let t = CoordinateTransform::new(
            LatLon::new(40.7128, -74.0060),
            12.0,
            size(px(800.0), px(600.0)),
        );
        let p = t.projector();
        let c = lat_lon_to_mercator(LatLon::new(40.7128, -74.0060));
        for (dx, dy) in [
            (0.0, 0.0),
            (1.0, -1.0),
            (-1234.5, 987.25),
            (20_000.0, 15_000.0),
            (-1.0e6, 1.0e6),
        ] {
            let at = Mercator::new(c.x + dx, c.y + dy);
            let a = t.mercator_to_screen(at);
            let (bx, by) = p.to_screen(at.x, at.y);
            assert!((a.x.as_f32() - bx).abs() < 1e-3, "x at ({dx}, {dy})");
            assert!((a.y.as_f32() - by).abs() < 1e-3, "y at ({dx}, {dy})");
        }
    }

    #[test]
    fn zoom_can_go_past_20_up_to_max() {
        let mut t =
            CoordinateTransform::new(LatLon::new(40.0, -74.0), 19.0, size(px(800.0), px(600.0)));
        t.zoom_to(22.0);
        assert_eq!(t.zoom_level, 22.0);
        t.zoom_at_point(gpui::point(px(100.0), px(100.0)), 10.0);
        assert_eq!(t.zoom_level, MAX_MAP_ZOOM);
        assert_eq!(t.tile_zoom_level(), 23);
    }

    #[test]
    fn test_coordinate_conversion() {
        let screen_size = size(px(800.0), px(600.0));
        let transform = CoordinateTransform::new(LatLon::new(40.7128, -74.0060), 10.0, screen_size);

        let screen_center = transform.geo_to_screen(LatLon::new(40.7128, -74.0060));
        assert!((screen_center.x.as_f32() - 400.0).abs() < 1.0);
        assert!((screen_center.y.as_f32() - 300.0).abs() < 1.0);

        let original = LatLon::new(40.7500, -73.9000);
        let screen_point = transform.geo_to_screen(original);
        let converted = transform.screen_to_geo(screen_point);

        assert!((converted.lat - original.lat).abs() < 0.001);
        assert!((converted.lon - original.lon).abs() < 0.001);
    }

    #[test]
    fn the_centre_round_trips_through_the_transform() {
        let t = CoordinateTransform::new(LatLon::new(12.5, 99.25), 8.0, size(px(640.0), px(480.0)));
        assert_eq!(t.center(), LatLon::new(12.5, 99.25));
        let m = lat_lon_to_mercator(t.center());
        assert_eq!((m.x, m.y), (t.mercator_center_x, t.mercator_center_y));
    }

    #[test]
    fn test_screen_to_mercator_round_trip() {
        let screen_size = size(px(800.0), px(600.0));
        let transform = CoordinateTransform::new(LatLon::new(40.7128, -74.0060), 12.0, screen_size);

        // Offsets from the viewport's own mercator center, not absolute
        // mercator coordinates: real map viewports are always centered near
        // their content, so this exercises the round trip at a screen-pixel
        // magnitude the f32 `Pixels` type can represent precisely.
        let original = Mercator::new(
            transform.mercator_center_x + 100.0,
            transform.mercator_center_y - 50.0,
        );
        let screen_point = transform.mercator_to_screen(original);
        let Mercator { x: mx, y: my } = transform.screen_to_mercator(screen_point);

        assert!(
            (mx - original.x).abs() < 0.01,
            "mx: {} vs {}",
            mx,
            original.x
        );
        assert!(
            (my - original.y).abs() < 0.01,
            "my: {} vs {}",
            my,
            original.y
        );
    }

    fn fit(
        min_lat: f64,
        max_lat: f64,
        min_lon: f64,
        max_lon: f64,
        w: f64,
        h: f64,
    ) -> (LatLon, f64) {
        fit_bounds_to_viewport(GeoBounds::new(min_lat, max_lat, min_lon, max_lon), w, h)
    }

    #[test]
    fn fit_bounds_centers_on_the_bbox_midpoint() {
        let (center, zoom) = fit(40.0, 41.0, -74.5, -73.5, 800.0, 600.0);
        assert!((center.lat - 40.5).abs() < 1e-9);
        assert!((center.lon - (-74.0)).abs() < 1e-9);
        assert!((1.0..=18.0).contains(&zoom));
    }

    #[test]
    fn fit_bounds_zoom_clamped_to_max_for_a_tiny_bbox() {
        let (_, zoom) = fit(40.7127, 40.7129, -74.0061, -74.0059, 800.0, 600.0);
        assert!((zoom - 18.0).abs() < 1e-9);
    }

    #[test]
    fn fit_bounds_zoom_clamped_to_min_for_a_huge_bbox() {
        let (_, zoom) = fit(-85.0, 85.0, -180.0, 180.0, 800.0, 600.0);
        assert!((zoom - 1.0).abs() < 1e-9);
    }

    #[test]
    fn fit_bounds_degenerate_single_point_does_not_panic_and_centers_correctly() {
        let (center, zoom) = fit(40.7128, 40.7128, -74.0060, -74.0060, 800.0, 600.0);
        assert!((center.lat - 40.7128).abs() < 1e-9);
        assert!((center.lon - (-74.0060)).abs() < 1e-9);
        assert!(zoom.is_finite());
        // Centred on the point at an editing zoom, not zoomed out to ~z16.
        assert!((zoom - POINT_ZOOM).abs() < 1e-9);
    }

    #[test]
    fn fit_bounds_zero_extent_never_zooms_out_below_editing_zoom() {
        // Whatever the window size, a point is centred at z19.
        for (w, h) in [(300.0, 200.0), (800.0, 600.0), (3000.0, 2000.0)] {
            let (_, zoom) = fit(10.0, 10.0, 20.0, 20.0, w, h);
            assert!(zoom >= 19.0, "{w}x{h} gave z{zoom}");
        }
    }

    #[test]
    fn fit_bounds_degenerate_zero_height_only() {
        // Same latitude, distinct longitudes: only the longitude axis sets
        // the zoom.
        let (center, zoom) = fit(40.0, 40.0, -75.0, -73.0, 800.0, 600.0);
        assert!((center.lat - 40.0).abs() < 1e-9);
        assert!((center.lon - (-74.0)).abs() < 1e-9);
        assert!(zoom.is_finite());
    }

    #[test]
    fn fit_bounds_a_flat_short_line_fits_by_its_length_not_a_padded_kilometre() {
        // A way 20 m long and exactly horizontal must not be padded to 1 km
        // tall (z16).
        let (_, zoom) = fit(40.712, 40.712, -74.0062, -74.0060, 800.0, 600.0);
        assert!((zoom - 18.0).abs() < 1e-9, "z{zoom}");
        // Likewise exactly vertical.
        let (_, zoom) = fit(40.7120, 40.7122, -74.006, -74.006, 800.0, 600.0);
        assert!((zoom - 18.0).abs() < 1e-9, "z{zoom}");
    }
}
