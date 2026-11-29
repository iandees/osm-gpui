//! The extension itself: the commands and events of the app, turned into
//! [`Session`] calls, with the host's data read into a [`World`] and the
//! picture shown on a canvas.

use osm_gpui_extension_api::{
    self as osm, Bounds, ButtonStyle, Canvas, CanvasInput, EditOp, Element, Extension, FeatureKind,
    FeatureRef, Features, LatLon, Member, MouseButton, NewNode, NewWay, NodeMove, Panel, Pointer,
    RelationMembers, TagEdit, WayNodes,
};

use crate::extrude::PlanNode;
use crate::model::{BuildingRoot, Scene};
use crate::plan::{Op, Plan};
use crate::session::{Action, Button, Input, Mods, Session, Tool};
use crate::world::{build_scene, resolve_root, MemberKind, Relation, Way, World};

const CANVAS: &str = "view";

/// The imagery picture asked for is at most this many pixels on a side.
const GROUND_PX: u32 = 1024;
/// The side-panel section with the tools.
const TOOLS_PANEL: &str = "tools";

/// New features are named by negative handles counting down from here.
const HANDLE_BASE: i64 = 1 << 40;

/// How far around the building the data is read, metres.
const AREA_RADIUS_M: f64 = 450.0;

/// Where the view is open.
struct Open {
    session: Session,
    root: BuildingRoot,
    /// What the data was read around, for reading it again.
    around: Bounds,
    /// Physical pixels per logical pixel of the pane.
    scale: f32,
}

impl Open {
    /// Whether `target` is the building shown or one of its parts.
    fn contains(&self, target: &FeatureRef) -> bool {
        let building = &self.session.scene.building;
        match target.kind {
            FeatureKind::Relation => self.root == BuildingRoot::Relation(target.id),
            FeatureKind::Way => {
                building.part_index(target.id).is_some()
                    || building
                        .outline
                        .as_ref()
                        .is_some_and(|o| o.way_id == target.id)
            }
            FeatureKind::Node => false,
        }
    }
}

struct Building3d {
    open: Option<Open>,
}

fn add(world: &mut World, f: &Features) {
    for n in &f.nodes {
        world.nodes.insert(n.id, (n.at.lat, n.at.lon));
        if !n.tags.is_empty() {
            world.tagged_nodes.insert(n.id);
        }
    }
    for w in &f.ways {
        world.ways.insert(
            w.id,
            Way {
                id: w.id,
                nodes: w.nodes.clone(),
                tags: w.tags.iter().cloned().collect(),
            },
        );
    }
    for r in &f.relations {
        if world.relations.iter().any(|x| x.id == r.id) {
            continue;
        }
        world.relations.push(Relation {
            id: r.id,
            members: r
                .members
                .iter()
                .map(|m| {
                    let kind = match m.kind {
                        FeatureKind::Node => MemberKind::Node,
                        FeatureKind::Way => MemberKind::Way,
                        FeatureKind::Relation => MemberKind::Relation,
                    };
                    (kind, m.id, m.role.clone())
                })
                .collect(),
            tags: r.tags.iter().cloned().collect(),
        });
    }
}

/// A square of `radius` metres around the middle of `nodes`.
fn around_nodes(f: &Features, radius: f64) -> Option<Bounds> {
    let mut it = f.nodes.iter();
    let first = it.next()?;
    let (mut min_lat, mut max_lat) = (first.at.lat, first.at.lat);
    let (mut min_lon, mut max_lon) = (first.at.lon, first.at.lon);
    for n in it {
        min_lat = min_lat.min(n.at.lat);
        max_lat = max_lat.max(n.at.lat);
        min_lon = min_lon.min(n.at.lon);
        max_lon = max_lon.max(n.at.lon);
    }
    let (lat, lon) = ((min_lat + max_lat) / 2.0, (min_lon + max_lon) / 2.0);
    let dlat = radius / 111_320.0;
    let dlon = dlat / lat.to_radians().cos().max(0.01);
    Some(Bounds {
        min_lat: lat - dlat,
        max_lat: lat + dlat,
        min_lon: lon - dlon,
        max_lon: lon + dlon,
    })
}

fn world_around(area: Bounds) -> World {
    let mut world = World::default();
    add(&mut world, &osm::query_area(area));
    world
}

fn button(b: MouseButton) -> Button {
    match b {
        MouseButton::Left => Button::Left,
        MouseButton::Right => Button::Right,
        MouseButton::Middle => Button::Middle,
    }
}

fn mods(m: &osm::Modifiers) -> Mods {
    Mods {
        shift: m.shift,
        alt: m.alt,
        command: m.command,
    }
}

