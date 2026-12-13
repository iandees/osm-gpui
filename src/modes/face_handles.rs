//! Handles on the faces of the building selected on the tilted map: one on
//! its roof, one on each wall that faces the camera, and one on the
//! underside of a raised part seen from below. Dragging a handle pushes or
//! pulls its face, as dragging the face itself does (see `height_drag`);
//! with Option (Alt) held the drag pulls a new part out of the face.

use gpui::{px, Pixels, Point, Window};
use osm_gpui::map3d::buildings::{Face, Solid, SolidId};
use osm_gpui::selection::FeatureKind;

use super::preview::{blue, fill_square, PreviewFrame};
use crate::MapViewer;

/// How near (pixels) a press must be to a handle to grab it.
const GRAB_RADIUS_PX: f32 = 10.0;
/// Walls shorter than this on screen (pixels) get no handle.
const MIN_WALL_PX: f32 = 36.0;

/// A face's handle: where it sits (Mercator x, y and height in Mercator
/// meters) and the face it moves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FaceHandle {
    pub(crate) id: SolidId,
    pub(crate) face: Face,
    pub(crate) at: [f64; 3],
}

/// The handles of `solids` (one building's) seen from `eye` (Mercator x, y
/// and height): the roof from above, the underside from below, and the
/// walls facing the eye, a multipolygon's courtyard walls among them.
pub(crate) fn face_handles(solids: &[Solid], merc_per_m: f64, eye: [f64; 3]) -> Vec<FaceHandle> {
    let mut out = Vec::new();
    for s in solids {
        let (min_z, top_z) = (s.min_m * merc_per_m, s.top_m * merc_per_m);
        // Wall handles sit halfway up the walls, under a pitched roof's
        // eaves; the roof's at its top.
        let eave_z = s.wall_top_m() * merc_per_m;
        let rings: Vec<Vec<(f64, f64)>> = std::iter::once(&s.ring)
            .chain(&s.holes)
            .map(|r| r.iter().map(|p| (p[0], p[1])).collect())
            .collect();
        let refs: Vec<&[(f64, f64)]> = rings.iter().map(Vec::as_slice).collect();
        let size = s.ring.iter().fold((f64::MAX, f64::MIN), |(lo, hi), p| {
            (lo.min(p[0]), hi.max(p[0]))
        });
        let centre = osm_gpui::polylabel::polylabel(&refs, ((size.1 - size.0) / 100.0).max(1e-3))
            .map(|p| (p.x, p.y));
        if let Some((x, y)) = centre {
            if eye[2] > top_z {
                out.push(FaceHandle {
                    id: s.id(),
                    face: Face::Roof,
                    at: [x, y, top_z],
                });
            } else if min_z > 0.0 && eye[2] < min_z {
                out.push(FaceHandle {
                    id: s.id(),
                    face: Face::Bottom,
                    at: [x, y, min_z],
                });
            }
        }
        for (i, (a, b, facing)) in walls(s).into_iter().enumerate() {
            let mid = [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0];
            if facing.0 * (eye[0] - mid[0]) + facing.1 * (eye[1] - mid[1]) <= 0.0 {
                continue;
            }
            out.push(FaceHandle {
                id: s.id(),
                face: Face::Wall(i),
                at: [mid[0], mid[1], (min_z + eave_z) / 2.0],
            });
        }
    }
    out
}

/// A wall's two ends and the direction it faces.
type Wall = ([f64; 2], [f64; 2], (f64, f64));

/// A solid's walls, numbered as `Face::Wall` numbers them (the outer ring
/// first, then each courtyard): their ends and the direction each faces
/// (away from the building, so into a courtyard for a courtyard wall; not
/// unit length).
fn walls(s: &Solid) -> Vec<Wall> {
    let mut out = Vec::new();
    for (k, ring) in std::iter::once(&s.ring).chain(&s.holes).enumerate() {
        let n = ring.len();
        // Outward is to the right of a counter-clockwise ring's edges, and
        // to the left of a courtyard's.
        let area2: f64 = (0..n)
            .map(|i| {
                let (a, b) = (ring[i], ring[(i + 1) % n]);
                a[0] * b[1] - b[0] * a[1]
            })
            .sum();
        let side = if (area2 > 0.0) == (k == 0) { 1.0 } else { -1.0 };
        for i in 0..n {
            let (a, b) = (ring[i], ring[(i + 1) % n]);
            let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
            out.push((a, b, (dy * side, -dx * side)));
        }
    }
    out
}

