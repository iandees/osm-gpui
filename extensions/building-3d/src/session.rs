//! One open 3D view: the scene, its camera, what is hovered and selected,
//! and how pointer input moves them. Pure: it takes input events and draws
//! into a frame, and says what the host should be asked to do (select a way).
//! Positions are in the frame's pixels.

use glam::{Vec2, Vec3};

use crate::camera::{self, least_obstructed, Hit, OrbitCamera, PickIndex, Ray};
use crate::edit::{apply_vertical, drag_height, retag_heights, snap_height, VerticalEdit};
use crate::mesh::{
    build_building_mesh, build_context_mesh, FaceId, FaceKind, Mesh, MeshStyle, PickTri, SolidRef,
    Vertex,
};
use crate::model::{Scene, Solid};
use crate::raster::{draw, draw_lines, Frame};
use crate::tags::{format_height, Heights};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub shift: bool,
    pub alt: bool,
    pub command: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input {
    Down {
        x: f32,
        y: f32,
        button: Button,
        mods: Mods,
    },
    Move {
        x: f32,
        y: f32,
        held: Option<Button>,
    },
    Up {
        x: f32,
        y: f32,
        button: Button,
    },
    /// Positive `dy` zooms in.
    Scroll {
        x: f32,
        y: f32,
        dy: f32,
    },
    Leave,
}

/// What the host should be asked to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Select this way.
    Select(i64),
    /// Give way `way_id` these tags (its whole tag set), as the height edit
    /// named by `label`.
    SetTags {
        way_id: i64,
        tags: Vec<(String, String)>,
        label: &'static str,
    },
}

/// What an input changed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// The picture needs drawing again.
    pub redraw: bool,
    pub action: Option<Action>,
    /// A message for the status bar (the height being dragged to).
    pub status: Option<String>,
}

/// A press is a click, not a drag, until it moves this far (pixels).
const CLICK_SLOP: f32 = 4.0;

/// A roof or underside being dragged to a new height.
#[derive(Clone, Debug)]
struct Vertical {
    part: usize,
    edit: VerticalEdit,
    /// Where the face was grabbed.
    anchor: Vec3,
    /// The heights as the drag leaves them.
    current: Heights,
}

#[derive(Clone, Debug)]
struct Drag {
    button: Button,
    start: (f32, f32),
    last: (f32, f32),
    moved: bool,
    /// Drag pans instead of orbiting.
    pan: bool,
    /// A press on a roof or underside: which part, what a drag would
    /// change, and where it was grabbed.
    grab: Option<(usize, VerticalEdit, Vec3)>,
    vertical: Option<Vertical>,
}

const SKY: [u8; 4] = [196, 214, 232, 255];
const GROUND: [f32; 4] = [0.84, 0.87, 0.82, 1.0];

pub struct Session {
    pub scene: Scene,
    camera: OrbitCamera,
    context: Mesh,
    context_pick: PickIndex,
    building_tris: Vec<PickTri>,
    size: (u32, u32),
    hover: Option<FaceId>,
    selected: Option<usize>,
    drag: Option<Drag>,
    /// Heights just committed for a part, shown until the data comes back
    /// with them.
    pending: Option<(usize, Heights)>,
    frame: Frame,
    scene_radius: f32,
}

fn ground_mesh(radius: f32) -> Mesh {
    let corner = |x: f32, y: f32| Vertex {
        pos: [x, y, -0.02],
        normal: [0.0, 0.0, 1.0],
        color: GROUND,
    };
    Mesh {
        vertices: vec![
            corner(-radius, -radius),
            corner(radius, -radius),
            corner(radius, radius),
            corner(-radius, radius),
        ],
        indices: vec![0, 1, 2, 0, 2, 3],
        ..Mesh::default()
    }
}

impl Session {
    pub fn new(scene: Scene, size: (u32, u32)) -> Self {
        let mut context = build_context_mesh(&scene);
        let context_pick = PickIndex::new(std::mem::take(&mut context.tris));
        let scene_radius = (scene.ground_radius * 1.5) as f32;
        let camera = Self::initial_camera(&scene, &context_pick);
        let size = (size.0.max(1), size.1.max(1));
        Self {
            scene,
            camera,
            context,
            context_pick,
            building_tris: Vec::new(),
            size,
            hover: None,
            selected: None,
            drag: None,
            pending: None,
            frame: Frame::new(size.0 as usize, size.1 as usize),
            scene_radius,
        }
    }