fn member_kind(k: MemberKind) -> FeatureKind {
    match k {
        MemberKind::Node => FeatureKind::Node,
        MemberKind::Way => FeatureKind::Way,
        MemberKind::Relation => FeatureKind::Relation,
    }
}

/// A plan's operations as the host's edit operations.
fn edit_ops(plan: &Plan) -> Vec<EditOp> {
    plan.ops
        .iter()
        .map(|op| match op {
            Op::CreateNode { handle, at } => EditOp::CreateNode(NewNode {
                handle: *handle,
                at: LatLon {
                    lat: at.0,
                    lon: at.1,
                },
                tags: Vec::new(),
            }),
            Op::CreateWay {
                handle,
                nodes,
                tags,
            } => EditOp::CreateWay(NewWay {
                handle: *handle,
                nodes: nodes.clone(),
                tags: tags.clone(),
            }),
            Op::SetWayNodes { way, nodes } => EditOp::SetWayNodes(WayNodes {
                id: *way,
                nodes: nodes.clone(),
            }),
            Op::SetTags { way, tags } => EditOp::SetTags(TagEdit {
                target: FeatureRef {
                    kind: FeatureKind::Way,
                    id: *way,
                },
                tags: tags.clone(),
            }),
            Op::SetRelationMembers { relation, members } => {
                EditOp::SetRelationMembers(RelationMembers {
                    id: *relation,
                    members: members
                        .iter()
                        .map(|(kind, id, role)| Member {
                            kind: member_kind(*kind),
                            id: *id,
                            role: role.clone(),
                        })
                        .collect(),
                })
            }
        })
        .collect()
}

impl Building3d {
    /// The tools section of the side panel: one button per tool, the
    /// current one highlighted, and what it does next.
    fn show_tools(&self) {
        let Some(open) = self.open.as_ref() else {
            osm::show_panel(TOOLS_PANEL, None);
            return;
        };
        let current = open.session.tool();
        let button = |id: &str, tool: Tool| {
            osm::button(
                id,
                &osm::t(&format!("tool.{id}")),
                if tool == current {
                    ButtonStyle::Primary
                } else {
                    ButtonStyle::Secondary
                },
            )
        };
        let hint = match current {
            Tool::Select => "hint_select",
            Tool::Draw => "hint_draw",
            Tool::Split if open.session.splitting() => "hint_split_second",
            Tool::Split => "hint_split_first",
            Tool::SplitHeight => "hint_split_height",
        };
        osm::show_panel(
            TOOLS_PANEL,
            Some(&Panel {
                title: osm::t("tools_title"),
                elements: vec![
                    Element::Buttons(vec![
                        button("select", Tool::Select),
                        button("draw", Tool::Draw),
                    ]),
                    Element::Buttons(vec![
                        button("split", Tool::Split),
                        button("split_height", Tool::SplitHeight),
                    ]),
                    Element::Muted(osm::t(&format!("status.{hint}"))),
                ],
            }),
        );
    }

