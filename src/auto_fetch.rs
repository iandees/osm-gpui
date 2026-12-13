//! Optional automatic download of OSM data once the map stops moving.
//!
//! Off by default (Settings > Editing). When on, a pan or zoom that has been
//! still for [`SETTLE_DELAY`] while zoomed in to at least [`MIN_ZOOM`]
//! downloads the visible area, unless the layer already holds all of it. The
//! area is cut along a fixed grid of tiles ([`TILE_ZOOM`]) and only tiles the
//! layer does not already hold are downloaded, one at a time, nearest the view
//! centre first. Because the grid never moves, panning never fetches the same
//! ground twice, and neighbouring downloads abut instead of overlapping. Each
//! tile goes through the same path as File > Download from OSM, so it merges
//! into the active layer, keeps local edits, respects the server's area limit
//! and shows in the status bar's transfer indicator.
//!
//! A tilted view sees ground reaching far toward the horizon, drawn smaller
//! and smaller. Only its near part is fetched: the ground drawn at least as
//! large as a flat map at [`MIN_ZOOM`] would draw it (see [`near_footprint`]).
//! The rest is barely visible, and fetching all of it would either touch
//! more than [`MAX_TILES`] tiles (and so fetch nothing) or spend the
//! requests on ground nobody is looking at.
//!
//! This module is the decision logic, free of any UI: the debounce state
//! machine ([`AutoFetch`]) and the tile choice ([`tiles_to_fetch`]).

use crate::coordinates::{
    lat_lon_to_mercator, mercator_to_lat_lon, CoordinateTransform, GeoBounds, LatLon, Mercator,
};
use crate::download_bounds::{outside_region, MercRect};
use std::time::Duration;

/// Below this zoom nothing is fetched: the view would span too much data
/// (and usually more than the server allows in one request).
pub const MIN_ZOOM: f64 = 16.0;

/// The zoom of the tile grid downloads are cut along. A tile is about 600 m
/// across at the equator, small enough to stay under the server's node limit
/// even in dense cities.
pub const TILE_ZOOM: u32 = 16;

/// The most tiles a view may touch before nothing is fetched for it, to avoid a
/// burst of requests. The whole view is skipped, not just its far tiles, so a
/// pan across a too-large view never trickles requests either.
pub const MAX_TILES: usize = 36;

/// How long the view must stay unchanged before a fetch starts.
pub const SETTLE_DELAY: Duration = Duration::from_millis(800);

/// The camera of a tilted or turned view: enough to rebuild its projection.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CameraView {
    pub center: LatLon,
    /// The map area's size in pixels.
    pub width: f32,
    pub height: f32,
    pub pitch: f64,
    pub bearing: f64,
}

/// What the map is looking at, compared to see whether it moved.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewKey {
    bounds: GeoBounds,
    zoom: f64,
    /// `None` for the plain top-down, north-up map.
    camera: Option<CameraView>,
}

impl ViewKey {
    /// A top-down, north-up view of `bounds`.
    pub fn new(bounds: GeoBounds, zoom: f64) -> Self {
        Self {
            bounds,
            zoom,
            camera: None,
        }
    }

    /// The view `t` shows, tilted and turned as it is.
    pub fn of(t: &CoordinateTransform) -> Self {
        let camera = (t.pitch_deg != 0.0 || t.bearing_deg != 0.0).then(|| CameraView {
            center: t.center(),
            width: t.screen_size.width.as_f32(),
            height: t.screen_size.height.as_f32(),
            pitch: t.pitch_deg,
            bearing: t.bearing_deg,
        });
        Self {
            bounds: t.visible_bounds(),
            zoom: t.zoom_level,
            camera,
        }
    }

    pub fn bounds(&self) -> GeoBounds {
        self.bounds
    }

    pub fn zoom(&self) -> f64 {
        self.zoom
    }
}

/// The Mercator rectangle of a lat/lon one, `None` if degenerate.
fn merc_rect(b: &GeoBounds) -> Option<MercRect> {
    let min = lat_lon_to_mercator(LatLon::new(b.min_lat, b.min_lon));
    let max = lat_lon_to_mercator(LatLon::new(b.max_lat, b.max_lon));
    let ok = [min.x, min.y, max.x, max.y].iter().all(|v| v.is_finite())
        && min.x < max.x
        && min.y < max.y;
    ok.then_some(MercRect::new(min.x, max.x, min.y, max.y))
}

