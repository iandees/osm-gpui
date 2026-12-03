//! The wedges that show which way a node faces; see [`view_direction`].

use super::*;
use crate::layers::view_direction::{
    bearing_to_screen, same_direction, wedge_outline, wedge_radius, WEDGE_HALF_ANGLE, WEDGE_HALO,
    WEDGE_HALO_RGBA, WEDGE_RGBA,
};

impl OsmLayer {
    /// The unit screen vectors (y down) node `id` faces, its `Forward` and
    /// `Backward` facings resolved against the ways it is on. `at` is the
    /// node's view-local position, `viewport` places its neighbours.
    pub(super) fn view_directions(
        &self,
        viewport: &Viewport,
        id: NodeId,
        at: Point<Pixels>,
    ) -> Vec<(f32, f32)> {
        let Some(facings) = self.derived.node_cache.directions.get(&id) else {
            return Vec::new();
        };
        let mut out: Vec<(f32, f32)> = Vec::new();
        let mut add = |d: (f32, f32)| {
            if !out.iter().any(|&o| same_direction(o, d)) {
                out.push(d);
            }
        };
        let (forward, backward) = (
            facings.contains(&Facing::Forward),
            facings.contains(&Facing::Backward),
        );
        for f in facings.iter() {
            if let Facing::Bearing(b) = *f {
                add(bearing_to_screen(b));
            }
        }
        if !(forward || backward) {
            return out;
        }
        // A sign facing forward traffic faces back the way that traffic
        // comes from: towards the previous node, and the next for backward.
        for wi in self.derived.node_to_ways.ways(id) {
            let verts = &self.derived.way_vertices[wi];
            for (i, &(vid, _, _)) in verts.iter().enumerate() {
                if vid != id {
                    continue;
                }
                let prev = (forward && i > 0).then(|| verts[i - 1]);
                let next = verts.get(i + 1).filter(|_| backward).copied();
                for (nid, mx, my) in prev.into_iter().chain(next) {
                    let mut p = viewport.mercator_to_screen(Mercator::new(mx, my));
                    if !is_point_valid(p) {
                        continue;
                    }
                    p += self.drag_preview_offset(nid);
                    let (dx, dy) = (f32::from(p.x - at.x), f32::from(p.y - at.y));
                    let len = (dx * dx + dy * dy).sqrt();
                    if len > 0.5 {
                        add((dx / len, dy / len));
                    }
                }
            }
        }
        out
    }

    /// Paint a wedge for each direction of every shown node that faces
    /// somewhere, under the node markers (which are painted after).
    pub(super) fn paint_viewfields(
        &self,
        viewport: &Viewport,
        bounds: Bounds<Pixels>,
        window: &mut Window,
    ) {
        let directions = &self.derived.node_cache.directions;
        if directions.is_empty() {
            return;
        }
        let zoom = viewport.zoom_level();
        let pins = self.pins();
        // Below the zoom where tagged nodes show, only a selected node does.
        let zoomed_in = zoom >= node_markers::TAGGED_MIN_ZOOM;
        if !zoomed_in && pins.nodes.is_empty() && pins.ways.is_empty() {
            return;
        }
        let (vmin_x, vmax_x, vmin_y, vmax_y) = viewport.mercator_view_bounds();
        // The wedges reach past the view edge by their radius.
        let radius = wedge_radius(zoom);
        let pad = (viewport.screen_to_mercator(point(px(radius), px(0.0))).x
            - viewport.screen_to_mercator(point(px(0.0), px(0.0))).x)
            .abs();
        let origin = bounds.origin;
        let (mut halo, mut halo_bounds) = (None, EMPTY_BOUNDS);
        let (mut fill, mut fill_bounds) = (None, EMPTY_BOUNDS);
        for &id in directions.keys() {
            let Some(&idx) = self.derived.node_cache.index_by_id.get(&id) else {
                continue;
            };
            if self.node_hidden_at(idx) {
                continue;
            }
            let (_, mx, my) = self.derived.node_cache.flat[idx];
            if mx < vmin_x - pad || mx > vmax_x + pad || my < vmin_y - pad || my > vmax_y + pad {
                continue;
            }
            if !self.node_form_at(&pins, idx, id, zoom).is_shown() {
                continue;
            }
            let mut sp = viewport.mercator_to_screen(Mercator::new(mx, my));
            if !is_point_valid(sp) {
                continue;
            }
            sp += self.drag_preview_offset(id);
            let apex = (f32::from(sp.x + origin.x), f32::from(sp.y + origin.y));
            for dir in self.view_directions(viewport, id, sp) {
                // The halo: a slightly larger wedge whose point sits a little
                // behind the node, so a light rim shows on every side.
                let back = (
                    apex.0 - dir.0 * WEDGE_HALO * 2.0,
                    apex.1 - dir.1 * WEDGE_HALO * 2.0,
                );
                let outer =
                    wedge_outline(back, dir, radius + WEDGE_HALO * 3.0, WEDGE_HALF_ANGLE + 3.0);
                push_fan(&mut halo, &mut halo_bounds, &outer);
                let inner = wedge_outline(apex, dir, radius, WEDGE_HALF_ANGLE);
                push_fan(&mut fill, &mut fill_bounds, &inner);
            }
        }
        for (path, b, color) in [
            (halo, halo_bounds, WEDGE_HALO_RGBA),
            (fill, fill_bounds, WEDGE_RGBA),
        ] {
            if let Some(mut path) = path {
                set_path_bounds(&mut path, b);
                window.paint_path(path, rgba(color));
            }
        }
    }
}

/// Fill the polygon `pts` (a fan around its first point) into `path`.
fn push_fan(
    path: &mut Option<Path<Pixels>>,
    bounds: &mut (f32, f32, f32, f32),
    pts: &[(f32, f32)],
) {
    let p = |(x, y): (f32, f32)| point(px(x), px(y));
    for w in pts[1..].windows(2) {
        push_triangle(path, bounds, p(pts[0]), p(w[0]), p(w[1]));
    }
}