    /// Looking at the whole building from the side where neighbours hide it
    /// least.
    fn initial_camera(scene: &Scene, blockers: &PickIndex) -> OrbitCamera {
        let pts = scene
            .building
            .parts
            .iter()
            .chain(scene.building.outline.iter())
            .flat_map(|s| s.ring.iter().copied());
        let (mut min, mut max) = ((f64::MAX, f64::MAX), (f64::MIN, f64::MIN));
        for p in pts {
            min = (min.0.min(p.0), min.1.min(p.1));
            max = (max.0.max(p.0), max.1.max(p.1));
        }
        let center = Vec3::new(
            ((min.0 + max.0) / 2.0) as f32,
            ((min.1 + max.1) / 2.0) as f32,
            0.0,
        );
        let top = scene
            .building
            .parts
            .iter()
            .map(|p| p.heights.height)
            .fold(0.0_f64, f64::max) as f32;
        let base = OrbitCamera::framing(center, scene.building_radius as f32, top);
        let look_at = [
            center + Vec3::Z * (top * 0.5),
            center + Vec3::Z * top,
            center + Vec3::new(scene.building_radius as f32 * 0.7, 0.0, top * 0.5),
            center + Vec3::new(-(scene.building_radius as f32) * 0.7, 0.0, top * 0.5),
        ];
        least_obstructed(base, &look_at, blockers.tris())
    }