/// Whether `rects` together cover all of `view`.
pub fn covers(rects: &[MercRect], view: &GeoBounds) -> bool {
    let Some(view) = merc_rect(view) else {
        // Nothing sensible to fetch for a degenerate view.
        return true;
    };
    if rects.is_empty() {
        return false;
    }
    outside_region(view, rects).dim.is_empty()
}

/// The lat/lon bounds of slippy-map tile `x`, `y` at zoom `z`.
fn tile_bounds(z: u32, x: u32, y: u32) -> GeoBounds {
    let n = f64::from(1u32 << z);
    let lon = |x: f64| x / n * 360.0 - 180.0;
    let lat = |y: f64| {
        (std::f64::consts::PI * (1.0 - 2.0 * y / n))
            .sinh()
            .atan()
            .to_degrees()
    };
    GeoBounds::new(
        lat(f64::from(y) + 1.0),
        lat(f64::from(y)),
        lon(f64::from(x)),
        lon(f64::from(x) + 1.0),
    )
}

/// The tile column and row holding `lat`, `lon` at zoom `z`.
fn tile_of(z: u32, lat: f64, lon: f64) -> (i64, i64) {
    let n = f64::from(1u32 << z);
    let lat = lat.clamp(-85.05112878, 85.05112878).to_radians();
    let x = (lon + 180.0) / 360.0 * n;
    let y = (1.0 - lat.tan().asinh() / std::f64::consts::PI) / 2.0 * n;
    (x.floor() as i64, y.floor() as i64)
}

/// The ground a tilted or turned view shows at least as large as a flat map
/// at [`MIN_ZOOM`] would, as a convex quadrilateral in Mercator metres, or
/// `None` when there is none.
///
/// Ground at depth `depth` along the view axis is drawn at zoom
/// `zoom + log2(d / depth)`, `d` being the eye's distance from the view
/// centre (the same measure the 3D map uses to pick tile zooms). Depth grows
/// steadily up the screen, so that ground is the part of the screen below one
/// row: the near band. With no tilt (only a turn) it is the whole screen.
pub fn near_footprint(camera: &CameraView, zoom: f64) -> Option<Vec<Mercator>> {
    let size = gpui::size(gpui::px(camera.width), gpui::px(camera.height));
    let t =
        CoordinateTransform::with_camera(camera.center, zoom, size, camera.pitch, camera.bearing);
    let cam = t.camera();
    let (w, h) = (f64::from(camera.width), f64::from(camera.height));
    let hh = h / 2.0;
    // `top`: the highest screen row of the band, measured up from the
    // centre. Never above the screen or (at the pitch cap, never) the horizon.
    let mut top = hh.min(cam.horizon_v() * 0.98);
    if cam.sin_p > 0.0 {
        // Deepest ground still drawn at MIN_ZOOM, and the row it is seen at
        // (`Camera::unproject` solved for the row).
        let max_depth = cam.d * (zoom - MIN_ZOOM).exp2();
        let ahead = (max_depth - cam.d) / cam.sin_p;
        top = top.min(ahead * cam.d * cam.cos_p / max_depth);
    }
    if top.is_nan() || top <= -hh {
        return None;
    }
    let y_top = (hh - top) as f32;
    let corners = [
        (0.0, h as f32),
        (w as f32, h as f32),
        (w as f32, y_top),
        (0.0, y_top),
    ];
    let poly: Vec<Mercator> = corners
        .iter()
        .filter_map(|&(x, y)| t.screen_to_ground(gpui::point(gpui::px(x), gpui::px(y))))
        .filter(|m| m.x.is_finite() && m.y.is_finite())
        .collect();
    (poly.len() >= 3).then_some(poly)
}