    fn show(&mut self) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        let frame = open.session.render();
        osm::show_canvas(
            CANVAS,
            Some(&Canvas {
                title: osm::t("title"),
                width: frame.width as u32,
                height: frame.height as u32,
                rgba: frame.rgba.clone(),
            }),
        );
    }

    /// The first selected way, or the one a selected relation... as the
    /// feature to open.
    fn selected_feature() -> Option<FeatureRef> {
        osm::selection()
            .into_iter()
            .find(|f| matches!(f.kind, FeatureKind::Way | FeatureKind::Relation))
    }

    /// The building `target` belongs to, the area its data was read around,
    /// and its scene.
    fn scene_for(target: FeatureRef) -> osm::Result<(BuildingRoot, Bounds, Scene)> {
        let first = osm::get_features(&[target]);
        let Some(around) = around_nodes(&first, AREA_RADIUS_M) else {
            return Err(osm::t("not_loaded"));
        };
        let mut world = world_around(around);
        add(&mut world, &first);
        let root = match target.kind {
            FeatureKind::Relation => BuildingRoot::Relation(target.id),
            _ => {
                // A way may belong to a building relation the area query
                // did not reach.
                add(
                    &mut world,
                    &Features {
                        nodes: Vec::new(),
                        ways: Vec::new(),
                        relations: osm::relations_of(target),
                    },
                );
                resolve_root(&world, target.id).ok_or_else(|| osm::t("not_a_building"))?
            }
        };
        let scene = build_scene(&world, root).ok_or_else(|| osm::t("not_a_building"))?;
        Ok((root, around, scene))
    }

    /// Show the building of `target`: a new view, keeping the size of the
    /// pane when one is open.
    fn open_feature(&mut self, target: FeatureRef) -> osm::Result<()> {
        let (root, around, scene) = Self::scene_for(target)?;
        let (size, scale) = match self.open.as_ref() {
            Some(o) => (o.session.size(), o.scale),
            None => ((800, 400), 1.0),
        };
        let mut session = Session::new(scene, size);
        session.select_way(Some(target.id));
        self.open = Some(Open {
            session,
            root,
            around,
            scale,
        });
        self.show();
        self.show_tools();
        // The imagery arrives later, in `ground_imagery`.
        if let Some(open) = self.open.as_ref() {
            let (min_lat, min_lon, max_lat, max_lon) = open.session.scene.ground_bounds();
            osm::request_ground_imagery(
                Bounds {
                    min_lat,
                    min_lon,
                    max_lat,
                    max_lon,
                },
                GROUND_PX,
            );
        }
        Ok(())
    }

    fn open_selected(&mut self) -> osm::Result<()> {
        let Some(target) = Self::selected_feature() else {
            return Err(osm::t("select_a_building"));
        };
        self.open_feature(target)
    }

    /// Mark the part of the building whose way is selected in the app.
    fn highlight(&mut self, way: Option<i64>) {
        if self
            .open
            .as_mut()
            .is_some_and(|o| o.session.select_way(way))
        {
            self.show();
        }
    }

    fn reload(&mut self) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        let world = world_around(open.around);
        match build_scene(&world, open.root) {
            Some(scene) => {
                open.session.replace_scene(scene);
                self.show();
            }
            None => {
                // The building is gone (deleted, or undone away).
                self.open = None;
                osm::show_canvas(CANVAS, None);
                osm::show_panel(TOOLS_PANEL, None);
            }
        }
    }

    fn pointer(&mut self, input: Input) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        let out = open.session.input(input);
        if let Some(status) = &out.status {
            osm::set_status(status);
        }
        if let Some(hint) = out.hint {
            osm::set_status(&osm::t(&format!("status.{hint}")));
        }
        if out.tool == Some(Tool::Select) && out.hint.is_none() {
            osm::set_status(&osm::t("status.hint_select"));
        }
        let tool_changed = out.tool.is_some() || out.hint.is_some();
        match out.action {
            Some(Action::Select(way)) => {
                osm::select(&[FeatureRef {
                    kind: FeatureKind::Way,
                    id: way,
                }]);
                open.session.select_way(Some(way));
                self.show();
            }
            Some(Action::SetTags {
                way_id,
                tags,
                label,
            }) => {
                osm::edit(
                    &osm::t(&format!("history.{label}")),
                    &[EditOp::SetTags(TagEdit {
                        target: FeatureRef {
                            kind: FeatureKind::Way,
                            id: way_id,
                        },
                        tags,
                    })],
                );
                osm::select(&[FeatureRef {
                    kind: FeatureKind::Way,
                    id: way_id,
                }]);
                open.session.select_way(Some(way_id));
                self.show();
            }
            Some(Action::Reshape {
                way_id,
                nodes,
                new_nodes,
                moved,
                label,
            }) => {
                // New nodes are named by handles far from any real id, so
                // they cannot be taken for existing local features.
                let handle = |i: usize| -HANDLE_BASE - i as i64;
                let mut ops: Vec<EditOp> = new_nodes
                    .iter()
                    .enumerate()
                    .map(|(i, &(lat, lon))| {
                        EditOp::CreateNode(NewNode {
                            handle: handle(i),
                            at: LatLon { lat, lon },
                            tags: Vec::new(),
                        })
                    })
                    .collect();
                if let Some(nodes) = nodes {
                    ops.push(EditOp::SetWayNodes(WayNodes {
                        id: way_id,
                        nodes: nodes
                            .iter()
                            .map(|n| match *n {
                                PlanNode::Existing(id) => id,
                                PlanNode::New(i) => handle(i),
                            })
                            .collect(),
                    }));
                }
                if !moved.is_empty() {
                    ops.push(EditOp::MoveNodes(
                        moved
                            .iter()
                            .map(|&(id, (lat, lon))| NodeMove {
                                id,
                                at: LatLon { lat, lon },
                            })
                            .collect(),
                    ));
                }
                osm::edit(&osm::t(&format!("history.{label}")), &ops);
                osm::select(&[FeatureRef {
                    kind: FeatureKind::Way,
                    id: way_id,
                }]);
                open.session.select_way(Some(way_id));
                self.show();
            }
            Some(Action::Plan(plan)) => {
                osm::edit(
                    &osm::t(&format!("history.{}", plan.label)),
                    &edit_ops(&plan),
                );
                if let Some(select) = plan.select {
                    osm::select(&[FeatureRef {
                        kind: FeatureKind::Way,
                        id: select,
                    }]);
                    if select > 0 {
                        open.session.select_way(Some(select));
                    }
                }
                self.show();
            }
            None if out.redraw => self.show(),
            None => {}
        }
        if tool_changed {
            self.show_tools();
        }
    }
}