    pub fn set_size(&mut self, size: (u32, u32)) {
        let size = (size.0.max(1), size.1.max(1));
        if size != self.size {
            self.size = size;
            self.frame = Frame::new(size.0 as usize, size.1 as usize);
        }
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    pub fn camera(&self) -> &OrbitCamera {
        &self.camera
    }

    /// Mark the part of the building that is selected in the app (by way
    /// id), if it is one of its parts.
    pub fn select_way(&mut self, way_id: Option<i64>) -> bool {
        let part = way_id.and_then(|id| self.scene.building.part_index(id));
        let changed = part != self.selected;
        self.selected = part;
        changed
    }

    /// Show a rebuilt scene (the data changed), keeping the camera.
    pub fn replace_scene(&mut self, scene: Scene) {
        let selected_way = self
            .selected
            .and_then(|i| self.scene.building.parts.get(i))
            .map(|p| p.way_id);
        let camera = self.camera;
        let (size, hover) = (self.size, None);
        *self = Session::new(scene, size);
        self.camera = camera;
        self.hover = hover;
        self.select_way(selected_way);
    }

    fn ray(&self, x: f32, y: f32) -> Ray {
        self.camera.ray(
            Vec2::new(x, y),
            Vec2::new(self.size.0 as f32, self.size.1 as f32),
            self.scene_radius,
        )
    }

    /// The nearest face under pixel (x, y), and where.
    fn pick_hit(&self, x: f32, y: f32) -> Option<(FaceId, Vec3)> {
        let ray = self.ray(x, y);
        let own = camera::pick(&ray, &self.building_tris);
        let other = self.context_pick.pick(&ray);
        let face = |h: Option<Hit>| match h {
            Some(Hit::Face { face, point }) => Some((face, point, (point - ray.origin).length())),
            _ => None,
        };
        match (face(own), face(other)) {
            (Some(a), Some(b)) => Some(if a.2 <= b.2 { (a.0, a.1) } else { (b.0, b.1) }),
            (Some(a), None) => Some((a.0, a.1)),
            (None, Some(b)) => Some((b.0, b.1)),
            (None, None) => None,
        }
    }

    fn pick(&self, x: f32, y: f32) -> Option<FaceId> {
        self.pick_hit(x, y).map(|(f, _)| f)
    }

    /// Heights a vertical drag of part `except` snaps to: the ground and
    /// the other parts' and neighbours' levels.
    fn snap_heights(&self, except: usize) -> Vec<f64> {
        let mut out = vec![0.0];
        for (i, p) in self.scene.building.parts.iter().enumerate() {
            if i != except {
                out.push(p.heights.height);
                out.push(p.heights.wall_top());
                out.push(p.heights.min_height);
            }
        }
        out.extend(self.scene.context.iter().map(|c| c.heights.height));
        out
    }

    /// Snapping distance in metres: a few pixels' worth at the target.
    fn snap_tolerance(&self) -> f64 {
        (self.camera.distance as f64 * 0.012).clamp(0.15, 2.0)
    }

    /// Move the grabbed face to where the pointer at (x, y) puts it.
    fn drag_vertical(&mut self, x: f32, y: f32) -> bool {
        let Some(v) = self.drag.as_ref().and_then(|d| d.vertical.as_ref()) else {
            return false;
        };
        let (part, edit, anchor) = (v.part, v.edit, v.anchor);
        let Some(original) = self
            .scene
            .building
            .parts
            .get(part)
            .map(|p| p.heights.clone())
        else {
            return false;
        };
        let Some(z) = drag_height(&self.ray(x, y), anchor, &self.camera) else {
            return false;
        };
        // The grabbed face follows the cursor: its height moves by how far
        // the cursor moved from the grab point.
        let grabbed = match edit {
            VerticalEdit::Top => original.height,
            VerticalEdit::Lift | VerticalEdit::Bottom => original.min_height,
        };
        let raw = grabbed + (z - anchor.z) as f64;
        let target = snap_height(raw, &self.snap_heights(part), self.snap_tolerance(), true);
        let current = apply_vertical(&original, edit, target);
        match self.drag.as_mut().and_then(|d| d.vertical.as_mut()) {
            Some(v) if v.current != current => {
                v.current = current;
                true
            }
            _ => false,
        }
    }

    fn vertical_status(&self) -> Option<String> {
        let v = self.drag.as_ref()?.vertical.as_ref()?;
        Some(match v.edit {
            VerticalEdit::Top => format!("{} m", format_height(v.current.height)),
            _ => format!(
                "{}–{} m",
                format_height(v.current.min_height),
                format_height(v.current.height)
            ),
        })
    }

    /// The parts as drawn now: with a drag in progress, or a just-committed
    /// edit not yet read back, standing in for the real ones.
    fn overrides(&self) -> Vec<(usize, Solid)> {
        let shown = self
            .drag
            .as_ref()
            .and_then(|d| d.vertical.as_ref())
            .map(|v| (v.part, v.current.clone()))
            .or_else(|| self.pending.clone());
        let Some((part, heights)) = shown else {
            return Vec::new();
        };
        let Some(solid) = self.scene.building.parts.get(part) else {
            return Vec::new();
        };
        let mut solid = solid.clone();
        solid.heights = heights;
        vec![(part, solid)]
    }

    fn way_of(&self, face: FaceId) -> Option<i64> {
        match face.solid {
            SolidRef::Part(i) => self.scene.building.parts.get(i).map(|s| s.way_id),
            SolidRef::Context(i) => self.scene.context.get(i).map(|s| s.way_id),
        }
    }

    pub fn input(&mut self, input: Input) -> Outcome {
        let mut out = Outcome::default();
        match input {
            Input::Down { x, y, button, mods } => {
                let pan = button != Button::Left || mods.command || mods.alt;
                // A press on a roof or underside may become a height drag.
                let grab = if pan {
                    None
                } else {
                    self.pick_hit(x, y)
                        .and_then(|(face, point)| match face.solid {
                            SolidRef::Part(i) => match (face.kind, mods.shift) {
                                (FaceKind::Roof, true) => Some((i, VerticalEdit::Lift, point)),
                                (FaceKind::Roof, false) => Some((i, VerticalEdit::Top, point)),
                                (FaceKind::Bottom, _) => Some((i, VerticalEdit::Bottom, point)),
                                _ => None,
                            },
                            SolidRef::Context(_) => None,
                        })
                };
                self.drag = Some(Drag {
                    button,
                    start: (x, y),
                    last: (x, y),
                    moved: false,
                    pan,
                    grab,
                    vertical: None,
                });
            }
            Input::Move { x, y, held } => match self.drag.as_mut() {
                Some(drag) if held.is_some() => {
                    let (dx, dy) = (x - drag.last.0, y - drag.last.1);
                    drag.last = (x, y);
                    if !drag.moved && (x - drag.start.0).hypot(y - drag.start.1) > CLICK_SLOP {
                        drag.moved = true;
                        if let Some((part, edit, anchor)) = drag.grab {
                            if let Some(p) = self.scene.building.parts.get(part) {
                                drag.vertical = Some(Vertical {
                                    part,
                                    edit,
                                    anchor,
                                    current: p.heights.clone(),
                                });
                            }
                        }
                    }
                    if drag.vertical.is_some() {
                        self.drag_vertical(x, y);
                        out.redraw = true;
                        out.status = self.vertical_status();
                    } else if drag.moved {
                        if drag.pan {
                            self.camera.pan(dx, dy, self.size.1 as f32);
                        } else {
                            self.camera.orbit(-dx, dy);
                        }
                        out.redraw = true;
                    }
                }
                _ => {
                    self.drag = None;
                    let hover = self.pick(x, y);
                    if hover != self.hover {
                        self.hover = hover;
                        out.redraw = true;
                    }
                }
            },
            Input::Up { x, y, button } => {
                if let Some(drag) = self.drag.take() {
                    if drag.button != button || button != Button::Left {
                        return out;
                    }
                    if let Some(v) = drag.vertical {
                        let part = self.scene.building.parts.get(v.part);
                        if let Some(part) = part.filter(|p| p.heights != v.current) {
                            out.action = Some(Action::SetTags {
                                way_id: part.way_id,
                                tags: retag_heights(&part.tags, &part.heights, &v.current)
                                    .into_iter()
                                    .collect(),
                                label: "height",
                            });
                            self.pending = Some((v.part, v.current));
                        }
                        out.redraw = true;
                    } else if !drag.moved {
                        if let Some(way) = self.pick(x, y).and_then(|f| self.way_of(f)) {
                            out.action = Some(Action::Select(way));
                        }
                    }
                }
            }
            Input::Scroll { dy, .. } => {
                self.camera.zoom((-dy * 0.003).exp());
                out.redraw = true;
            }
            Input::Leave => {
                if self.hover.take().is_some() {
                    out.redraw = true;
                }
            }
        }
        out
    }

    /// Draw the scene and give the picture (RGBA, top row first).
    pub fn render(&mut self) -> &Frame {
        let style = MeshStyle {
            selected_part: self.selected,
            hovered: self.hover,
        };
        let overrides = self.overrides();
        let mut building = build_building_mesh(&self.scene, &style, &overrides);
        self.building_tris = std::mem::take(&mut building.tris);

        let aspect = self.size.0 as f32 / self.size.1 as f32;
        let vp = self.camera.view_proj(aspect, self.scene_radius);
        self.frame.clear(SKY);
        draw(
            &mut self.frame,
            &ground_mesh(self.scene.ground_radius as f32),
            vp,
        );
        draw(&mut self.frame, &self.context, vp);
        draw(&mut self.frame, &building, vp);
        draw_lines(&mut self.frame, &self.context, vp);
        draw_lines(&mut self.frame, &building, vp);
        &self.frame
    }

    pub fn frame(&self) -> &Frame {
        &self.frame
    }

    /// Where a point of the scene lands in the picture.
    pub fn project(&self, p: Vec3) -> Option<Vec2> {
        self.camera.project(
            p,
            Vec2::new(self.size.0 as f32, self.size.1 as f32),
            self.scene_radius,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::BuildingRoot;
    use crate::world::{build_scene, Tags, Way, World};

    fn tags(pairs: &[(&str, &str)]) -> Tags {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn scene() -> Scene {
        let mut w = World::default();
        let mut square = |id: i64, lat: f64, lon: f64, size: f64, t: &[(&str, &str)]| {
            let pts = [
                (lat, lon),
                (lat, lon + size),
                (lat + size, lon + size),
                (lat + size, lon),
            ];
            let mut nodes: Vec<i64> = (0..4).map(|i| id * 10 + i).collect();
            for (n, p) in nodes.iter().zip(pts) {
                w.nodes.insert(*n, p);
            }
            nodes.push(nodes[0]);
            w.ways.insert(
                id,
                Way {
                    id,
                    nodes,
                    tags: tags(t),
                },
            );
        };
        square(1, 0.0, 0.0, 0.0004, &[("building", "yes")]);
        square(
            2,
            0.00005,
            0.00005,
            0.0003,
            &[("building:part", "yes"), ("height", "20")],
        );
        square(
            3,
            0.0,
            0.0008,
            0.0002,
            &[("building", "yes"), ("height", "9")],
        );
        build_scene(&w, BuildingRoot::Way(1)).unwrap()
    }

    fn drawn(s: &mut Session) -> usize {
        let f = s.render();
        f.rgba
            .chunks_exact(4)
            .filter(|p| p[..3] != SKY[..3])
            .count()
    }

    #[test]
    fn it_draws_the_scene_and_orbiting_changes_the_picture() {
        let mut s = Session::new(scene(), (320, 240));
        let before = drawn(&mut s);
        assert!(before > 5_000, "buildings and ground are drawn: {before}");
        let first = s.frame().rgba.clone();
        let down = Input::Down {
            x: 100.0,
            y: 100.0,
            button: Button::Left,
            mods: Mods::default(),
        };
        s.input(down);
        let moved = s.input(Input::Move {
            x: 160.0,
            y: 110.0,
            held: Some(Button::Left),
        });
        assert!(moved.redraw);
        s.render();
        assert_ne!(first, s.frame().rgba);
        // A drag is not a click.
        let up = s.input(Input::Up {
            x: 160.0,
            y: 110.0,
            button: Button::Left,
        });
        assert_eq!(up.action, None);
    }

    #[test]
    fn clicking_a_part_asks_to_select_its_way() {
        let mut s = Session::new(scene(), (640, 480));
        s.render();
        // The middle of the tall part's roof.
        let part = &s.scene.building.parts[0];
        let c = part.centroid();
        let top = Vec3::new(c.0 as f32, c.1 as f32, part.heights.height as f32);
        let at = s.project(top).expect("on screen");
        let press = Input::Down {
            x: at.x,
            y: at.y,
            button: Button::Left,
            mods: Mods::default(),
        };
        s.input(press);
        let out = s.input(Input::Up {
            x: at.x,
            y: at.y,
            button: Button::Left,
        });
        assert_eq!(out.action, Some(Action::Select(2)));
        assert!(s.select_way(Some(2)));
        assert!(!s.select_way(Some(2)), "no change the second time");
    }

    #[test]
    fn hovering_redraws_only_when_the_face_changes_and_scrolling_zooms() {
        let mut s = Session::new(scene(), (640, 480));
        s.render();
        let part = &s.scene.building.parts[0];
        let c = part.centroid();
        let top = Vec3::new(c.0 as f32, c.1 as f32, part.heights.height as f32);
        let at = s.project(top).unwrap();
        let hover = |s: &mut Session, x, y| s.input(Input::Move { x, y, held: None });
        assert!(hover(&mut s, at.x, at.y).redraw, "a face is now hovered");
        assert!(
            !hover(&mut s, at.x + 1.0, at.y).redraw,
            "still the same face"
        );
        let d0 = s.camera().distance;
        s.input(Input::Scroll {
            x: 0.0,
            y: 0.0,
            dy: 100.0,
        });
        assert!(s.camera().distance < d0);
    }

    #[test]
    fn dragging_a_roof_up_sets_a_taller_height_as_one_edit() {
        let mut s = Session::new(scene(), (640, 480));
        s.render();
        let part = &s.scene.building.parts[0];
        let c = part.centroid();
        let top = Vec3::new(c.0 as f32, c.1 as f32, part.heights.height as f32);
        let at = s.project(top).unwrap();
        s.input(Input::Down {
            x: at.x,
            y: at.y,
            button: Button::Left,
            mods: Mods::default(),
        });
        let mut shown = None;
        for step in 1..=6 {
            let out = s.input(Input::Move {
                x: at.x,
                y: at.y - 20.0 * step as f32,
                held: Some(Button::Left),
            });
            assert!(out.redraw);
            shown = out.status.or(shown);
            s.render();
        }
        assert!(shown.unwrap().ends_with(" m"));
        let out = s.input(Input::Up {
            x: at.x,
            y: at.y - 120.0,
            button: Button::Left,
        });
        let Some(Action::SetTags { way_id, tags, .. }) = out.action else {
            panic!("expected a tag edit, got {:?}", out.action);
        };
        assert_eq!(way_id, 2);
        let height: f64 = tags
            .iter()
            .find(|(k, _)| k == "height")
            .and_then(|(_, v)| v.parse().ok())
            .expect("a height tag");
        assert!(height > 20.0, "pulled up from 20 m: {height}");
        // Until the data is read back the part is drawn as edited.
        assert_eq!(s.pending.as_ref().map(|p| p.0), Some(0));
    }

    #[test]
    fn a_roof_drag_that_goes_nowhere_is_a_click() {
        let mut s = Session::new(scene(), (640, 480));
        s.render();
        let part = &s.scene.building.parts[0];
        let c = part.centroid();
        let top = Vec3::new(c.0 as f32, c.1 as f32, part.heights.height as f32);
        let at = s.project(top).unwrap();
        s.input(Input::Down {
            x: at.x,
            y: at.y,
            button: Button::Left,
            mods: Mods::default(),
        });
        let out = s.input(Input::Up {
            x: at.x,
            y: at.y,
            button: Button::Left,
        });
        assert_eq!(out.action, Some(Action::Select(2)));
    }
}