/// Whether the convex polygon `poly` and the rectangle `r` overlap (by more
/// than touching). Separating-axis test: they are apart only if some axis of
/// either shape has them on opposite sides.
fn polygon_meets_rect(poly: &[Mercator], r: &MercRect) -> bool {
    let rect = [
        (r.min_x, r.min_y),
        (r.max_x, r.min_y),
        (r.max_x, r.max_y),
        (r.min_x, r.max_y),
    ];
    let pts: Vec<(f64, f64)> = poly.iter().map(|m| (m.x, m.y)).collect();
    let apart_along = |ax: f64, ay: f64| {
        let span = |ps: &[(f64, f64)]| {
            ps.iter()
                .map(|&(x, y)| x * ax + y * ay)
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
                    (lo.min(v), hi.max(v))
                })
        };
        let (a0, a1) = span(&pts);
        let (b0, b1) = span(&rect);
        a1 <= b0 || b1 <= a0
    };
    if apart_along(1.0, 0.0) || apart_along(0.0, 1.0) {
        return false;
    }
    let n = pts.len();
    !(0..n).any(|i| {
        let (x0, y0) = pts[i];
        let (x1, y1) = pts[(i + 1) % n];
        apart_along(y0 - y1, x1 - x0)
    })
}

/// The lat/lon box around Mercator points.
fn geo_bounds_of(points: &[Mercator]) -> GeoBounds {
    let (mut min_x, mut max_x, mut min_y, mut max_y) = (
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
    );
    for m in points {
        min_x = min_x.min(m.x);
        max_x = max_x.max(m.x);
        min_y = min_y.min(m.y);
        max_y = max_y.max(m.y);
    }
    let min = mercator_to_lat_lon(Mercator::new(min_x, min_y));
    let max = mercator_to_lat_lon(Mercator::new(max_x, max_y));
    GeoBounds::new(min.lat, max.lat, min.lon, max.lon)
}

/// The tiles to download for the settled view, nearest its centre first:
/// those that touch the view and are not already wholly held. A tilted or
/// turned view counts only the tiles that touch its [`near_footprint`].
/// `known` is the downloaded area of the layer a download would merge into:
/// `None` when there is no such layer yet (the first download creates it),
/// `Some(&[])` for a layer that reports no downloaded area (say a file with
/// no `<bounds>`), which is left alone rather than guessed at.
pub fn tiles_to_fetch(view: &ViewKey, known: Option<&[MercRect]>) -> Vec<GeoBounds> {
    if view.zoom < MIN_ZOOM || matches!(known, Some([])) {
        return Vec::new();
    }
    let near = match &view.camera {
        Some(camera) => match near_footprint(camera, view.zoom) {
            Some(poly) => Some(poly),
            None => return Vec::new(),
        },
        None => None,
    };
    let b = near.as_deref().map_or(view.bounds, geo_bounds_of);
    if !([b.min_lat, b.max_lat, b.min_lon, b.max_lon]
        .iter()
        .all(|v| v.is_finite())
        && b.min_lat < b.max_lat
        && b.min_lon < b.max_lon)
    {
        return Vec::new();
    }
    let (x0, y1) = tile_of(TILE_ZOOM, b.min_lat, b.min_lon);
    let (x1, y0) = tile_of(TILE_ZOOM, b.max_lat, b.max_lon);
    let max_index = (1i64 << TILE_ZOOM) - 1;
    let (x0, x1) = (x0.clamp(0, max_index), x1.clamp(0, max_index));
    let (y0, y1) = (y0.clamp(0, max_index), y1.clamp(0, max_index));
    let in_box = (x1 - x0 + 1) * (y1 - y0 + 1);
    // The tiles the view touches. Judged on all of them, held or not, so
    // whether a view is fetched does not flicker as coverage grows.
    // A turned band's box holds more tiles than the band itself, but not
    // without bound.
    let box_limit = if near.is_some() {
        MAX_TILES * 16
    } else {
        MAX_TILES
    };
    if in_box > box_limit as i64 {
        return Vec::new();
    }
    let touched: Vec<GeoBounds> = (y0..=y1)
        .flat_map(|y| (x0..=x1).map(move |x| tile_bounds(TILE_ZOOM, x as u32, y as u32)))
        .filter(|tile| match &near {
            None => true,
            Some(poly) => merc_rect(tile).is_some_and(|r| polygon_meets_rect(poly, &r)),
        })
        .collect();
    if touched.len() > MAX_TILES {
        return Vec::new();
    }
    // Nearest first: to the middle of the view, or for a tilted one the
    // ground at the screen centre, which the near band holds.
    let centre = match &view.camera {
        Some(camera) => (camera.center.lat, camera.center.lon),
        None => ((b.min_lat + b.max_lat) / 2.0, (b.min_lon + b.max_lon) / 2.0),
    };
    let mut tiles: Vec<(f64, GeoBounds)> = Vec::new();
    for tile in touched {
        if known.is_some_and(|rects| covers(rects, &tile)) {
            continue;
        }
        let dlat = (tile.min_lat + tile.max_lat) / 2.0 - centre.0;
        let dlon = (tile.min_lon + tile.max_lon) / 2.0 - centre.1;
        tiles.push((dlat * dlat + dlon * dlon, tile));
    }
    tiles.sort_by(|a, b| a.0.total_cmp(&b.0));
    tiles.into_iter().map(|(_, t)| t).collect()
}

