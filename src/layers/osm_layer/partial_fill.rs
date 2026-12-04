//! iD's "partial fill" for areas: a large area is filled only in a band
//! along the inside of its edges, so a forest or lake that covers the view
//! does not wash the whole map in its colour. A small one is filled in
//! full, which looks the same (the band would cover it anyway) and reuses
//! the cached triangulation.
//!
//! iD draws the band as a 60 px stroke clipped to the area (30 px at low
//! zoom), i.e. 30 px (15 px) inside the edge. gpui has no clip paths, and
//! its path rasteriser blends overlapping triangles of one path over each
//! other, so the band is built as exact, non-overlapping geometry here:
//! `area ∩ stroke(area's rings, 2 × band)`, in screen pixels, then
//! triangulated.

use i_overlay::core::fill_rule::FillRule;
use i_overlay::core::overlay_rule::OverlayRule;
use i_overlay::float::single::SingleFloatOverlay;
use i_overlay::mesh::float::stroke::offset::StrokeOffset;
use i_overlay::mesh::float::style::{LineJoin, StrokeStyle};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash};

/// Width in pixels of the band at the editing zooms.
const BAND_PX: f64 = 30.0;
/// Width in pixels of the band below `LOW_ZOOM_BELOW`.
const LOW_ZOOM_BAND_PX: f64 = 15.0;
const LOW_ZOOM_BELOW: f64 = 16.0;
/// Consecutive ring vertices closer than this many pixels are merged before
/// the band is built: they cannot change it visibly and only cost time.
const MIN_STEP_PX: f64 = 0.5;

/// `(left, top, right, bottom)` in pixels.
pub(super) type Rect = (f64, f64, f64, f64);

/// The band width in pixels at `zoom`.
pub(super) fn band_px(zoom: f64) -> f64 {
    if zoom < LOW_ZOOM_BELOW {
        LOW_ZOOM_BAND_PX
    } else {
        BAND_PX
    }
}

/// Whether an area whose bounding box is `w` by `h` pixels gets the band
/// rather than a full fill. Every point of an area no more than twice the
/// band across in some direction is within the band of an edge, so for it
/// the two are the same picture.
pub(super) fn is_partial(w: f64, h: f64, band: f64) -> bool {
    w.min(h) > 2.0 * band
}

/// Areas up to this many pixels across have their band built whole and
/// cached (see `BandCache`), so panning reuses it. Larger ones (a lake or a
/// forest zoomed far into) are clipped to the view and rebuilt every frame,
/// which keeps their cost to what is on screen.
pub(super) const MAX_CACHED_PX: f64 = 8192.0;

/// Triangles (three points each, in pixels) covering the part of the area
/// `rings` (outer ring(s) and holes in any order and orientation, even-odd,
/// not closed) within `band` pixels of its edges; with a `view`, only as
/// far as it shows there. Rings are then first clipped to `view` grown by
/// more than the band, so the edges that clipping adds only grow bands off
/// screen.
pub(super) fn band_triangles(
    rings: &[Vec<[f64; 2]>],
    band: f64,
    view: Option<Rect>,
) -> Vec<[f64; 2]> {
    let margin = 2.0 * band + 2.0;
    let rings: Vec<Vec<[f64; 2]>> = rings
        .iter()
        .map(|r| match view {
            Some(v) => dedupe(clip_ring(
                r,
                (v.0 - margin, v.1 - margin, v.2 + margin, v.3 + margin),
            )),
            None => dedupe(r.clone()),
        })
        .filter(|r| r.len() >= 3)
        .collect();
    if rings.is_empty() {
        return Vec::new();
    }
    // Mitred like an SVG stroke (miter limit 4, i.e. sharper than
    // 2·asin(1/4) ≈ 29° is bevelled), so a band turns square corners.
    let style = StrokeStyle::new(2.0 * band).line_join(LineJoin::Miter(2.0 * 0.25f64.asin()));
    let stroke = rings.stroke(style, true);
    if stroke.is_empty() {
        return Vec::new();
    }
    let shapes = rings.overlay(&stroke, OverlayRule::Intersect, FillRule::EvenOdd);

    let mut out = Vec::new();
    let mut flat: Vec<f64> = Vec::new();
    let mut holes: Vec<usize> = Vec::new();
    let mut pts: Vec<[f64; 2]> = Vec::new();
    for shape in &shapes {
        flat.clear();
        holes.clear();
        pts.clear();
        for (i, contour) in shape.iter().enumerate() {
            if i > 0 {
                holes.push(pts.len());
            }
            for &p in contour {
                flat.extend_from_slice(&p);
                pts.push(p);
            }
        }
        let Ok(tris) = earcutr::earcut(&flat, &holes, 2) else {
            continue;
        };
        out.extend(tris.into_iter().map(|i| pts[i]));
    }
    out
}

