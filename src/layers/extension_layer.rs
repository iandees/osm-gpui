//! An extension's markers: the pins an extension set with `set-markers`,
//! drawn above the data. Like the Notes layer it holds no OSM data: it is
//! not editable, never modified, and is not saved; a click on a pin is a
//! [`LayerHit::ExtensionMarker`] that the window hands back to the
//! extension.

use std::sync::{Arc, Mutex};

use gpui::{point, px, AnyElement, Bounds, Pixels, Point, Window};

use crate::extensions::runtime::Marker;
use crate::layers::paint::{circle_outline, paint_polygon, PaintFrame, PathBatch};
use crate::layers::{LayerHit, LayerId, LayerKind, MapLayer};
use crate::viewport::Viewport;

const RADIUS: f32 = 7.0;
const SELECTED_RADIUS: f32 = 9.5;
/// A marker with a heading is a smaller dot with a wedge (a camera and the
/// way it looked).
const HEADING_RADIUS: f32 = 4.5;
const WEDGE_LENGTH: f32 = 15.0;
/// Half the wedge's opening angle, in degrees.
const WEDGE_HALF_ANGLE: f32 = 22.0;
const HIT_SLOP: f32 = 3.0;
/// With more markers than this, they are drawn as small plain dots (the
/// selected one in full), which keeps the frame fast.
const DENSE_MARKERS: usize = 1500;
const DENSE_RADIUS: f32 = 3.0;
const HALO_RGBA: u32 = 0xfffffff2;
const SELECTED_HALO_RGBA: u32 = 0x1d4ed8ff;

/// The markers, shared by the layer (which draws them) and the window (which
/// replaces them when the extension asks).
#[derive(Clone, Default)]
pub struct MarkerStore(Arc<Mutex<Vec<Marker>>>);

impl MarkerStore {
    pub fn replace(&self, markers: Vec<Marker>) {
        *self.0.lock().unwrap() = markers;
    }

    pub fn len(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn with<T>(&self, f: impl FnOnce(&[Marker]) -> T) -> T {
        f(&self.0.lock().unwrap())
    }
}

pub struct ExtensionLayer {
    id: LayerId,
    name: String,
    /// The extension the markers belong to.
    extension: String,
    visible: bool,
    store: MarkerStore,
}

impl ExtensionLayer {
    pub fn new(id: LayerId, name: String, extension: String, store: MarkerStore) -> Self {
        Self {
            id,
            name,
            extension,
            visible: true,
            store,
        }
    }

    pub fn extension(&self) -> &str {
        &self.extension
    }
}

/// Fill the convex outline `ring` as a fan of triangles around `center`.
fn fan(batch: &mut PathBatch, center: (f32, f32), ring: &[(f32, f32)]) {
    let pt = |(x, y): (f32, f32)| point(px(x), px(y));
    for i in 0..ring.len() {
        let next = ring[(i + 1) % ring.len()];
        batch.triangle(pt(center), pt(ring[i]), pt(next));
    }
}

/// `pts` scaled about its first point by `1 + extra`, to give a wedge a
/// halo of roughly `extra * WEDGE_LENGTH` pixels.
fn grow_about(pts: &[(f32, f32)], extra: f32) -> Vec<(f32, f32)> {
    let (cx, cy) = pts[0];
    pts.iter()
        .map(|&(x, y)| (cx + (x - cx) * (1.0 + extra), cy + (y - cy) * (1.0 + extra)))
        .collect()
}

fn radius(m: &Marker) -> f32 {
    let base = if m.heading.is_some() {
        HEADING_RADIUS
    } else {
        RADIUS
    };
    if m.selected {
        base * SELECTED_RADIUS / RADIUS
    } else {
        base
    }
}

/// The wedge from the dot out towards `heading` (degrees clockwise from
/// north; screen y grows downwards).
fn wedge_outline(x: f32, y: f32, heading: f32, scale: f32) -> Vec<(f32, f32)> {
    let len = WEDGE_LENGTH * scale;
    let mut pts = vec![(x, y)];
    for step in -2..=2 {
        let deg = heading + (step as f32) * WEDGE_HALF_ANGLE / 2.0;
        let a = deg.to_radians();
        pts.push((x + len * a.sin(), y - len * a.cos()));
    }
    pts
}

impl MapLayer for ExtensionLayer {
    fn name(&self) -> &str {
        &self.name
    }

    fn id(&self) -> LayerId {
        self.id
    }

    fn kind(&self) -> LayerKind {
        LayerKind::Extension
    }

    fn is_visible(&self) -> bool {
        self.visible
    }

    fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
    }

    fn hit_test_point(&self, viewport: &Viewport, point: Point<Pixels>) -> Option<LayerHit> {
        let (mx, my) = (point.x.as_f32(), point.y.as_f32());
        self.store.with(|markers| {
            // The nearest marker within reach (selected ones first among
            // equals, as they are drawn on top).
            let mut best: Option<(f32, bool, &Marker)> = None;
            for m in markers {
                let p = viewport.geo_to_screen(crate::coordinates::LatLon::new(m.at.lat, m.at.lon));
                let (dx, dy) = (mx - p.x.as_f32(), my - p.y.as_f32());
                let d = (dx * dx + dy * dy).sqrt();
                let reach = (radius(m) + HIT_SLOP).max(9.0);
                if d > reach {
                    continue;
                }
                let better = match best {
                    None => true,
                    Some((bd, bsel, _)) => d < bd || (d == bd && m.selected && !bsel),
                };
                if better {
                    best = Some((d, m.selected, m));
                }
            }
            best.map(|(_, _, m)| LayerHit::ExtensionMarker {
                extension: self.extension.clone(),
                marker: m.id.clone(),
            })
        })
    }