/// The debounce: tracks the last view seen and whether a settle timer is
/// running, and remembers the last view a fetch was started for so a failed
/// or empty fetch is not retried until the view changes.
#[derive(Debug, Default)]
pub struct AutoFetch {
    seen: Option<ViewKey>,
    timer_running: bool,
    attempted: Option<ViewKey>,
}

/// What a settle timer that just fired should do.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Settled {
    /// The view moved while waiting: start another timer for it.
    Wait(ViewKey),
    /// The view held still: decide whether to fetch it.
    Check(ViewKey),
    /// Already tried this view, or feature off: nothing to do.
    Nothing,
}

impl AutoFetch {
    /// Called every frame with the current view (`None` while the feature
    /// is off, which forgets everything so turning it on starts afresh).
    /// Returns the view to start a settle timer for, when one is needed.
    pub fn frame(&mut self, view: Option<ViewKey>) -> Option<ViewKey> {
        let Some(view) = view else {
            *self = Self::default();
            return None;
        };
        if self.seen == Some(view) {
            return None;
        }
        self.seen = Some(view);
        if self.timer_running {
            // The running timer will notice the move when it fires.
            return None;
        }
        self.timer_running = true;
        Some(view)
    }

    /// A settle timer that was started for `started` fired.
    pub fn timer_fired(&mut self, started: ViewKey) -> Settled {
        self.timer_running = false;
        let Some(now) = self.seen else {
            return Settled::Nothing;
        };
        if now != started {
            self.timer_running = true;
            return Settled::Wait(now);
        }
        if self.attempted == Some(now) {
            return Settled::Nothing;
        }
        Settled::Check(now)
    }