/// Bands built in earlier frames. The way pass would otherwise stroke and
/// intersect every large area again on every frame; at one zoom a pan only
/// moves a band, so it is kept relative to its area's first vertex and
/// looked up by a hash of everything else it depends on (see `band_key`).
/// Entries not used in a frame are dropped at its end.
#[derive(Default)]
pub(super) struct BandCache {
    frame: u64,
    entries: HashMap<u64, CachedBand>,
}

struct CachedBand {
    frame: u64,
    /// Triangles relative to the area's first vertex.
    tris: Vec<[f64; 2]>,
}

impl BandCache {
    pub(super) fn begin_frame(&mut self) {
        self.frame += 1;
    }

    pub(super) fn end_frame(&mut self) {
        let frame = self.frame;
        self.entries.retain(|_, e| e.frame == frame);
    }

    /// The band under `key`, placed so its area's first vertex is at
    /// `anchor`, built with `build` (in window pixels) on a miss.
    pub(super) fn band(
        &mut self,
        key: u64,
        anchor: [f64; 2],
        build: impl FnOnce() -> Vec<[f64; 2]>,
    ) -> impl Iterator<Item = [f64; 2]> + '_ {
        let frame = self.frame;
        let entry = self.entries.entry(key).or_insert_with(|| CachedBand {
            frame,
            tris: build()
                .into_iter()
                .map(|p| [p[0] - anchor[0], p[1] - anchor[1]])
                .collect(),
        });
        entry.frame = frame;
        entry
            .tris
            .iter()
            .map(move |p| [p[0] + anchor[0], p[1] + anchor[1]])
    }
}

/// Start of a `BandCache` key: the band width and the scale, which with
/// the area's vertices (hashed by the caller, positions and any drag
/// offsets) fix the band's shape.
pub(super) fn band_key(band: f64, ppm: (f64, f64)) -> DefaultHasher {
    let mut h = DefaultHasher::new();
    band.to_bits().hash(&mut h);
    ppm.0.to_bits().hash(&mut h);
    ppm.1.to_bits().hash(&mut h);
    h
}

/// Drop vertices within `MIN_STEP_PX` of the previous kept one (and the
/// last one if it is that close to the first).
fn dedupe(ring: Vec<[f64; 2]>) -> Vec<[f64; 2]> {
    let near = |a: [f64; 2], b: [f64; 2]| {
        (a[0] - b[0]).abs() < MIN_STEP_PX && (a[1] - b[1]).abs() < MIN_STEP_PX
    };
    let mut out: Vec<[f64; 2]> = Vec::with_capacity(ring.len());
    for p in ring {
        if out.last().is_none_or(|&q| !near(p, q)) {
            out.push(p);
        }
    }
    while out.len() > 1 && near(out[0], out[out.len() - 1]) {
        out.pop();
    }
    out
}

