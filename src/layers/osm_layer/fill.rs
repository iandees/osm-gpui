use super::*;
use crate::coordinates::Mercator;

impl OsmLayer {
    /// The CPU half of the multipolygon fill pass of `render_canvas` (cull,
    /// project, emit triangles — everything but handing the path to the GPU),
    /// run through the same code, and the number of path vertices it
    /// produced. For `examples/perf_bench.rs`, which has no window.
    pub fn multipolygon_fill_cpu(&self, viewport: &Viewport, bounds: Bounds<Pixels>) -> usize {
        let view = viewport.mercator_view_bounds();
        let screen_rect = (
            f32::from(bounds.origin.x),
            f32::from(bounds.origin.y),
            f32::from(bounds.origin.x + bounds.size.width),
            f32::from(bounds.origin.y + bounds.size.height),
        );
        let mut path: Option<Path<Pixels>> = None;
        let mut min_max = (0.0, 0.0, 0.0, 0.0);
        let mut pts = Vec::new();
        let band = partial_fill::band_px(viewport.zoom_level());
        // A fresh cache: this measures building every band, the worst case.
        let mut cache = partial_fill::BandCache::default();
        for entry in self.derived.mp.entries.values() {
            if entry.style.fill.is_none() || !entry.bbox.intersects(view) {
                continue;
            }
            for polygon in &entry.polygons {
                if let Some(extent) = self.partial_extent(&polygon.bbox, viewport, band) {
                    self.push_area_band(
                        (0..polygon.ring_count()).map(|k| polygon.ring(k)),
                        viewport,
                        (bounds.origin.x, bounds.origin.y),
                        screen_rect,
                        band,
                        extent,
                        &mut cache,
                        &mut path,
                        &mut min_max,
                    );
                } else {
                    self.push_polygon_fill(
                        polygon,
                        viewport,
                        (bounds.origin.x, bounds.origin.y),
                        screen_rect,
                        &mut pts,
                        &mut path,
                        &mut min_max,
                    );
                }
            }
        }
        path.map_or(0, |p| p.vertices.len())
    }

    /// The on-screen `(width, height)` of an area with bounding box `b` if
    /// the map fills it with only a `band`-pixel strip inside its edges, or
    /// `None` if it is small enough to be filled in full (see
    /// `partial_fill`).
    pub(super) fn partial_extent(
        &self,
        b: &WayBbox,
        viewport: &Viewport,
        band: f64,
    ) -> Option<(f64, f64)> {
        let (ppm_x, ppm_y) = viewport.projector().pixels_per_meter();
        let (w, h) = ((b.max_x - b.min_x) * ppm_x, (b.max_y - b.min_y) * ppm_y);
        partial_fill::is_partial(w, h, band).then_some((w, h))
    }

