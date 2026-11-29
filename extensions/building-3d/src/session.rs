//! One open 3D view: the scene, its camera, what is hovered and selected,
//! and how pointer input moves them. Pure: it takes input events and draws
//! into a frame, and says what the host should be asked to do (select a way).
//! Positions are in the frame's pixels.

use glam::{Vec2, Vec3};

use crate::camera::{self, least_obstructed, Hit, OrbitCamera, PickIndex, Ray};
use crate::edit::{
    apply_vertical, dominant_angle, drag_height, rectangle, retag_heights, snap_height, snap_point,
    VerticalEdit,
};
use crate::extrude::{plan_extrude, ExtrudeKind, ExtrudePlan, PlanNode, SegmentNode};
use crate::mesh::{
    add_guide_line, add_preview_solid, build_building_mesh, build_context_mesh, FaceId, FaceKind,
    Mesh, MeshStyle, PickTri, SolidRef, Vertex,
};
use crate::model::{signed_area, Pt, Scene, Solid};
use crate::plan::{self, Plan};
use crate::raster::{draw, draw_lines, draw_textured_ground, Frame, Texture, TextureRect};
use crate::tags::{format_height, Heights, RoofShape};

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

/// What a click or drag does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    /// Select parts; drag roofs and walls.
    Select,
    /// Drag a rectangle on a roof or the ground for a new part.
    Draw,
    /// Click twice across a roof to cut a part in two.
    Split,
    /// Click a wall to cut a part at that height.
    SplitHeight,
}

/// What the host should be asked to do.
#[derive(Clone, Debug, PartialEq)]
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
    /// Create, cut or restructure parts.
    Plan(Plan),
    /// Reshape way `way_id`: create `new_nodes`, give it the node list
    /// `nodes` (`PlanNode::New(i)` is `new_nodes[i]`; `None` when the list
    /// stays as it is), and move the `moved` nodes. Positions are
    /// (latitude, longitude).
    Reshape {
        way_id: i64,
        nodes: Option<Vec<PlanNode>>,
        new_nodes: Vec<(f64, f64)>,
        moved: Vec<(i64, (f64, f64))>,
        label: &'static str,
    },
}

/// What an input changed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outcome {
    /// The picture needs drawing again.
    pub redraw: bool,
    pub action: Option<Action>,
    /// A message for the status bar (the height being dragged to).
    pub status: Option<String>,
    /// A hint or refusal to show, as a key under `status.` in the locales.
    pub hint: Option<&'static str>,
    /// The tool changed.
    pub tool: Option<Tool>,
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

/// A wall being pushed or pulled.
#[derive(Clone, Debug)]
struct Wall {
    part: usize,
    segment: usize,
    /// Where the wall was grabbed (on the horizontal plane through it).
    start: Vec3,
    /// How far the pointer has moved, in the ground plane, metres.
    offset: (f64, f64),
    kind: ExtrudeKind,
}

/// A rectangle being drawn for a new part.
#[derive(Clone, Debug)]
struct Rect {
    base_z: f64,
    start: Pt,
    end: Pt,
    angle: f64,
}

/// What a press landed on that a drag would change.
#[derive(Clone, Copy, Debug)]
enum Grab {
    Vertical(usize, VerticalEdit, Vec3),
    Wall(usize, usize, Vec3, ExtrudeKind),
}

#[derive(Clone, Debug)]
struct Drag {
    button: Button,
    start: (f32, f32),
    last: (f32, f32),
    moved: bool,
    /// Drag pans instead of orbiting.
    pan: bool,
    grab: Option<Grab>,
    vertical: Option<Vertical>,
    wall: Option<Wall>,
    /// Where a rectangle for a new part starts (Draw): its base height,
    /// corner and the direction of its sides.
    draw: Option<(f64, Pt, f64)>,
    rect: Option<Rect>,
}

const SKY: [u8; 4] = [196, 214, 232, 255];
const GROUND: [f32; 4] = [0.84, 0.87, 0.82, 1.0];