    fn render_elements(
        &self,
        _viewport: &Viewport,
        _window: &mut gpui::Window,
        _cx: &mut gpui::App,
    ) -> Vec<AnyElement> {
        vec![]
    }

    fn render_canvas(&self, viewport: &Viewport, bounds: Bounds<Pixels>, window: &mut Window) {
        let frame = PaintFrame::new(viewport, bounds);
        let (w, h) = frame.view_size();
        self.store.with(|markers| {
            let dense = markers.len() > DENSE_MARKERS;
            // The many unselected markers are batched into a few raw-triangle
            // paths (one white halo path, one fill path per colour) instead
            // of up to four tessellated paths each; with thousands of photos
            // in view that was the frame's whole budget. Halos go below all
            // fills. The selected markers are few: they are drawn one by one
            // afterwards, on top.
            let mut halos = PathBatch::new();
            let mut fills: Vec<(u32, PathBatch)> = Vec::new();
            let mut selected: Vec<(&Marker, f32, f32)> = Vec::new();
            for m in markers {
                let (x, y) = frame.local_geo(m.at.lat, m.at.lon);
                if !(x.is_finite() && y.is_finite())
                    || x < -20.0
                    || y < -20.0
                    || x > w + 20.0
                    || y > h + 20.0
                {
                    continue;
                }
                let (x, y) = frame.to_window((x, y));
                if m.selected {
                    selected.push((m, x, y));
                    continue;
                }
                let batch = match fills.iter().position(|(c, _)| *c == m.color) {
                    Some(i) => &mut fills[i].1,
                    None => {
                        fills.push((m.color, PathBatch::new()));
                        &mut fills.last_mut().unwrap().1
                    }
                };
                if dense {
                    fan(batch, (x, y), &circle_outline(x, y, DENSE_RADIUS));
                    continue;
                }
                if let Some(heading) = m.heading {
                    let wedge = wedge_outline(x, y, heading, 1.0);
                    fan(
                        &mut halos,
                        wedge[0],
                        &grow_about(&wedge, 2.0 / WEDGE_LENGTH)[1..],
                    );
                    fan(batch, wedge[0], &wedge[1..]);
                }
                let r = radius(m);
                fan(&mut halos, (x, y), &circle_outline(x, y, r + 1.25));
                fan(batch, (x, y), &circle_outline(x, y, r));
            }
            if let Some(path) = halos.finish() {
                window.paint_path(path, gpui::rgba(HALO_RGBA));
            }
            for (color, batch) in fills {
                if let Some(path) = batch.finish() {
                    window.paint_path(path, gpui::rgba((color << 8) | 0xff));
                }
            }
            for (m, x, y) in selected {
                let fill = (m.color << 8) | 0xff;
                if let Some(heading) = m.heading {
                    let wedge = wedge_outline(x, y, heading, 1.3);
                    paint_polygon(window, &wedge, HALO_RGBA, Some(2.0));
                    paint_polygon(window, &wedge, fill, None);
                }
                let outline = circle_outline(x, y, radius(m));
                paint_polygon(window, &outline, SELECTED_HALO_RGBA, Some(4.0));
                paint_polygon(window, &outline, fill, None);
            }
        });
    }

    fn stats(&self) -> Vec<(String, String)> {
        vec![("markers".to_string(), self.store.len().to_string())]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinates::LatLon as GeoLatLon;
    use crate::extensions::runtime::LatLon;
    use gpui::{px, size};

    fn marker(id: &str, lat: f64, lon: f64, selected: bool) -> Marker {
        Marker {
            id: id.into(),
            at: LatLon { lat, lon },
            color: 0x7c3aed,
            selected,
            heading: None,
        }
    }

    #[test]
    fn a_click_on_a_marker_names_it_and_its_extension() {
        let store = MarkerStore::default();
        store.replace(vec![
            marker("a", 45.0, -93.0, false),
            marker("b", 45.0001, -93.0, true),
        ]);
        let layer = ExtensionLayer::new(LayerId(3), "MR".into(), "maproulette".into(), store);
        let vp = Viewport::new(GeoLatLon::new(45.0, -93.0), 18.0, size(px(800.), px(600.)));
        let at = vp.geo_to_screen(GeoLatLon::new(45.0, -93.0));
        assert_eq!(
            layer.hit_test_point(&vp, at),
            Some(LayerHit::ExtensionMarker {
                extension: "maproulette".into(),
                marker: "a".into()
            })
        );
        let far = gpui::point(at.x + px(100.), at.y);
        assert_eq!(layer.hit_test_point(&vp, far), None);
    }

    #[test]
    fn the_wedge_points_along_the_heading() {
        // East: the wedge's middle point is to the right of the dot.
        let pts = wedge_outline(100.0, 100.0, 90.0, 1.0);
        let (mx, my) = pts[3];
        assert!((mx - (100.0 + WEDGE_LENGTH)).abs() < 0.01);
        assert!((my - 100.0).abs() < 0.01);
    }
}