impl MapViewer {
    /// The selected building or part, when the map is tilted and exactly
    /// one of the active layer's buildings is selected and drawn: with its
    /// layer and solids.
    pub(crate) fn selected_building_3d(
        &self,
    ) -> Option<(SolidId, &osm_gpui::layers::osm_layer::OsmLayer, Vec<Solid>)> {
        if !self.viewport.is_perspective() || self.selected.len() != 1 {
            return None;
        }
        let f = self.selected[0];
        let id = match f.kind {
            FeatureKind::Way => SolidId::way(f.id),
            FeatureKind::Relation => SolidId {
                id: f.id,
                relation: true,
            },
            FeatureKind::Node => return None,
        };
        let osm = self
            .active_layer
            .filter(|l| *l == f.layer_id)
            .and_then(|l| self.layer_manager.find_layer(l))
            .and_then(|l| l.as_osm())?;
        let solids = osm.building_solids(id);
        (!solids.is_empty()).then_some((id, osm, solids))
    }

    /// The selected building's handles that can be seen, with their screen
    /// points (map-local): nothing unless the map is tilted and one
    /// building or part of the active layer is selected.
    pub(crate) fn visible_face_handles(&self) -> Vec<(FaceHandle, (f32, f32))> {
        let Some((_, osm, solids)) = self.selected_building_3d() else {
            return Vec::new();
        };
        let proj = self.viewport.projector();
        let eye = proj.eye();
        let eye = [eye.0, eye.1, eye.2];
        let merc_per_m = osm.building_merc_per_m();
        let screen = |p: [f64; 3]| proj.to_screen_3d(p[0], p[1], p[2]);
        face_handles(&solids, merc_per_m, eye)
            .into_iter()
            .filter(|h| {
                if let Face::Wall(i) = h.face {
                    // A wall too short on screen to grab apart from its
                    // corners gets no handle. (A multipolygon has a solid
                    // per polygon: the wall is the one under the handle.)
                    let ends = solids.iter().find_map(|s| {
                        walls(s).get(i).map(|&(a, b, _)| (a, b)).filter(|(a, b)| {
                            (a[0] + b[0]) / 2.0 == h.at[0] && (a[1] + b[1]) / 2.0 == h.at[1]
                        })
                    });
                    let Some((a, b)) = ends else {
                        return false;
                    };
                    let (pa, pb) = (screen([a[0], a[1], h.at[2]]), screen([b[0], b[1], h.at[2]]));
                    if (pa.0 - pb.0).hypot(pa.1 - pb.1) < MIN_WALL_PX {
                        return false;
                    }
                }
                true
            })
            .map(|h| (h, screen(h.at)))
            // Not hidden behind another building; a multipolygon's
            // courtyard wall may also be hidden behind its own far wing.
            .filter(|(h, (x, y))| {
                osm.pick_building(&self.viewport, gpui::point(px(*x), px(*y)))
                    .is_none_or(|p| {
                        p.id() == h.id
                            && (!h.id.relation
                                || !matches!(h.face, Face::Wall(_))
                                || p.face == h.face)
                    })
            })
            .collect()
    }