/// Sutherland–Hodgman clip of a ring to an axis-aligned rectangle. A
/// concave ring can come out with zero-width spurs along the rectangle's
/// edges; under the even-odd rule they enclose nothing.
fn clip_ring(ring: &[[f64; 2]], (l, t, r, b): Rect) -> Vec<[f64; 2]> {
    let (mut min_x, mut min_y) = (f64::INFINITY, f64::INFINITY);
    let (mut max_x, mut max_y) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
    for p in ring {
        min_x = min_x.min(p[0]);
        max_x = max_x.max(p[0]);
        min_y = min_y.min(p[1]);
        max_y = max_y.max(p[1]);
    }
    if max_x < l || min_x > r || max_y < t || min_y > b {
        return Vec::new();
    }
    if min_x >= l && max_x <= r && min_y >= t && max_y <= b {
        return ring.to_vec();
    }
    // One pass per side: `inside` tests a point, `cross` finds where the
    // segment a→b meets that side.
    let mut cur = ring.to_vec();
    let sides: [(usize, f64, bool); 4] = [(0, l, true), (0, r, false), (1, t, true), (1, b, false)];
    for (axis, edge, keep_greater) in sides {
        if cur.is_empty() {
            break;
        }
        let inside = |p: [f64; 2]| {
            if keep_greater {
                p[axis] >= edge
            } else {
                p[axis] <= edge
            }
        };
        let cross = |a: [f64; 2], b: [f64; 2]| {
            let k = (edge - a[axis]) / (b[axis] - a[axis]);
            let other = 1 - axis;
            let mut p = [0.0; 2];
            p[axis] = edge;
            p[other] = a[other] + k * (b[other] - a[other]);
            p
        };
        let mut next = Vec::with_capacity(cur.len() + 4);
        let mut prev = cur[cur.len() - 1];
        for &p in &cur {
            match (inside(prev), inside(p)) {
                (true, true) => next.push(p),
                (true, false) => next.push(cross(prev, p)),
                (false, true) => {
                    next.push(cross(prev, p));
                    next.push(p);
                }
                (false, false) => {}
            }
            prev = p;
        }
        cur = next;
    }
    cur
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(tris: &[[f64; 2]]) -> f64 {
        tris.chunks(3)
            .map(|t| {
                let [a, b, c] = [t[0], t[1], t[2]];
                ((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])).abs() / 2.0
            })
            .sum()
    }

    fn square(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<[f64; 2]> {
        vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]]
    }

    /// Even-odd point-in-polygon over all rings.
    fn inside(rings: &[Vec<[f64; 2]>], p: [f64; 2]) -> bool {
        let mut c = false;
        for r in rings {
            let mut j = r.len() - 1;
            for i in 0..r.len() {
                let (a, b) = (r[i], r[j]);
                if (a[1] > p[1]) != (b[1] > p[1])
                    && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0]
                {
                    c = !c;
                }
                j = i;
            }
        }
        c
    }

    const VIEW: Rect = (0.0, 0.0, 1000.0, 800.0);

    #[test]
    fn small_areas_are_filled_in_full() {
        assert!(!is_partial(60.0, 500.0, 30.0));
        assert!(!is_partial(500.0, 40.0, 30.0));
        assert!(is_partial(61.0, 61.0, 30.0));
    }

    #[test]
    fn band_of_a_square_is_its_inner_ring() {
        let rings = vec![square(100.0, 100.0, 500.0, 500.0)];
        let tris = band_triangles(&rings, 30.0, Some(VIEW));
        let expected = 400.0 * 400.0 - 340.0 * 340.0;
        assert!(
            (area(&tris) - expected).abs() < expected * 0.01,
            "{} vs {expected}",
            area(&tris)
        );
        // The middle is left empty.
        for t in tris.chunks(3) {
            let cx = (t[0][0] + t[1][0] + t[2][0]) / 3.0;
            let cy = (t[0][1] + t[1][1] + t[2][1]) / 3.0;
            assert!(!(cx > 135.0 && cx < 465.0 && cy > 135.0 && cy < 465.0));
        }
    }

    #[test]
    fn holes_get_a_band_on_the_area_side() {
        let rings = vec![
            square(100.0, 100.0, 700.0, 700.0),
            // Hole, wound the same way as the outer ring: even-odd decides.
            square(300.0, 300.0, 500.0, 500.0),
        ];
        let tris = band_triangles(&rings, 30.0, Some(VIEW));
        let outer = 600.0 * 600.0 - 540.0 * 540.0;
        let hole = 260.0 * 260.0 - 200.0 * 200.0;
        let expected = outer + hole;
        assert!(
            (area(&tris) - expected).abs() < expected * 0.01,
            "{} vs {expected}",
            area(&tris)
        );
    }

    #[test]
    fn area_covering_the_view_draws_nothing_on_screen() {
        let rings = vec![square(-1.0e7, -1.0e7, 1.0e7, 1.0e7)];
        let tris = band_triangles(&rings, 30.0, Some(VIEW));
        for p in &tris {
            assert!(p[0] < VIEW.0 || p[0] > VIEW.2 || p[1] < VIEW.1 || p[1] > VIEW.3);
        }
    }

    #[test]
    fn area_off_one_side_bands_only_its_visible_edge() {
        // Left edge at x = 200, everything else far off screen.
        let rings = vec![square(200.0, -1.0e6, 1.0e6, 1.0e6)];
        let tris = band_triangles(&rings, 30.0, Some(VIEW));
        // Sample the view: what is covered is exactly the 30 px strip.
        for y in (5..800).step_by(50) {
            for x in (5..1000).step_by(5) {
                let p = [x as f64, y as f64];
                let covered = tris.chunks(3).any(|t| in_triangle(t, p));
                // Edges count as covered.
                assert_eq!(covered, (200..=230).contains(&x), "{p:?}");
            }
        }
    }

    fn in_triangle(t: &[[f64; 2]], p: [f64; 2]) -> bool {
        let s = |a: [f64; 2], b: [f64; 2]| {
            (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
        };
        let (d0, d1, d2) = (s(t[0], t[1]), s(t[1], t[2]), s(t[2], t[0]));
        (d0 >= 0.0 && d1 >= 0.0 && d2 >= 0.0) || (d0 <= 0.0 && d1 <= 0.0 && d2 <= 0.0)
    }

    #[test]
    fn band_stays_inside_a_concave_area() {
        // A U: two 40 px prongs, narrower than the 60 px stroke.
        let u = vec![
            [100.0, 100.0],
            [140.0, 100.0],
            [140.0, 400.0],
            [360.0, 400.0],
            [360.0, 100.0],
            [400.0, 100.0],
            [400.0, 500.0],
            [100.0, 500.0],
        ];
        let rings = vec![u];
        let tris = band_triangles(&rings, 30.0, Some(VIEW));
        assert!(!tris.is_empty());
        for t in tris.chunks(3) {
            let c = [
                (t[0][0] + t[1][0] + t[2][0]) / 3.0,
                (t[0][1] + t[1][1] + t[2][1]) / 3.0,
            ];
            assert!(inside(&rings, c), "{c:?} outside");
        }
        // The prongs (fully within the band) are filled in full.
        let prongs = 2.0 * 40.0 * 300.0;
        assert!(area(&tris) > prongs);
    }

    #[test]
    fn clip_ring_keeps_inside_rings_and_drops_outside_ones() {
        let r = square(10.0, 10.0, 20.0, 20.0);
        assert_eq!(clip_ring(&r, (0.0, 0.0, 100.0, 100.0)), r);
        assert!(clip_ring(&r, (50.0, 50.0, 100.0, 100.0)).is_empty());
        let c = clip_ring(&square(-50.0, -50.0, 50.0, 50.0), (0.0, 0.0, 100.0, 100.0));
        assert_eq!(area(&[c[0], c[1], c[2], c[0], c[2], c[3]]), 2500.0);
    }
}