    /// A download was started for `view`.
    pub fn attempted(&mut self, view: ViewKey) {
        self.attempted = Some(view);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(lat: f64, zoom: f64) -> ViewKey {
        ViewKey::new(GeoBounds::new(lat, lat + 0.002, 10.0, 10.003), zoom)
    }

    fn should_fetch(v: &ViewKey, known: Option<&[MercRect]>) -> bool {
        !tiles_to_fetch(v, known).is_empty()
    }

    fn rect(b: GeoBounds) -> MercRect {
        merc_rect(&b).unwrap()
    }

    #[test]
    fn nothing_is_fetched_below_the_minimum_zoom() {
        assert!(!should_fetch(&view(50.0, 15.9), None));
        assert!(should_fetch(&view(50.0, 16.0), None));
    }

    #[test]
    fn a_missing_layer_is_fetched_but_one_with_unknown_coverage_is_left_alone() {
        let v = view(50.0, 17.0);
        assert!(should_fetch(&v, None));
        assert!(!should_fetch(&v, Some(&[])));
    }

    #[test]
    fn a_fully_covered_view_is_not_fetched_again() {
        let v = view(50.0, 17.0);
        let around = rect(GeoBounds::new(49.9, 50.1, 9.9, 10.1));
        assert!(!should_fetch(&v, Some(&[around])));
    }

    #[test]
    fn a_partly_covered_view_is_fetched() {
        let v = view(50.0, 17.0);
        let half = rect(GeoBounds::new(49.9, 50.001, 9.9, 10.1));
        assert!(should_fetch(&v, Some(&[half])));
        let elsewhere = rect(GeoBounds::new(40.0, 40.1, 9.99, 10.01));
        assert!(should_fetch(&v, Some(&[elsewhere])));
    }

    #[test]
    fn two_rectangles_that_together_cover_the_view_count_as_covered() {
        let v = view(50.0, 17.0);
        let west = rect(GeoBounds::new(49.9, 50.1, 9.9, 10.0015));
        let east = rect(GeoBounds::new(49.9, 50.1, 10.0015, 10.1));
        assert!(!should_fetch(&v, Some(&[west, east])));
        // A gap between them is not covered.
        let east_far = rect(GeoBounds::new(49.9, 50.1, 10.002, 10.1));
        assert!(should_fetch(&v, Some(&[west, east_far])));
    }

    fn wide_view(lat: f64, lon: f64) -> ViewKey {
        ViewKey::new(GeoBounds::new(lat, lat + 0.008, lon, lon + 0.012), 17.0)
    }

    #[test]
    fn tiles_cover_the_view_without_overlapping() {
        let v = wide_view(50.0, 10.0);
        let tiles = tiles_to_fetch(&v, None);
        assert!(tiles.len() > 1 && tiles.len() <= MAX_TILES);
        let rects: Vec<MercRect> = tiles.iter().map(|t| rect(*t)).collect();
        assert!(covers(&rects, &v.bounds()));
        for (i, a) in rects.iter().enumerate() {
            for b in &rects[i + 1..] {
                let overlap_x = a.min_x.max(b.min_x) < a.max_x.min(b.max_x) - 1e-6;
                let overlap_y = a.min_y.max(b.min_y) < a.max_y.min(b.max_y) - 1e-6;
                assert!(!(overlap_x && overlap_y), "tiles overlap");
            }
        }
    }

    #[test]
    fn the_tile_nearest_the_view_centre_comes_first() {
        let v = wide_view(50.0, 10.0);
        let tiles = tiles_to_fetch(&v, None);
        let first = tiles[0];
        assert!(first.min_lat <= 50.004 && 50.004 <= first.max_lat);
        assert!(first.min_lon <= 10.006 && 10.006 <= first.max_lon);
    }

    #[test]
    fn once_the_tiles_are_held_nothing_is_left_and_a_pan_fetches_only_the_new_edge() {
        let v = wide_view(50.0, 10.0);
        let held: Vec<MercRect> = tiles_to_fetch(&v, None).iter().map(|t| rect(*t)).collect();
        assert!(tiles_to_fetch(&v, Some(&held)).is_empty());
        // Panned east by a little: only tiles not already held are wanted.
        let panned = wide_view(50.0, 10.004);
        let more = tiles_to_fetch(&panned, Some(&held));
        assert!(!more.is_empty());
        for t in &more {
            let r = rect(*t);
            assert!(!held
                .iter()
                .any(|h| (h.min_x - r.min_x).abs() < 1e-6 && (h.min_y - r.min_y).abs() < 1e-6));
        }
    }

    #[test]
    fn a_view_touching_more_than_the_limit_is_skipped_even_when_mostly_held() {
        // About 12 x 6 tiles at this latitude.
        let v = ViewKey::new(GeoBounds::new(50.0, 50.02, 10.0, 10.07), 16.0);
        assert!(tiles_to_fetch(&v, None).is_empty());
        let all = ViewKey::new(GeoBounds::new(40.0, 60.0, 0.0, 20.0), 16.0);
        let held = [rect(GeoBounds::new(40.0, 60.0, 0.0, 20.0))];
        assert!(tiles_to_fetch(&all, Some(&held)).is_empty());
        // One screenful fits.
        let ok = ViewKey::new(GeoBounds::new(50.0, 50.01, 10.0, 10.02), 16.0);
        assert!(!tiles_to_fetch(&ok, None).is_empty());
    }

    #[test]
    fn a_huge_view_is_not_tiled() {
        let v = ViewKey::new(GeoBounds::new(40.0, 50.0, 0.0, 10.0), 17.0);
        assert!(tiles_to_fetch(&v, None).is_empty());
    }

    fn transform(zoom: f64, pitch: f64, bearing: f64) -> CoordinateTransform {
        CoordinateTransform::with_camera(
            LatLon::new(44.979, -93.2585),
            zoom,
            gpui::size(gpui::px(1400.0), gpui::px(900.0)),
            pitch,
            bearing,
        )
    }

    /// Whether some tile in `tiles` holds the ground seen at screen `x`, `y`.
    fn fetched_at(tiles: &[GeoBounds], t: &CoordinateTransform, x: f32, y: f32) -> bool {
        let m = t
            .screen_to_ground(gpui::point(gpui::px(x), gpui::px(y)))
            .unwrap();
        let at = mercator_to_lat_lon(m);
        tiles.iter().any(|b| {
            b.min_lat <= at.lat && at.lat <= b.max_lat && b.min_lon <= at.lon && at.lon <= b.max_lon
        })
    }

    #[test]
    fn a_flat_view_is_keyed_and_tiled_as_before() {
        let t = transform(17.0, 0.0, 0.0);
        let key = ViewKey::of(&t);
        let old = ViewKey::new(t.visible_bounds(), 17.0);
        assert_eq!(key, old);
        assert_eq!(tiles_to_fetch(&key, None), tiles_to_fetch(&old, None));
    }

    #[test]
    fn a_tilted_view_too_big_to_fetch_whole_fetches_its_near_band() {
        let t = transform(16.0, 60.0, 0.0);
        // Its whole footprint, as the flat logic would take it: too many.
        let whole = ViewKey::new(t.visible_bounds(), 16.0);
        assert!(tiles_to_fetch(&whole, None).is_empty());
        let tiles = tiles_to_fetch(&ViewKey::of(&t), None);
        assert!(!tiles.is_empty() && tiles.len() <= MAX_TILES);
        // The bottom of the screen is fetched.
        assert!(fetched_at(&tiles, &t, 700.0, 895.0));
        assert!(fetched_at(&tiles, &t, 5.0, 895.0));
    }

    #[test]
    fn the_far_ground_of_a_tilted_view_is_left_out() {
        let t = transform(17.0, 60.0, 0.0);
        let tiles = tiles_to_fetch(&ViewKey::of(&t), None);
        assert!(fetched_at(&tiles, &t, 700.0, 450.0));
        assert!(fetched_at(&tiles, &t, 700.0, 895.0));
        // The top of the screen is drawn coarser than MIN_ZOOM.
        assert!(!fetched_at(&tiles, &t, 700.0, 5.0));
        // Taken whole, as a flat view would be, it touches too many tiles
        // to fetch anything at all.
        let whole = tiles_to_fetch(&ViewKey::new(t.visible_bounds(), 17.0), None);
        assert!(whole.is_empty());
        assert!(tiles.len() <= MAX_TILES, "{}", tiles.len());
    }

    #[test]
    fn the_near_band_grows_with_the_zoom() {
        let band_top = |zoom: f64| {
            let t = transform(zoom, 50.0, 0.0);
            let poly = near_footprint(&ViewKey::of(&t).camera.unwrap(), zoom).unwrap();
            // Distance north of the view centre of the band's far edge.
            let c = lat_lon_to_mercator(t.center());
            poly.iter().map(|m| m.y - c.y).fold(f64::MIN, f64::max) * t.pixels_per_meter_y
        };
        // In centre-scale pixels: at MIN_ZOOM the band ends at the centre;
        // zoomed in it reaches beyond.
        assert!(band_top(16.0).abs() < 1.0, "{}", band_top(16.0));
        assert!(band_top(17.0) > 100.0);
    }

    #[test]
    fn the_nearest_tile_to_the_view_centre_comes_first_when_tilted() {
        let t = transform(17.5, 45.0, 30.0);
        let tiles = tiles_to_fetch(&ViewKey::of(&t), None);
        assert!(!tiles.is_empty());
        assert!(fetched_at(&tiles[..1], &t, 700.0, 450.0));
    }

    #[test]
    fn a_turned_flat_view_fetches_the_tiles_under_the_screen() {
        let t = transform(17.0, 0.0, 30.0);
        let poly = near_footprint(&ViewKey::of(&t).camera.unwrap(), 17.0).unwrap();
        assert_eq!(poly.len(), 4);
        let tiles = tiles_to_fetch(&ViewKey::of(&t), None);
        for (x, y) in [(5.0, 5.0), (1395.0, 5.0), (5.0, 895.0), (1395.0, 895.0)] {
            assert!(fetched_at(&tiles, &t, x, y));
        }
        // Only those: no more than the box around the turned screen holds.
        let whole = tiles_to_fetch(&ViewKey::new(t.visible_bounds(), 17.0), None);
        assert!(tiles.len() <= whole.len());
        assert!(tiles.iter().all(|tile| whole.contains(tile)));
    }

    #[test]
    fn turning_or_tilting_changes_the_key() {
        let a = ViewKey::of(&transform(17.0, 30.0, 0.0));
        assert_ne!(a, ViewKey::of(&transform(17.0, 30.0, 10.0)));
        assert_ne!(a, ViewKey::of(&transform(17.0, 40.0, 0.0)));
    }

    #[test]
    fn polygon_and_rectangle_overlap() {
        let r = MercRect::new(0.0, 10.0, 0.0, 10.0);
        let tri = |pts: [(f64, f64); 3]| pts.map(|(x, y)| Mercator::new(x, y)).to_vec();
        assert!(polygon_meets_rect(
            &tri([(5.0, 5.0), (20.0, 5.0), (5.0, 20.0)]),
            &r
        ));
        // Boxes overlap but the diagonal edge separates them.
        assert!(!polygon_meets_rect(
            &tri([(12.0, 20.0), (20.0, 12.0), (20.0, 20.0)]),
            &r
        ));
        assert!(!polygon_meets_rect(
            &tri([(11.0, 0.0), (20.0, 0.0), (15.0, 5.0)]),
            &r
        ));
    }

    #[test]
    fn a_still_view_starts_one_timer_and_then_checks() {
        let mut a = AutoFetch::default();
        let v = view(50.0, 17.0);
        assert_eq!(a.frame(Some(v)), Some(v));
        // More frames of the same view do not start more timers.
        assert_eq!(a.frame(Some(v)), None);
        assert_eq!(a.timer_fired(v), Settled::Check(v));
    }

    #[test]
    fn a_view_that_moved_during_the_wait_restarts_it() {
        let mut a = AutoFetch::default();
        let (v1, v2, v3) = (view(50.0, 17.0), view(50.001, 17.0), view(50.002, 17.0));
        assert_eq!(a.frame(Some(v1)), Some(v1));
        assert_eq!(a.frame(Some(v2)), None);
        assert_eq!(a.frame(Some(v3)), None);
        // The first timer fires: the view is no longer v1, so wait for v3.
        assert_eq!(a.timer_fired(v1), Settled::Wait(v3));
        assert_eq!(a.frame(Some(v3)), None);
        assert_eq!(a.timer_fired(v3), Settled::Check(v3));
    }

    #[test]
    fn an_attempted_view_is_not_retried_until_it_changes() {
        let mut a = AutoFetch::default();
        let v = view(50.0, 17.0);
        a.frame(Some(v));
        assert_eq!(a.timer_fired(v), Settled::Check(v));
        a.attempted(v);
        // A frame of the same view starts nothing; if a timer ran anyway it
        // would do nothing.
        assert_eq!(a.frame(Some(v)), None);
        assert_eq!(a.timer_fired(v), Settled::Nothing);
        // Moving away and back to a fresh view checks again.
        let w = view(50.01, 17.0);
        assert_eq!(a.frame(Some(w)), Some(w));
        assert_eq!(a.timer_fired(w), Settled::Check(w));
    }

    #[test]
    fn turning_the_feature_off_forgets_the_view() {
        let mut a = AutoFetch::default();
        let v = view(50.0, 17.0);
        a.frame(Some(v));
        a.attempted(v);
        assert_eq!(a.frame(None), None);
        // Back on with the same view: it counts as new.
        assert_eq!(a.frame(Some(v)), Some(v));
        assert_eq!(a.timer_fired(v), Settled::Check(v));
    }
}
