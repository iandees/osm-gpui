//! Handles on the faces of the building selected on the tilted map: one on
//! its roof, one on each wall that faces the camera, and one on the
//! underside of a raised part seen from below. Dragging a handle pushes or
//! pulls its face, as dragging the face itself does (see `height_drag`);
//! with Option (Alt) held the drag pulls a new part out of the face.

use gpui::{px, Pixels, Point, Window};
use osm_gpui::map3d::buildings::{Face, Solid, SolidId};
use osm_gpui::selection::FeatureKind;

use super::preview::{
    blue, fill_polygon, fill_square, stroke_dashed, stroke_polygon, PreviewFrame,
};
use crate::MapViewer;

/// How near (pixels) a press must be to a handle to grab it.
const GRAB_RADIUS_PX: f32 = 10.0;
/// Walls shorter than this on screen (pixels) get no handle.
const MIN_WALL_PX: f32 = 36.0;

/// A face's handle: where it sits (Mercator x, y and height in Mercator
/// meters), the face it moves, which of the building's solids that face is
/// on, and the way a drag moves the face (unit length: up for a roof or an
/// underside, straight out of a wall).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FaceHandle {
    pub(crate) id: SolidId,
    pub(crate) face: Face,
    pub(crate) at: [f64; 3],
    pub(crate) solid: usize,
    pub(crate) axis: [f64; 3],
}

/// How far the dashed guide through a hovered handle runs each way along
/// its axis (pixels).
const GUIDE_PX: f32 = 150.0;

