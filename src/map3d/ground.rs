//! Flat-map geometry laid on the tilted ground.
//!
//! Lanes and area bands are built in screen pixels for a top-down map: lane
//! offsets at so many pixels per metre, a band so many pixels inside an
//! area's edge. Tilted, they are built the same way in the flat map's
//! coordinates ([`MercatorProjector::to_flat`]) and then put on the ground
//! point by point. That mapping keeps straight lines straight, so polygons
//! stay polygons; only what crosses the plane just in front of the eye is
//! clipped first.

use crate::coordinates::MercatorProjector;
use crate::road_paint::{Canvas, V};

/// The near plane, as a fraction of the eye-to-centre distance.
const NEAR: f64 = 0.05;

fn near(proj: &MercatorProjector) -> f64 {
    proj.camera().d * NEAR
}

/// `pts` (a closed polygon, flat coordinates) cut to the part in front of
/// the near plane.
pub fn clip_polygon(proj: &MercatorProjector, pts: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let n0 = near(proj);
    let depth = |p: [f64; 2]| proj.flat_depth(p[0], p[1]) - n0;
    if pts.iter().all(|&p| depth(p) >= 0.0) {
        return pts.to_vec();
    }
    let mut out = Vec::with_capacity(pts.len() + 2);
    for i in 0..pts.len() {
        let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
        let (da, db) = (depth(a), depth(b));
        if da >= 0.0 {
            out.push(a);
        }
        if (da >= 0.0) != (db >= 0.0) {
            let t = da / (da - db);
            out.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
        }
    }
    out
}

/// `pts` (a polyline, flat coordinates) as the runs in front of the near
/// plane.
pub fn clip_polyline(proj: &MercatorProjector, pts: &[[f64; 2]]) -> Vec<Vec<[f64; 2]>> {
    let n0 = near(proj);
    let depth = |p: [f64; 2]| proj.flat_depth(p[0], p[1]) - n0;
    let mut runs = Vec::new();
    let mut run: Vec<[f64; 2]> = Vec::new();
    for (i, &p) in pts.iter().enumerate() {
        let d = depth(p);
        if i > 0 {
            let a = pts[i - 1];
            let da = depth(a);
            if (da >= 0.0) != (d >= 0.0) {
                let t = da / (da - d);
                run.push([a[0] + (p[0] - a[0]) * t, a[1] + (p[1] - a[1]) * t]);
                if d < 0.0 {
                    runs.push(std::mem::take(&mut run));
                }
            }
        }
        if d >= 0.0 {
            run.push(p);
        }
    }
    if run.len() >= 2 {
        runs.push(run);
    }
    runs.retain(|r| r.len() >= 2);
    runs
}

/// A flat-map point on screen.
#[inline]
pub fn to_screen(proj: &MercatorProjector, p: [f64; 2]) -> V {
    let (x, y) = proj.flat_to_screen(p[0], p[1]);
    V(x, y)
}

/// A [`Canvas`] taking flat-map points and drawing them on the tilted
/// ground of `inner`. Stroke widths shrink with distance like the ground.
pub struct GroundCanvas<'a, C: Canvas> {
    pub inner: &'a mut C,
    pub proj: MercatorProjector,
}

impl<C: Canvas> Canvas for GroundCanvas<'_, C> {
    fn fill(&mut self, pts: &[V], colour: u32) {
        let flat: Vec<[f64; 2]> = pts
            .iter()
            .map(|p| [f64::from(p.0), f64::from(p.1)])
            .collect();
        let clipped = clip_polygon(&self.proj, &flat);
        if clipped.len() < 3 {
            return;
        }
        let screen: Vec<V> = clipped.iter().map(|&p| to_screen(&self.proj, p)).collect();
        self.inner.fill(&screen, colour);
    }

    fn stroke(&mut self, pts: &[V], width: f32, colour: u32) {
        let flat: Vec<[f64; 2]> = pts
            .iter()
            .map(|p| [f64::from(p.0), f64::from(p.1)])
            .collect();
        let d = self.proj.camera().d;
        for run in clip_polyline(&self.proj, &flat) {
            let mid = run[run.len() / 2];
            let scale = d / self.proj.flat_depth(mid[0], mid[1]).max(d * NEAR);
            let screen: Vec<V> = run.iter().map(|&p| to_screen(&self.proj, p)).collect();
            self.inner.stroke(&screen, width * scale as f32, colour);
        }
    }

    fn stage(&mut self, name: &'static str) {
        self.inner.stage(name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinates::LatLon;
    use crate::viewport::Viewport;
    use gpui::{px, size};

    fn tilted() -> MercatorProjector {
        let mut v = Viewport::new(LatLon::new(45.0, -93.0), 18.0, size(px(800.0), px(600.0)));
        v.set_camera(60.0, 30.0);
        v.projector()
    }

    #[test]
    fn flat_points_land_where_their_mercator_points_do() {
        let p = tilted();
        let (cx, cy) = p.center();
        for (dx, dy) in [(0.0, 0.0), (40.0, -25.0), (-120.0, 300.0)] {
            let (mx, my) = (cx + dx, cy + dy);
            let (fx, fy) = p.to_flat(mx, my);
            let a = p.flat_to_screen(fx, fy);
            let b = p.to_screen(mx, my);
            assert!((a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3);
        }
    }

    #[test]
    fn a_pick_ray_meets_the_ground_where_the_screen_point_is() {
        let mut v = Viewport::new(LatLon::new(45.0, -93.0), 18.0, size(px(800.0), px(600.0)));
        v.set_camera(50.0, -40.0);
        let p = v.projector();
        for (x, y) in [(400.0, 300.0), (100.0, 550.0), (700.0, 120.0)] {
            let (o, d) = p.ray(x, y);
            let t = -o[2] / d[2];
            let (gx, gy) = (o[0] + d[0] * t, o[1] + d[1] * t);
            let want = v.transform.screen_to_mercator(gpui::point(px(x), px(y)));
            assert!(
                (gx - want.x).abs() < 1e-6 && (gy - want.y).abs() < 1e-6,
                "({x}, {y}): ray meets ({gx}, {gy}), screen says ({}, {})",
                want.x,
                want.y
            );
        }
    }

    #[test]
    fn a_polygon_through_the_near_plane_is_cut_at_it() {
        let p = tilted();
        // A tall strip down the middle of the flat map, reaching far behind
        // the eye (flat y grows toward the viewer).
        let strip = [
            [390.0, 0.0],
            [410.0, 0.0],
            [410.0, 100_000.0],
            [390.0, 100_000.0],
        ];
        let clipped = clip_polygon(&p, &strip);
        assert!(clipped.len() >= 3);
        let n0 = p.camera().d * NEAR;
        for q in &clipped {
            assert!(p.flat_depth(q[0], q[1]) >= n0 - 1e-6);
        }
        // Wholly in front: unchanged.
        let small = [[390.0, 290.0], [410.0, 290.0], [410.0, 310.0]];
        assert_eq!(clip_polygon(&p, &small), small.to_vec());
    }

    #[test]
    fn a_polyline_behind_the_eye_is_dropped_and_one_through_it_is_cut() {
        let p = tilted();
        let behind = [[400.0, 50_000.0], [400.0, 60_000.0]];
        assert!(clip_polyline(&p, &behind).is_empty());
        let through = [[400.0, 300.0], [400.0, 50_000.0]];
        let runs = clip_polyline(&p, &through);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0][0], [400.0, 300.0]);
    }
}