/// Imagery draped over the ground, with the (min lat, min lon, max lat,
/// max lon) box it covers.
struct Ground {
    texture: Texture,
    bounds: (f64, f64, f64, f64),
}

pub struct Session {
    pub scene: Scene,
    ground: Option<Ground>,
    camera: OrbitCamera,
    context: Mesh,
    context_pick: PickIndex,
    building_tris: Vec<PickTri>,
    size: (u32, u32),
    hover: Option<FaceId>,
    selected: Option<usize>,
    drag: Option<Drag>,
    tool: Tool,
    /// The first click of a Split: the part and the point on its roof.
    split_start: Option<(usize, Vec3)>,
    /// Where the pointer is on the first thing under it.
    hover_point: Option<Vec3>,
    /// A part as just edited, shown until the data comes back with it.
    pending: Option<(usize, Solid)>,
    frame: Frame,
    scene_radius: f32,
}

/// The open ring an extrude plan produces.
fn plan_ring(plan: &ExtrudePlan, nodes: &[SegmentNode]) -> Vec<(f64, f64)> {
    let mut ring: Vec<(f64, f64)> = plan
        .nodes
        .iter()
        .map(|n| match *n {
            PlanNode::New(i) => plan.new_nodes[i],
            PlanNode::Existing(id) => plan
                .moved
                .iter()
                .find(|m| m.0 == id)
                .map(|m| m.1)
                .or_else(|| nodes.iter().find(|n| n.id == id).map(|n| n.pos))
                .unwrap_or_default(),
        })
        .collect();
    if ring.len() > 1 && ring.first() == ring.last() {
        ring.pop();
    }
    ring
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
            ground: None,
            camera,
            context,
            context_pick,
            building_tris: Vec::new(),
            size,
            hover: None,
            selected: None,
            drag: None,
            tool: Tool::Select,
            split_start: None,
            hover_point: None,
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

    /// Drape a picture of the imagery over the ground. `bounds` is what it
    /// covers: (min lat, min lon, max lat, max lon). Returns whether it was
    /// usable.
    pub fn set_ground(
        &mut self,
        width: usize,
        height: usize,
        rgba: Vec<u8>,
        bounds: (f64, f64, f64, f64),
    ) -> bool {
        self.ground = Texture::new(width, height, rgba).map(|texture| Ground { texture, bounds });
        self.ground.is_some()
    }

    pub fn tool(&self) -> Tool {
        self.tool
    }

    /// Whether a Split has its first click and waits for the second.
    pub fn splitting(&self) -> bool {
        self.split_start.is_some()
    }

    /// Switch tools; the hint to show for the new one.
    pub fn set_tool(&mut self, tool: Tool) -> &'static str {
        self.tool = tool;
        self.split_start = None;
        self.drag = None;
        match tool {
            Tool::Select => "hint_select",
            Tool::Draw => "hint_draw",
            Tool::Split => "hint_split_first",
            Tool::SplitHeight => "hint_split_height",
        }
    }

    /// Whether the picture follows the pointer for this tool.
    fn guide_follows_pointer(&self) -> bool {
        match self.tool {
            Tool::Split => self.split_start.is_some(),
            Tool::SplitHeight => true,
            _ => false,
        }
    }

    /// The point of the ground plane or first face under (x, y).
    fn hit_point(&self, x: f32, y: f32) -> Option<Vec3> {
        match self.pick_hit(x, y) {
            Some((_, p)) => Some(p),
            None => self.ray(x, y).hit_horizontal(0.0),
        }
    }

    /// Follow the pointer at (x, y) with the rectangle being drawn.
    fn drag_rect(&mut self, x: f32, y: f32) {
        let ray = self.ray(x, y);
        let tolerance = self.snap_tolerance();
        let snaps: Vec<Pt> = self
            .scene
            .building
            .outline
            .iter()
            .chain(self.scene.building.parts.iter())
            .flat_map(|p| p.ring.iter().copied())
            .collect();
        let Some(rect) = self.drag.as_mut().and_then(|d| d.rect.as_mut()) else {
            return;
        };
        let Some(hit) = ray.hit_horizontal(rect.base_z as f32) else {
            return;
        };
        rect.end = snap_point((hit.x as f64, hit.y as f64), &snaps, tolerance);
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
        let (ground, tool) = (self.ground.take(), self.tool);
        *self = Session::new(scene, size);
        self.ground = ground;
        self.tool = tool;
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
        let drag = self.drag.as_ref();
        if let Some(v) = drag.and_then(|d| d.vertical.as_ref()) {
            if let Some(solid) = self.scene.building.parts.get(v.part) {
                let mut solid = solid.clone();
                solid.heights = v.current.clone();
                return vec![(v.part, solid)];
            }
        }
        if let Some(w) = drag.and_then(|d| d.wall.as_ref()) {
            if let Some((plan, nodes)) = self.wall_plan(w) {
                if let Some(solid) = self.scene.building.parts.get(w.part) {
                    let mut solid = solid.clone();
                    solid.ring = plan_ring(&plan, &nodes);
                    return vec![(w.part, solid)];
                }
            }
        }
        match &self.pending {
            Some((part, solid)) => vec![(*part, solid.clone())],
            None => Vec::new(),
        }
    }

    /// The plan for pushing `wall` as far as it has gone, with the nodes it
    /// was made from.
    fn wall_plan(&self, wall: &Wall) -> Option<(ExtrudePlan, Vec<SegmentNode>)> {
        let solid = self.scene.building.parts.get(wall.part)?;
        let n = solid.ring.len();
        let nodes: Vec<SegmentNode> = solid
            .node_ids
            .iter()
            .enumerate()
            .map(|(i, &id)| SegmentNode {
                id,
                pos: solid.ring[i % n],
                movable: solid.movable.get(i).copied().unwrap_or(false),
            })
            .collect();
        let plan = plan_extrude(&nodes, wall.segment, wall.offset, wall.kind)?;
        Some((plan, nodes))
    }

    /// Follow the pointer at (x, y) with the wall being dragged.
    fn drag_wall(&mut self, x: f32, y: f32) {
        let ray = self.ray(x, y);
        let Some(wall) = self.drag.as_mut().and_then(|d| d.wall.as_mut()) else {
            return;
        };
        let Some(hit) = ray.hit_horizontal(wall.start.z) else {
            return;
        };
        let raw = ((hit.x - wall.start.x) as f64, (hit.y - wall.start.y) as f64);
        // Whole decimetres along the drag.
        let len = raw.0.hypot(raw.1);
        wall.offset = if len < 1e-6 {
            raw
        } else {
            let snapped = (len * 10.0).round() / 10.0;
            (raw.0 / len * snapped, raw.1 / len * snapped)
        };
    }

    fn wall_status(&self) -> Option<String> {
        let w = self.drag.as_ref()?.wall.as_ref()?;
        Some(format!("{} m", format_height(w.offset.0.hypot(w.offset.1))))
    }

    fn way_of(&self, face: FaceId) -> Option<i64> {
        match face.solid {
            SolidRef::Part(i) => self.scene.building.parts.get(i).map(|s| s.way_id),
            SolidRef::Context(i) => self.scene.context.get(i).map(|s| s.way_id),
        }
    }

    /// Where a rectangle for a new part would start when pressed at (x, y):
    /// on a roof (standing on it) or on the ground, with the direction of
    /// the building's walls.
    fn draw_start(&self, x: f32, y: f32) -> Option<(f64, Pt, f64)> {
        let hit = self.pick_hit(x, y);
        if let Some((face, point)) = hit {
            if let (SolidRef::Part(i), FaceKind::Roof) = (face.solid, face.kind) {
                let solid = self.scene.building.parts.get(i)?;
                return Some((
                    solid.heights.wall_top(),
                    (point.x as f64, point.y as f64),
                    dominant_angle(&solid.ring),
                ));
            }
        }
        let ground = self.ray(x, y).hit_horizontal(0.0)?;
        let ring = self
            .scene
            .building
            .outline
            .as_ref()
            .or(self.scene.building.parts.first())
            .map(|s| s.ring.clone())
            .unwrap_or_default();
        Some((
            0.0,
            (ground.x as f64, ground.y as f64),
            dominant_angle(&ring),
        ))
    }

    fn rect_status(&self) -> Option<String> {
        let r = self.drag.as_ref()?.rect.as_ref()?;
        let c = rectangle(r.start, r.end, r.angle);
        let side = |a: Pt, b: Pt| (b.0 - a.0).hypot(b.1 - a.1);
        Some(format!(
            "{} × {} m",
            format_height(side(c[0], c[1])),
            format_height(side(c[1], c[2]))
        ))
    }

    /// A click (a press that did not become a drag) at (x, y).
    fn click(&mut self, x: f32, y: f32, out: &mut Outcome) {
        let hit = self.pick_hit(x, y);
        let part_face = hit.and_then(|(face, point)| match face.solid {
            SolidRef::Part(i) => Some((i, face.kind, point)),
            SolidRef::Context(_) => None,
        });
        match self.tool {
            Tool::Select | Tool::Draw => {
                if let Some(way) = hit.and_then(|(f, _)| self.way_of(f)) {
                    out.action = Some(Action::Select(way));
                }
            }
            Tool::Split => match self.split_start {
                None => match part_face {
                    Some((i, FaceKind::Roof, point)) => {
                        self.split_start = Some((i, point));
                        out.hint = Some("hint_split_second");
                        out.redraw = true;
                    }
                    _ => out.hint = Some("split_click_roof"),
                },
                Some((part, start)) => {
                    // The cut runs over the roof plane of the first click.
                    let Some(end) = self.hit_point(x, y) else {
                        return;
                    };
                    self.split_start = None;
                    self.tool = Tool::Select;
                    out.tool = Some(Tool::Select);
                    out.redraw = true;
                    match plan::split_line(
                        &self.scene,
                        part,
                        (start.x as f64, start.y as f64),
                        (end.x as f64, end.y as f64),
                    ) {
                        Ok(p) => out.action = Some(Action::Plan(p)),
                        Err(why) => out.hint = Some(why),
                    }
                }
            },
            Tool::SplitHeight => {
                let Some((i, FaceKind::Wall(_), point)) = part_face else {
                    out.hint = Some("split_height_click_wall");
                    return;
                };
                let at = snap_height(
                    point.z as f64,
                    &self.snap_heights(i),
                    self.snap_tolerance(),
                    true,
                );
                self.tool = Tool::Select;
                out.tool = Some(Tool::Select);
                out.redraw = true;
                match plan::split_height(&self.scene, i, at) {
                    Ok(p) => out.action = Some(Action::Plan(p)),
                    Err(why) => out.hint = Some(why),
                }
            }
        }
    }

    pub fn input(&mut self, input: Input) -> Outcome {
        let mut out = Outcome::default();
        match input {
            Input::Down { x, y, button, mods } => {
                let pan = button != Button::Left || mods.command || mods.alt;
                // A press on a roof, underside or wall may become a drag
                // that changes it.
                let drawing = self.tool == Tool::Draw && !pan;
                let draw = if drawing { self.draw_start(x, y) } else { None };
                let grab = if pan || drawing {
                    None
                } else {
                    self.pick_hit(x, y)
                        .and_then(|(face, point)| match face.solid {
                            SolidRef::Part(i) => match (face.kind, mods.shift) {
                                (FaceKind::Roof, true) => {
                                    Some(Grab::Vertical(i, VerticalEdit::Lift, point))
                                }
                                (FaceKind::Roof, false) => {
                                    Some(Grab::Vertical(i, VerticalEdit::Top, point))
                                }
                                (FaceKind::Bottom, _) => {
                                    Some(Grab::Vertical(i, VerticalEdit::Bottom, point))
                                }
                                (FaceKind::Wall(segment), shift) => Some(Grab::Wall(
                                    i,
                                    segment,
                                    point,
                                    if shift {
                                        ExtrudeKind::Move
                                    } else {
                                        ExtrudeKind::Reshape
                                    },
                                )),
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
                    wall: None,
                    draw,
                    rect: None,
                });
            }
            Input::Move { x, y, held } => match self.drag.as_mut() {
                Some(drag) if held.is_some() => {
                    let (dx, dy) = (x - drag.last.0, y - drag.last.1);
                    drag.last = (x, y);
                    if !drag.moved && (x - drag.start.0).hypot(y - drag.start.1) > CLICK_SLOP {
                        drag.moved = true;
                        match drag.grab {
                            Some(Grab::Vertical(part, edit, anchor)) => {
                                if let Some(p) = self.scene.building.parts.get(part) {
                                    drag.vertical = Some(Vertical {
                                        part,
                                        edit,
                                        anchor,
                                        current: p.heights.clone(),
                                    });
                                }
                            }
                            Some(Grab::Wall(part, segment, start, kind)) => {
                                drag.wall = Some(Wall {
                                    part,
                                    segment,
                                    start,
                                    offset: (0.0, 0.0),
                                    kind,
                                });
                            }
                            None => {}
                        }
                        if let Some((base_z, start, angle)) = drag.draw {
                            drag.rect = Some(Rect {
                                base_z,
                                start,
                                end: start,
                                angle,
                            });
                        }
                    }
                    if drag.rect.is_some() {
                        self.drag_rect(x, y);
                        out.redraw = true;
                        out.status = self.rect_status();
                    } else if drag.vertical.is_some() {
                        self.drag_vertical(x, y);
                        out.redraw = true;
                        out.status = self.vertical_status();
                    } else if drag.wall.is_some() {
                        self.drag_wall(x, y);
                        out.redraw = true;
                        out.status = self.wall_status();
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
                    let hit = self.pick_hit(x, y);
                    let hover = hit.map(|(f, _)| f);
                    let point = hit.map(|(_, p)| p);
                    let moved_guide = self.guide_follows_pointer() && point != self.hover_point;
                    self.hover_point = point;
                    if hover != self.hover || moved_guide {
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
                    if let Some(r) = drag.rect {
                        out.redraw = true;
                        let corners = rectangle(r.start, r.end, r.angle);
                        if signed_area(&corners).abs() >= 0.5 {
                            out.action =
                                Some(Action::Plan(plan::new_part(&self.scene, corners, r.base_z)));
                        }
                        self.tool = Tool::Select;
                        out.tool = Some(Tool::Select);
                        out.hint = Some("hint_select");
                    } else if let Some(v) = drag.vertical {
                        let part = self.scene.building.parts.get(v.part);
                        if let Some(part) = part.filter(|p| p.heights != v.current) {
                            out.action = Some(Action::SetTags {
                                way_id: part.way_id,
                                tags: retag_heights(&part.tags, &part.heights, &v.current)
                                    .into_iter()
                                    .collect(),
                                label: "height",
                            });
                            let mut shown = part.clone();
                            shown.heights = v.current;
                            self.pending = Some((v.part, shown));
                        }
                        out.redraw = true;
                    } else if let Some(w) = drag.wall {
                        out.redraw = true;
                        if let Some((plan, nodes)) = self.wall_plan(&w) {
                            let frame = self.scene.frame;
                            let geo = |p: (f64, f64)| frame.unproject(p);
                            if let Some(part) = self.scene.building.parts.get(w.part) {
                                let mut shown = part.clone();
                                shown.ring = plan_ring(&plan, &nodes);
                                out.action = Some(Action::Reshape {
                                    way_id: part.way_id,
                                    nodes: (plan.nodes
                                        != part
                                            .node_ids
                                            .iter()
                                            .map(|&id| PlanNode::Existing(id))
                                            .collect::<Vec<_>>())
                                    .then(|| plan.nodes.clone()),
                                    new_nodes: plan.new_nodes.iter().map(|&p| geo(p)).collect(),
                                    moved: plan.moved.iter().map(|&(id, p)| (id, geo(p))).collect(),
                                    label: "wall",
                                });
                                self.pending = Some((w.part, shown));
                            }
                        }
                    } else if !drag.moved {
                        self.click(x, y, &mut out);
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
        self.add_tool_guides(&mut building);

        let aspect = self.size.0 as f32 / self.size.1 as f32;
        let vp = self.camera.view_proj(aspect, self.scene_radius);
        self.frame.clear(SKY);
        let half = self.scene.ground_half() as f32;
        match &self.ground {
            Some(g) => {
                let frame = &self.scene.frame;
                let nw = frame.project((g.bounds.2, g.bounds.1));
                let se = frame.project((g.bounds.0, g.bounds.3));
                draw_textured_ground(
                    &mut self.frame,
                    vp,
                    half,
                    -0.02,
                    &g.texture,
                    TextureRect {
                        west: nw.0 as f32,
                        north: nw.1 as f32,
                        east: se.0 as f32,
                        south: se.1 as f32,
                    },
                    [214, 222, 209],
                );
            }
            None => draw(&mut self.frame, &ground_mesh(half), vp),
        }
        draw(&mut self.frame, &self.context, vp);
        draw(&mut self.frame, &building, vp);
        draw_lines(&mut self.frame, &self.context, vp);
        draw_lines(&mut self.frame, &building, vp);
        &self.frame
    }

    /// What the current tool shows over the building: the rectangle being
    /// drawn, the line a Split would cut along, the height a Stack would cut
    /// at.
    fn add_tool_guides(&self, m: &mut Mesh) {
        if let Some(r) = self.drag.as_ref().and_then(|d| d.rect.as_ref()) {
            let corners = rectangle(r.start, r.end, r.angle);
            if signed_area(&corners).abs() > 1e-3 {
                add_preview_solid(
                    m,
                    &Solid {
                        way_id: 0,
                        node_ids: Vec::new(),
                        movable: Vec::new(),
                        ring: corners.to_vec(),
                        heights: Heights {
                            min_height: r.base_z,
                            height: r.base_z + 0.3,
                            roof_height: 0.0,
                        },
                        roof: RoofShape::Flat,
                        tags: Default::default(),
                        wall_colour: None,
                        roof_colour: None,
                        is_outline: false,
                    },
                );
            }
        }
        match (self.tool, self.split_start, self.hover_point) {
            (Tool::Split, Some((_, start)), Some(end)) => {
                let a = start + Vec3::Z * 0.05;
                let b = Vec3::new(end.x, end.y, start.z + 0.05);
                // Long enough to show the whole cut.
                let dir = (b - a).normalize_or_zero();
                let reach = self.scene.building_radius as f32 * 2.5;
                add_guide_line(m, a - dir * reach, a + dir * reach);
            }
            (Tool::SplitHeight, _, Some(point)) => {
                let wall = self.hover.and_then(|f| match (f.solid, f.kind) {
                    (SolidRef::Part(i), FaceKind::Wall(_)) => self.scene.building.parts.get(i),
                    _ => None,
                });
                if let Some(solid) = wall {
                    let n = solid.ring.len();
                    for k in 0..n {
                        let (p, q) = (solid.ring[k], solid.ring[(k + 1) % n]);
                        add_guide_line(
                            m,
                            Vec3::new(p.0 as f32, p.1 as f32, point.z),
                            Vec3::new(q.0 as f32, q.1 as f32, point.z),
                        );
                    }
                }
            }
            _ => {}
        }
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

    /// A pixel on a wall of part 0 that faces the camera, and which wall.
    fn visible_wall(s: &mut Session) -> (Vec2, usize) {
        s.render();
        let part = s.scene.building.parts[0].clone();
        let n = part.ring.len();
        for seg in 0..n {
            let (a, b) = (part.ring[seg], part.ring[(seg + 1) % n]);
            let mid = Vec3::new(
                ((a.0 + b.0) / 2.0) as f32,
                ((a.1 + b.1) / 2.0) as f32,
                part.heights.height as f32 / 2.0,
            );
            let at = s.project(mid).unwrap();
            if let Some((face, _)) = s.pick_hit(at.x, at.y) {
                if face.solid == SolidRef::Part(0) && face.kind == FaceKind::Wall(seg) {
                    return (at, seg);
                }
            }
        }
        panic!("no wall faces the camera");
    }

    fn pull(s: &mut Session, from: Vec2, mods: Mods) -> Outcome {
        s.input(Input::Down {
            x: from.x,
            y: from.y,
            button: Button::Left,
            mods,
        });
        let mut shown = None;
        for step in 1..=5 {
            let out = s.input(Input::Move {
                x: from.x,
                y: from.y + 12.0 * step as f32,
                held: Some(Button::Left),
            });
            assert!(out.redraw);
            shown = out.status.or(shown);
            s.render();
        }
        assert!(shown.expect("a length is shown").ends_with(" m"));
        s.input(Input::Up {
            x: from.x,
            y: from.y + 60.0,
            button: Button::Left,
        })
    }

    #[test]
    fn pulling_a_free_wall_moves_its_two_nodes_and_creates_none() {
        let mut s = Session::new(scene(), (640, 480));
        let (at, _) = visible_wall(&mut s);
        let out = pull(&mut s, at, Mods::default());
        let Some(Action::Reshape {
            way_id,
            nodes,
            new_nodes,
            moved,
            ..
        }) = out.action
        else {
            panic!("expected a reshape, got {:?}", out.action);
        };
        assert_eq!(way_id, 2);
        assert!(new_nodes.is_empty(), "a rectangle's wall just moves");
        assert_eq!(moved.len(), 2);
        assert_eq!(nodes, None, "the node list stays as it is");
        // The part is drawn as edited until the data comes back.
        assert!(s.pending.is_some());
    }

    #[test]
    fn a_wall_with_shared_corners_is_pulled_out_on_copies() {
        let mut scene = scene();
        // Every node of the part is shared with something else.
        scene.building.parts[0].movable = vec![false; 5];
        let mut s = Session::new(scene, (640, 480));
        let (at, _) = visible_wall(&mut s);
        let out = pull(&mut s, at, Mods::default());
        let Some(Action::Reshape {
            nodes,
            new_nodes,
            moved,
            ..
        }) = out.action
        else {
            panic!("expected a reshape, got {:?}", out.action);
        };
        assert_eq!(new_nodes.len(), 2, "two copies at the pulled edge");
        assert!(moved.is_empty());
        assert_eq!(nodes.expect("a longer list").len(), 7);
    }

    fn click_at(s: &mut Session, at: Vec2) -> Outcome {
        s.input(Input::Down {
            x: at.x,
            y: at.y,
            button: Button::Left,
            mods: Mods::default(),
        });
        s.input(Input::Up {
            x: at.x,
            y: at.y,
            button: Button::Left,
        })
    }

    fn plan_of(out: &Outcome) -> &Plan {
        match &out.action {
            Some(Action::Plan(p)) => p,
            other => panic!("expected a plan, got {other:?}"),
        }
    }

    #[test]
    fn drawing_a_rectangle_on_the_ground_makes_a_new_part() {
        let mut s = Session::new(scene(), (640, 480));
        s.render();
        assert_eq!(s.set_tool(Tool::Draw), "hint_draw");
        let c = s.scene.building.parts[0].centroid();
        // Open ground east of the building.
        let from = s
            .project(Vec3::new(c.0 as f32 + 45.0, c.1 as f32, 0.0))
            .unwrap();
        s.input(Input::Down {
            x: from.x,
            y: from.y,
            button: Button::Left,
            mods: Mods::default(),
        });
        let mut size = None;
        for step in 1..=4 {
            let out = s.input(Input::Move {
                x: from.x + 14.0 * step as f32,
                y: from.y + 9.0 * step as f32,
                held: Some(Button::Left),
            });
            assert!(out.redraw);
            size = out.status.or(size);
            s.render();
        }
        assert!(size.unwrap().contains('×'));
        let out = s.input(Input::Up {
            x: from.x + 56.0,
            y: from.y + 36.0,
            button: Button::Left,
        });
        let plan = plan_of(&out);
        assert_eq!(plan.label, "new_part");
        assert_eq!(
            plan.ops
                .iter()
                .filter(|o| matches!(o, plan::Op::CreateNode { .. }))
                .count(),
            4
        );
        assert_eq!(out.tool, Some(Tool::Select), "the tool is used up");
        assert_eq!(s.tool(), Tool::Select);
    }

    #[test]
    fn two_clicks_across_a_roof_cut_the_part() {
        let mut s = Session::new(scene(), (640, 480));
        s.render();
        s.set_tool(Tool::Split);
        let part = s.scene.building.parts[0].clone();
        let (c, top) = (part.centroid(), part.heights.height as f32);
        let on_roof = |dy: f64| {
            s.project(Vec3::new(c.0 as f32, (c.1 + dy) as f32, top))
                .unwrap()
        };
        let (first, second) = (on_roof(-6.0), on_roof(6.0));
        // The first click only starts the cut; a click off the roof is told so.
        let off = click_at(&mut s, Vec2::new(5.0, 5.0));
        assert_eq!(off.hint, Some("split_click_roof"));
        let out = click_at(&mut s, first);
        assert_eq!(out.hint, Some("hint_split_second"));
        assert!(out.action.is_none());
        let out = click_at(&mut s, second);
        let plan = plan_of(&out);
        assert_eq!(plan.label, "split");
        assert_eq!(out.tool, Some(Tool::Select));
    }

    #[test]
    fn a_click_on_a_wall_stacks_the_part_at_that_height() {
        let mut s = Session::new(scene(), (640, 480));
        let (at, _) = visible_wall(&mut s);
        s.set_tool(Tool::SplitHeight);
        let off = click_at(&mut s, Vec2::new(5.0, 5.0));
        assert_eq!(off.hint, Some("split_height_click_wall"));
        let out = click_at(&mut s, at);
        let plan = plan_of(&out);
        assert_eq!(plan.label, "split_height");
        assert_eq!(s.tool(), Tool::Select);
    }

    #[test]
    fn imagery_is_draped_over_the_ground_and_clear_pixels_show_the_ground() {
        let mut s = Session::new(scene(), (640, 480));
        let count = |s: &mut Session, rgb: [u8; 3]| {
            s.render()
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[..3] == rgb)
                .count()
        };
        let non_sky = |s: &mut Session| {
            s.render()
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[..3] != SKY[..3])
                .count()
        };
        let plain = non_sky(&mut s);
        assert!(plain > 10_000, "the bare ground is drawn: {plain}");

        // A 2 x 2 picture of the whole ground square: left column red,
        // right column blue.
        let red = [255u8, 0, 0, 255];
        let blue = [0u8, 0, 255, 255];
        let rgba: Vec<u8> = [red, blue, red, blue].concat();
        assert!(s.set_ground(2, 2, rgba, s.scene.ground_bounds()));
        let reds = count(&mut s, [255, 0, 0]);
        let blues = count(&mut s, [0, 0, 255]);
        assert!(reds > 3_000 && blues > 3_000, "{reds} red, {blues} blue");
        assert!(
            non_sky(&mut s) > plain * 9 / 10,
            "the ground is still all there"
        );
        assert_eq!(count(&mut s, [214, 222, 209]), 0, "no bare ground shows");

        // Pixels the imagery lacks (clear) leave the plain ground.
        let clear = vec![0u8; 2 * 2 * 4];
        assert!(s.set_ground(2, 2, clear, s.scene.ground_bounds()));
        assert!(count(&mut s, [214, 222, 209]) > plain / 3);
        // A picture that is not w * h * 4 bytes is refused.
        assert!(!s.set_ground(2, 2, vec![0; 3], s.scene.ground_bounds()));
        // It survives a data reload.
        let ground = s.set_ground(2, 2, [red; 4].concat(), s.scene.ground_bounds());
        assert!(ground);
        let scene = s.scene.clone();
        s.replace_scene(scene);
        assert!(count(&mut s, [255, 0, 0]) > 3_000);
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
