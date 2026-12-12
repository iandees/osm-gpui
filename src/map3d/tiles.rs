//! Which raster tiles a tilted view draws: a quadtree walk that splits a tile
//! only while it is too coarse for how close it is, so the near ground gets
//! the view's tile zoom and the far ground coarser tiles.

use crate::coordinates::Mercator;
use crate::tiles::{tiles_covering, TileCoord};
use crate::viewport::Viewport;

/// Most tiles one tilted view draws; past it no tile is split further.
pub const MAX_TILES: usize = 320;

/// How many zoom levels above the view's tile zoom the walk starts from:
/// the far edge at the pitch cap needs about 1.3 levels less.
const ROOT_LEVELS_UP: u32 = 4;

/// The tiles to draw for `viewport`, coarse to fine (so a parent drawn as a
/// fallback is covered by its children). `tile_zoom` is the zoom the flat
/// map would use at the centre; `min_zoom`/`max_zoom` bound the source;
/// `offset` is where the imagery is painted relative to its tiles.
pub fn select(
    viewport: &Viewport,
    tile_zoom: u32,
    min_zoom: u32,
    max_zoom: u32,
    offset: Mercator,
) -> Vec<TileCoord> {
    let proj = viewport.projector();
    let camera = proj.camera();
    let (cx, cy) = proj.center();
    let (ppm, _) = proj.pixels_per_meter();
    let size = viewport.transform.screen_size;
    let (w, h) = (f64::from(size.width), f64::from(size.height));
    let root_zoom = tile_zoom.saturating_sub(ROOT_LEVELS_UP).max(min_zoom);

    let mut out: Vec<TileCoord> = Vec::new();
    let mut stack: Vec<TileCoord> =
        tiles_covering(viewport.mercator_view_rect(), offset, root_zoom);
    // Depth-first, but emitted tiles are sorted by zoom at the end.
    while let Some(t) = stack.pop() {
        let r = t.mercator_bounds();
        let corners = [
            (r.min_x, r.min_y),
            (r.max_x, r.min_y),
            (r.max_x, r.max_y),
            (r.min_x, r.max_y),
        ]
        .map(|(x, y)| (x + offset.x, y + offset.y));
        // Off screen if every corner is past the same edge. (Points behind
        // the eye land far below the screen, so this holds for them too.)
        let pts = corners.map(|(x, y)| {
            let (sx, sy) = proj.to_screen(x, y);
            (f64::from(sx), f64::from(sy))
        });
        if pts.iter().all(|p| p.0 < 0.0)
            || pts.iter().all(|p| p.0 > w)
            || pts.iter().all(|p| p.1 < 0.0)
            || pts.iter().all(|p| p.1 > h)
        {
            continue;
        }
        // The finest zoom any part of the tile needs: the view's tile zoom
        // scaled by how much nearer than the centre its nearest point is.
        let nearest = corners
            .iter()
            .map(|&(x, y)| camera.project((x - cx) * ppm, (y - cy) * ppm, 0.0).2)
            .fold(f64::INFINITY, f64::min);
        let scale = camera.d / nearest.max(camera.d * 0.02);
        let wanted = (f64::from(tile_zoom) + scale.log2())
            .round()
            .clamp(f64::from(min_zoom), f64::from(max_zoom)) as u32;
        let budget_left = out.len() + stack.len() + 4 <= MAX_TILES;
        if t.z < wanted && budget_left {
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                stack.push(TileCoord::new(t.x * 2 + dx, t.y * 2 + dy, t.z + 1));
            }
        } else {
            out.push(t);
        }
    }
    out.sort_by_key(|t| t.z);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinates::LatLon;
    use gpui::{px, size};

    fn view(pitch: f64) -> Viewport {
        let mut v = Viewport::new(
            LatLon::new(44.979, -93.2585),
            17.5,
            size(px(1400.0), px(900.0)),
        );
        v.set_camera(pitch, 0.0);
        v
    }

    #[test]
    fn a_flat_view_gets_its_tile_zoom_everywhere() {
        let v = view(0.0);
        let tiles = select(&v, 18, 0, 19, Mercator::new(0.0, 0.0));
        assert!(tiles.iter().all(|t| t.z == 18), "{tiles:?}");
        // The same tiles the flat layer would draw.
        let flat = tiles_covering(v.mercator_view_rect(), Mercator::new(0.0, 0.0), 18);
        assert_eq!(tiles.len(), flat.len());
    }

    #[test]
    fn a_tilted_view_is_coarser_far_away_and_bounded() {
        let tiles = select(&view(60.0), 18, 0, 19, Mercator::new(0.0, 0.0));
        let zooms: std::collections::BTreeSet<u32> = tiles.iter().map(|t| t.z).collect();
        assert!(zooms.len() >= 2, "{zooms:?}");
        assert!(*zooms.iter().next().unwrap() < 18);
        assert!(tiles.len() <= MAX_TILES);
        // Sorted coarse to fine.
        assert!(tiles.windows(2).all(|p| p[0].z <= p[1].z));
        // The near ground is no coarser than the flat view's.
        assert!(zooms.contains(&18) || zooms.contains(&19));
    }

    #[test]
    fn tiles_do_not_overlap_and_tile_counts_stay_small() {
        let tiles = select(&view(45.0), 18, 0, 19, Mercator::new(0.0, 0.0));
        for a in &tiles {
            for b in &tiles {
                if a == b || a.z >= b.z {
                    continue;
                }
                let shift = b.z - a.z;
                let inside = b.x >> shift == a.x && b.y >> shift == a.y;
                assert!(!inside, "{a:?} contains {b:?}");
            }
        }
        assert!(tiles.len() < 120, "{}", tiles.len());
    }
}