    /// The handle under the map-local point `pt`, if any.
    pub(crate) fn face_handle_at(&self, pt: Point<Pixels>) -> Option<FaceHandle> {
        let (x, y) = (pt.x.as_f32(), pt.y.as_f32());
        self.visible_face_handles()
            .into_iter()
            .map(|(h, (hx, hy))| (h, (hx - x).hypot(hy - y)))
            .filter(|(_, d)| *d <= GRAB_RADIUS_PX)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(h, _)| h)
    }

    /// Paint the selected building's handles; the one under the pointer is
    /// drawn larger. Nothing while a building drag is in progress.
    pub(crate) fn paint_face_handles(&self, frame: &PreviewFrame<'_>, window: &mut Window) {
        if self.pointer.height_drag.is_some() || self.pointer.part_tool.is_some() {
            return;
        }
        let hovered = self
            .pointer
            .last_mouse_pos
            .and_then(|p| self.face_handle_at(p));
        for (h, (x, y)) in self.visible_face_handles() {
            let at = frame.pixels((f64::from(x), f64::from(y)));
            let big = hovered.is_some_and(|o| o == h);
            let half = px(if big { 7.0 } else { 5.0 });
            // Every face's handle looks the same: a blue square with a white
            // rim, plain to see on a tinted wall or roof.
            fill_square(window, at, half + px(2.0), gpui::rgb(0xffffff));
            fill_square(window, at, half, blue());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(ring: Vec<[f64; 2]>, min_m: f64) -> Solid {
        Solid {
            way: 1,
            relation: false,
            ring,
            holes: Vec::new(),
            min_m,
            top_m: 10.0,
            wall: [0.0; 4],
            roof: [0.0; 4],
            shape: osm_gpui::map3d::buildings::Roof::FLAT,
        }
    }

    #[test]
    fn the_roof_and_the_walls_facing_the_eye_get_handles() {
        // Counter-clockwise 10 m square; the eye high up to the south.
        let sq = vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];
        let hs = face_handles(&[solid(sq.clone(), 0.0)], 1.0, [5.0, -100.0, 100.0]);
        let faces: Vec<Face> = hs.iter().map(|h| h.face).collect();
        assert_eq!(faces, vec![Face::Roof, Face::Wall(0)]);
        assert_eq!(hs[0].at, [5.0, 5.0, 10.0]);
        assert_eq!(hs[1].at, [5.0, 0.0, 5.0]);
        // Clockwise, seen from the north-east: the north and east walls.
        let cw: Vec<[f64; 2]> = sq.iter().rev().copied().collect();
        let hs = face_handles(&[solid(cw, 0.0)], 1.0, [100.0, 100.0, 100.0]);
        assert_eq!(
            hs.iter()
                .filter(|h| matches!(h.face, Face::Wall(_)))
                .count(),
            2
        );
        // A raised part seen from below shows its underside.
        let hs = face_handles(&[solid(sq, 4.0)], 1.0, [5.0, -100.0, 2.0]);
        assert_eq!(hs[0].face, Face::Bottom);
    }

    #[test]
    fn a_multipolygon_gets_handles_on_its_outer_and_courtyard_walls_facing_the_eye() {
        // A 30 m square with a 10 m courtyard, both counter-clockwise, seen
        // from high up to the south.
        let mut s = solid(
            vec![[0.0, 0.0], [30.0, 0.0], [30.0, 30.0], [0.0, 30.0]],
            0.0,
        );
        s.relation = true;
        s.holes = vec![vec![[10.0, 10.0], [20.0, 10.0], [20.0, 20.0], [10.0, 20.0]]];
        let hs = face_handles(&[s], 1.0, [15.0, -100.0, 100.0]);
        let walls: Vec<(Face, [f64; 3])> = hs
            .iter()
            .filter(|h| matches!(h.face, Face::Wall(_)))
            .map(|h| (h.face, h.at))
            .collect();
        // The outer south wall, and the courtyard walls that face into the
        // courtyard toward the eye: its east, north and west walls (not
        // its south wall, which faces north). Walls are numbered outer
        // ring first.
        assert_eq!(
            walls,
            vec![
                (Face::Wall(0), [15.0, 0.0, 5.0]),
                (Face::Wall(5), [20.0, 15.0, 5.0]),
                (Face::Wall(6), [15.0, 20.0, 5.0]),
                (Face::Wall(7), [10.0, 15.0, 5.0])
            ]
        );
    }
}