    /// Append the `band`-pixel strip inside the edges of the area `rings`
    /// (outer and inner rings of `(node, x, y)` in mercator meters, not
    /// closed) to `path`, culled to `screen_rect`. `extent` is the area's
    /// size on screen, from `partial_extent`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn push_area_band<'a>(
        &self,
        rings: impl Iterator<Item = &'a [(NodeId, f64, f64)]>,
        viewport: &Viewport,
        origin: (Pixels, Pixels),
        screen_rect: (f32, f32, f32, f32),
        band: f64,
        extent: (f64, f64),
        cache: &mut partial_fill::BandCache,
        path: &mut Option<Path<Pixels>>,
        bounds_min_max: &mut (f32, f32, f32, f32),
    ) {
        use std::hash::{Hash, Hasher};
        let proj = viewport.projector();
        let mut key = partial_fill::band_key(band, proj.pixels_per_meter());
        let mut screen: Vec<Vec<[f64; 2]>> = Vec::new();
        // Tilted, the band is built on the flat map (where panning is still a
        // translation, so the cache holds) and its triangles laid on the
        // ground as they are emitted.
        let tilted = !proj.is_flat();
        for ring in rings {
            ring.len().hash(&mut key);
            let mut out = Vec::with_capacity(ring.len());
            for &(node_id, mx, my) in ring {
                let (x, y) = if tilted {
                    let (fx, fy) = proj.to_flat(mx, my);
                    (fx as f32, fy as f32)
                } else {
                    proj.to_screen(mx, my)
                };
                if !(x.is_finite() && y.is_finite()) {
                    // As for a full fill: the outline still draws.
                    return;
                }
                let d = self.drag_preview_offset(node_id);
                let (dx, dy) = (f32::from(d.x), f32::from(d.y));
                (mx.to_bits(), my.to_bits(), dx.to_bits(), dy.to_bits()).hash(&mut key);
                out.push([
                    f64::from(x + dx + f32::from(origin.0)),
                    f64::from(y + dy + f32::from(origin.1)),
                ]);
            }
            screen.push(out);
        }
        let Some(&anchor) = screen.first().and_then(|r| r.first()) else {
            return;
        };
        let (left, top, right, bottom) = screen_rect;
        let (ox, oy) = (
            f64::from(f32::from(origin.0)),
            f64::from(f32::from(origin.1)),
        );
        let mut push_screen = |t: [[f64; 2]; 3]| {
            let xs = t.map(|p| p[0] as f32);
            let ys = t.map(|p| p[1] as f32);
            if xs.iter().all(|&x| x < left)
                || xs.iter().all(|&x| x > right)
                || ys.iter().all(|&y| y < top)
                || ys.iter().all(|&y| y > bottom)
            {
                return;
            }
            let p = |i: usize| point(px(xs[i]), px(ys[i]));
            push_triangle(path, bounds_min_max, p(0), p(1), p(2));
        };
        let mut emit = |t: [[f64; 2]; 3]| {
            if !tilted {
                push_screen(t);
                return;
            }
            // Flat-map triangle (window coordinates) onto the ground.
            let local = t.map(|p| [p[0] - ox, p[1] - oy]);
            let poly = crate::map3d::ground::clip_polygon(&proj, &local);
            let on_screen: Vec<[f64; 2]> = poly
                .iter()
                .map(|&q| {
                    let (x, y) = proj.flat_to_screen(q[0], q[1]);
                    [f64::from(x) + ox, f64::from(y) + oy]
                })
                .collect();
            for i in 1..on_screen.len().saturating_sub(1) {
                push_screen([on_screen[0], on_screen[i], on_screen[i + 1]]);
            }
        };
        if extent.0.max(extent.1) > partial_fill::MAX_CACHED_PX {
            let view = if tilted {
                // The visible ground's box, on the flat map.
                let (x0, x1, y0, y1) = viewport.mercator_view_bounds();
                let (l, t) = proj.to_flat(x0, y1);
                let (r, b) = proj.to_flat(x1, y0);
                (l + ox, t + oy, r + ox, b + oy)
            } else {
                (
                    f64::from(left),
                    f64::from(top),
                    f64::from(right),
                    f64::from(bottom),
                )
            };
            let tris = partial_fill::band_triangles(&screen, band, Some(view));
            for t in tris.as_chunks::<3>().0 {
                emit(*t);
            }
        } else {
            let mut tris = cache.band(key.finish(), anchor, || {
                partial_fill::band_triangles(&screen, band, None)
            });
            while let (Some(a), Some(b), Some(c)) = (tris.next(), tris.next(), tris.next()) {
                emit([a, b, c]);
            }
        }
    }

    /// Paint a multipolygon's fill (holes left out) as a translucent wash in
    /// `color`, for the selection and hover highlights. Triangulates on the
    /// fly only when the relation's own style has no fill (the cached
    /// triangles exist only for filled styles); that's a per-selection cost,
    /// not a per-edit one.
    pub(super) fn render_area_tint(
        &self,
        viewport: &Viewport,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        entry: &MpEntry,
        color: Hsla,
        kind: HighlightKind,
    ) {
        if !entry.bbox.intersects(viewport.mercator_view_bounds()) {
            return;
        }
        let alpha = match kind {
            HighlightKind::Selected => 0.30,
            _ => 0.20,
        };
        let screen_rect = (
            f32::from(bounds.origin.x),
            f32::from(bounds.origin.y),
            f32::from(bounds.origin.x + bounds.size.width),
            f32::from(bounds.origin.y + bounds.size.height),
        );
        let mut path: Option<Path<Pixels>> = None;
        let mut min_max = EMPTY_BOUNDS;
        let mut pts = Vec::new();
        for polygon in &entry.polygons {
            if polygon.tris.is_empty() {
                // Unfilled style: triangulate this polygon just for the wash.
                let rings: Vec<Vec<(f64, f64)>> = (0..polygon.ring_count())
                    .map(|k| polygon.ring(k).iter().map(|&(_, x, y)| (x, y)).collect())
                    .collect();
                let refs: Vec<&[(f64, f64)]> = rings.iter().map(|r| r.as_slice()).collect();
                let Some(tris) = crate::multipolygon::triangulate(&refs) else {
                    continue;
                };
                let filled = MpPolygon {
                    tris,
                    ..polygon.clone()
                };
                self.push_polygon_fill(
                    &filled,
                    viewport,
                    (bounds.origin.x, bounds.origin.y),
                    screen_rect,
                    &mut pts,
                    &mut path,
                    &mut min_max,
                );
            } else {
                self.push_polygon_fill(
                    polygon,
                    viewport,
                    (bounds.origin.x, bounds.origin.y),
                    screen_rect,
                    &mut pts,
                    &mut path,
                    &mut min_max,
                );
            }
        }
        if let Some(mut path) = path {
            set_path_bounds(&mut path, min_max);
            window.paint_path(path, color.opacity(alpha));
        }
    }

    /// Project `polygon` to the screen and append its fill triangles to
    /// `path`. `screen_rect` is `(left, top, right, bottom)` of the canvas in
    /// window pixels; triangles wholly outside it are skipped, so a huge
    /// multipolygon zoomed in on costs only what is visible. A polygon with
    /// an unprojectable vertex is skipped whole (the triangle indices would
    /// no longer line up).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn push_polygon_fill(
        &self,
        polygon: &MpPolygon,
        viewport: &Viewport,
        origin: (Pixels, Pixels),
        screen_rect: (f32, f32, f32, f32),
        pts: &mut Vec<Point<Pixels>>,
        path: &mut Option<Path<Pixels>>,
        bounds_min_max: &mut (f32, f32, f32, f32),
    ) {
        pts.clear();
        for &(node_id, mx, my) in &polygon.verts {
            let mut sp = viewport.mercator_to_screen(Mercator::new(mx, my));
            if !is_point_valid(sp) {
                return;
            }
            sp += self.drag_preview_offset(node_id);
            pts.push(point(sp.x + origin.0, sp.y + origin.1));
        }
        let (left, top, right, bottom) = screen_rect;
        for t in polygon.tris.as_chunks::<3>().0 {
            let tri = [pts[t[0] as usize], pts[t[1] as usize], pts[t[2] as usize]];
            let xs = tri.map(|p| f32::from(p.x));
            let ys = tri.map(|p| f32::from(p.y));
            if xs.iter().all(|&x| x < left)
                || xs.iter().all(|&x| x > right)
                || ys.iter().all(|&y| y < top)
                || ys.iter().all(|&y| y > bottom)
            {
                continue;
            }
            push_triangle(path, bounds_min_max, tri[0], tri[1], tri[2]);
        }
    }
}