/// The handles of `solids` (one building's) seen from `eye` (Mercator x, y
/// and height): the roof from above, the underside from below, and the
/// walls facing the eye, a multipolygon's courtyard walls among them.
pub(crate) fn face_handles(solids: &[Solid], merc_per_m: f64, eye: [f64; 3]) -> Vec<FaceHandle> {
    let mut out = Vec::new();
    for (solid, s) in solids.iter().enumerate() {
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
                    solid,
                    axis: [0.0, 0.0, 1.0],
                });
            } else if min_z > 0.0 && eye[2] < min_z {
                out.push(FaceHandle {
                    id: s.id(),
                    face: Face::Bottom,
                    at: [x, y, min_z],
                    solid,
                    axis: [0.0, 0.0, 1.0],
                });
            }
        }
        for (i, (a, b, facing)) in walls(s).into_iter().enumerate() {
            let mid = [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0];
            if facing.0 * (eye[0] - mid[0]) + facing.1 * (eye[1] - mid[1]) <= 0.0 {
                continue;
            }
            let len = facing.0.hypot(facing.1);
            if len == 0.0 {
                continue;
            }
            out.push(FaceHandle {
                id: s.id(),
                face: Face::Wall(i),
                at: [mid[0], mid[1], (min_z + eave_z) / 2.0],
                solid,
                axis: [facing.0 / len, facing.1 / len, 0.0],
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

/// The outline(s) of `face` on `s`, in Mercator x, y and height: a roof is
/// its rings at the eaves, an underside its rings at its base (a
/// courtyard's among them), a wall the four corners of its side.
pub(crate) fn face_outline(s: &Solid, face: Face, merc_per_m: f64) -> Vec<Vec<[f64; 3]>> {
    // A pitched roof starts at the eaves: its outline is drawn there, and
    // the walls stop there (a gable end above belongs to the roof).
    let (min_z, top_z) = (s.min_m * merc_per_m, s.wall_top_m() * merc_per_m);
    let at = |z: f64| {
        move |r: &Vec<[f64; 2]>| -> Vec<[f64; 3]> { r.iter().map(|p| [p[0], p[1], z]).collect() }
    };
    match face {
        Face::Roof => std::iter::once(&s.ring)
            .chain(&s.holes)
            .map(at(top_z))
            .collect(),
        Face::Bottom => std::iter::once(&s.ring)
            .chain(&s.holes)
            .map(at(min_z))
            .collect(),
        Face::Wall(i) => walls(s)
            .get(i)
            .map(|&(a, b, _)| {
                vec![vec![
                    [a[0], a[1], min_z],
                    [b[0], b[1], min_z],
                    [b[0], b[1], top_z],
                    [a[0], a[1], top_z],
                ]]
            })
            .unwrap_or_default(),
    }
}

/// A double-headed arrow `2 * half_len` long centred on `c` and pointing
/// along the unit screen direction `d`: the outline of a handle, so it shows
/// which way its face moves.
fn arrow_polygon(c: (f32, f32), d: (f32, f32), half_len: f32) -> [(f32, f32); 10] {
    let (head_len, head_w, shaft_w) = (half_len * 0.55, half_len * 0.5, half_len * 0.18);
    let n = (-d.1, d.0);
    let p = |along: f32, across: f32| {
        (
            c.0 + d.0 * along + n.0 * across,
            c.1 + d.1 * along + n.1 * across,
        )
    };
    let base = half_len - head_len;
    [
        p(half_len, 0.0),
        p(base, head_w),
        p(base, shaft_w),
        p(-base, shaft_w),
        p(-base, head_w),
        p(-half_len, 0.0),
        p(-base, -head_w),
        p(-base, -shaft_w),
        p(base, -shaft_w),
        p(base, -head_w),
    ]
}

/// The unit screen direction `h`'s face moves in, from where `screen`
/// projects a metre along its axis. `None` when the axis points nearly
/// straight at the camera or away (a metre along it is under a quarter as
/// long on screen as a metre across it), when an arrow would only flicker.
fn screen_axis(
    screen: &impl Fn([f64; 3]) -> (f32, f32),
    h: &FaceHandle,
    merc_per_m: f64,
) -> Option<(f32, f32)> {
    let [x, y, z] = h.at;
    let [ax, ay, az] = h.axis;
    let m = merc_per_m;
    // A metre across the axis, level with the ground.
    let (cx, cy) = if az.abs() > 0.5 {
        (1.0, 0.0)
    } else {
        (-ay, ax)
    };
    let c = screen(h.at);
    let along = screen([x + ax * m, y + ay * m, z + az * m]);
    let across = screen([x + cx * m, y + cy * m, z]);
    let d = (along.0 - c.0, along.1 - c.1);
    let len = d.0.hypot(d.1);
    let ref_len = (across.0 - c.0).hypot(across.1 - c.1);
    (len.is_finite() && len > 0.0 && len >= ref_len * 0.25).then_some((d.0 / len, d.1 / len))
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
                    // corners gets no handle.
                    let ends = solids
                        .get(h.solid)
                        .and_then(|s| walls(s).get(i).map(|&(a, b, _)| (a, b)));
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

    /// Paint the selected building's handles. Each is an arrow along the
    /// way its face moves (up and down for a roof, in and out for a wall),
    /// or a square when that way points at the camera. The one under the
    /// pointer is drawn larger, with its face outlined and a dashed guide
    /// along its axis. Nothing while a building drag is in progress.
    pub(crate) fn paint_face_handles(&self, frame: &PreviewFrame<'_>, window: &mut Window) {
        if self.pointer.height_drag.is_some() || self.pointer.part_tool.is_some() {
            return;
        }
        let Some((_, osm, solids)) = self.selected_building_3d() else {
            return;
        };
        let proj = self.viewport.projector();
        let merc_per_m = osm.building_merc_per_m();
        let screen = |p: [f64; 3]| proj.to_screen_3d(p[0], p[1], p[2]);
        let to_px = |p: (f32, f32)| frame.pixels((f64::from(p.0), f64::from(p.1)));
        let white = gpui::rgb(0xffffff);
        let hovered = self
            .pointer
            .last_mouse_pos
            .and_then(|p| self.face_handle_at(p));
        let handles = self.visible_face_handles();

        // The hovered face first, so the handles paint over its outline.
        if let Some((h, at)) = handles.iter().find(|(h, _)| hovered == Some(*h)) {
            if let Some(s) = solids.get(h.solid) {
                let rings: Vec<Vec<_>> = face_outline(s, h.face, merc_per_m)
                    .iter()
                    .map(|ring| ring.iter().map(|&p| to_px(screen(p))).collect())
                    .collect();
                // A light tint over the face, so it stands apart from the
                // building's own highlight. Only a face without courtyards:
                // a fill can't cut them out.
                if let [face] = rings.as_slice() {
                    let mut tint = gpui::rgb(0xffffff);
                    tint.a = 0.35;
                    fill_polygon(window, face, tint);
                }
                for pts in &rings {
                    stroke_polygon(window, pts, px(4.0), white);
                    stroke_polygon(window, pts, px(2.0), blue());
                }
            }
            if let Some(d) = screen_axis(&screen, h, merc_per_m) {
                let end = |k: f32| to_px((at.0 + d.0 * k, at.1 + d.1 * k));
                stroke_dashed(
                    window,
                    end(-GUIDE_PX),
                    end(GUIDE_PX),
                    px(3.0),
                    px(6.0),
                    white,
                );
                stroke_dashed(
                    window,
                    end(-GUIDE_PX),
                    end(GUIDE_PX),
                    px(1.5),
                    px(6.0),
                    blue(),
                );
            }
        }

        for (h, at) in &handles {
            let big = hovered == Some(*h);
            match screen_axis(&screen, h, merc_per_m) {
                Some(d) => {
                    let half_len = if big { 13.0 } else { 10.0 };
                    let pts: Vec<_> = arrow_polygon(*at, d, half_len)
                        .into_iter()
                        .map(to_px)
                        .collect();
                    stroke_polygon(window, &pts, px(3.0), white);
                    fill_polygon(window, &pts, blue());
                }
                None => {
                    // Moves straight toward or away from the camera: a
                    // square, as an arrow would have no direction to show.
                    let half = px(if big { 7.0 } else { 5.0 });
                    fill_square(window, to_px(*at), half + px(2.0), white);
                    fill_square(window, to_px(*at), half, blue());
                }
            }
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
    fn handles_point_the_way_their_face_moves() {
        let sq = vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];
        let hs = face_handles(&[solid(sq, 0.0)], 1.0, [5.0, -100.0, 100.0]);
        // The roof moves up and down; the south wall out to the south.
        assert_eq!(hs[0].axis, [0.0, 0.0, 1.0]);
        assert_eq!(hs[1].face, Face::Wall(0));
        assert_eq!(hs[1].axis, [0.0, -1.0, 0.0]);

        // An oblique view: up is up the screen, south is down it.
        let screen = |p: [f64; 3]| ((p[0] * 10.0) as f32, (-p[1] * 5.0 - p[2] * 8.0) as f32);
        let up = screen_axis(&screen, &hs[0], 1.0).unwrap();
        assert!(up.0.abs() < 1e-6 && (up.1 + 1.0).abs() < 1e-6, "{up:?}");
        let south = screen_axis(&screen, &hs[1], 1.0).unwrap();
        assert!(
            south.0.abs() < 1e-6 && (south.1 - 1.0).abs() < 1e-6,
            "{south:?}"
        );
        // Straight down on the roof: up points at the camera, so no arrow.
        let top_down = |p: [f64; 3]| ((p[0] * 10.0) as f32, (-p[1] * 10.0) as f32);
        assert_eq!(screen_axis(&top_down, &hs[0], 1.0), None);
    }

    #[test]
    fn a_hovered_face_is_outlined_where_it_is() {
        let sq = vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];
        let s = solid(sq, 2.0);
        let roof = face_outline(&s, Face::Roof, 1.0);
        assert_eq!(roof.len(), 1);
        assert!(roof[0].iter().all(|p| p[2] == 10.0));
        assert_eq!(
            face_outline(&s, Face::Wall(0), 1.0),
            vec![vec![
                [0.0, 0.0, 2.0],
                [10.0, 0.0, 2.0],
                [10.0, 0.0, 10.0],
                [0.0, 0.0, 10.0]
            ]]
        );
        assert!(face_outline(&s, Face::Wall(9), 1.0).is_empty());
    }

    #[test]
    fn a_handle_arrow_runs_along_its_axis() {
        let pts = arrow_polygon((100.0, 100.0), (0.0, -1.0), 10.0);
        // Tips at both ends of the axis, the rest within the arrow's width.
        assert_eq!(pts[0], (100.0, 90.0));
        assert_eq!(pts[5], (100.0, 110.0));
        assert!(pts.iter().all(|p| (p.0 - 100.0).abs() <= 5.0 + 1e-4));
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