impl Extension for Building3d {
    fn new() -> Self {
        Building3d { open: None }
    }

    fn run_command(&mut self, id: &str) -> osm::Result<()> {
        match id {
            "open" => self.open_selected(),
            other => Err(format!("unknown command {other}")),
        }
    }

    fn ground_imagery(&mut self, image: Option<osm::GroundImage>) -> osm::Result<()> {
        let Some(open) = self.open.as_mut() else {
            return Ok(());
        };
        let Some(image) = image else {
            return Ok(());
        };
        let b = image.bounds;
        if open.session.set_ground(
            image.width as usize,
            image.height as usize,
            image.rgba,
            (b.min_lat, b.min_lon, b.max_lat, b.max_lon),
        ) {
            self.show();
        }
        Ok(())
    }

    fn panel_button(
        &mut self,
        panel: &str,
        button: &str,
        _inputs: &osm::Inputs,
    ) -> osm::Result<()> {
        if panel != TOOLS_PANEL {
            return Ok(());
        }
        let tool = match button {
            "select" => Tool::Select,
            "draw" => Tool::Draw,
            "split" => Tool::Split,
            "split_height" => Tool::SplitHeight,
            _ => return Ok(()),
        };
        let Some(open) = self.open.as_mut() else {
            return Ok(());
        };
        let hint = open.session.set_tool(tool);
        osm::set_status(&osm::t(&format!("status.{hint}")));
        self.show();
        self.show_tools();
        Ok(())
    }

    fn selection_changed(&mut self) -> osm::Result<()> {
        let Some(target) = Self::selected_feature() else {
            // Nothing (or only a node) is selected: no part is highlighted.
            self.highlight(None);
            return Ok(());
        };
        let Some((contained, current)) = self.open.as_ref().map(|o| (o.contains(&target), o.root))
        else {
            return Ok(());
        };
        let way = (target.kind == FeatureKind::Way).then_some(target.id);
        // Part of the building already shown: just highlight it.
        if contained {
            self.highlight(way);
            return Ok(());
        }
        // Something else: a part just made (the data follows in a moment),
        // or another building, which the view moves to. A feature that is
        // not a building leaves the view as it is.
        match Self::scene_for(target) {
            Ok((root, _, _)) if root == current => {
                self.reload();
                self.highlight(way);
            }
            Ok(_) => self.open_feature(target)?,
            Err(_) => self.highlight(None),
        }
        Ok(())
    }

    fn data_changed(&mut self) -> osm::Result<()> {
        self.reload();
        Ok(())
    }

    fn canvas_event(&mut self, canvas: &str, event: CanvasInput) -> osm::Result<()> {
        if canvas != CANVAS {
            return Ok(());
        }
        let scale = self.open.as_ref().map_or(1.0, |o| o.scale).max(0.1);
        let at = |p: &Pointer| (p.x / scale, p.y / scale);
        match event {
            CanvasInput::Resized(size) => {
                let Some(open) = self.open.as_mut() else {
                    return Ok(());
                };
                open.scale = size.scale.max(0.1);
                // Draw at the pane's logical size: the pane stretches it.
                open.session.set_size((
                    (size.width as f32 / open.scale).round() as u32,
                    (size.height as f32 / open.scale).round() as u32,
                ));
                self.show();
            }
            CanvasInput::PointerDown(p) => {
                let (x, y) = at(&p);
                if let Some(b) = p.button {
                    self.pointer(Input::Down {
                        x,
                        y,
                        button: button(b),
                        mods: mods(&p.modifiers),
                    });
                }
            }
            CanvasInput::PointerMove(p) => {
                let (x, y) = at(&p);
                self.pointer(Input::Move {
                    x,
                    y,
                    held: p.button.map(button),
                });
            }
            CanvasInput::PointerUp(p) => {
                let (x, y) = at(&p);
                if let Some(b) = p.button {
                    self.pointer(Input::Up {
                        x,
                        y,
                        button: button(b),
                    });
                }
            }
            CanvasInput::PointerLeave => self.pointer(Input::Leave),
            CanvasInput::Scroll(s) => self.pointer(Input::Scroll {
                x: s.x / scale,
                y: s.y / scale,
                dy: s.dy,
            }),
            CanvasInput::Closed => {
                self.open = None;
                osm::show_panel(TOOLS_PANEL, None);
            }
        }
        Ok(())
    }
}

osm_gpui_extension_api::register_extension!(Building3d);
