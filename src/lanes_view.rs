//! The Lanes side-panel section: the selected road drawn top-down as a strip
//! of lanes (as its `lanes*` and `turn:lanes*` tags describe them), with
//! buttons to add or remove lanes in each direction and to toggle the turn
//! arrows of the chosen lane. Each change is one undo step. The tag logic is
//! `osm_gpui::lanes`.

use gpui::{canvas, div, point, prelude::*, px, Context, MouseDownEvent, Pixels, Point, Window};
use gpui_component::ActiveTheme;

use osm_gpui::ids::{NodeId, WayId};
use osm_gpui::lanes::{
    is_road, lane_tags_text, parking_is_physical, parse_lane_tags, paste_changes, Arrow, Category,
    Contraflow, ContraflowKind, CycleDir, CycleKind, CycleSide, DirLanes, Group, LaneConfig,
    LaneEdit, ParkingSide, Side, PARKING_KINDS, PARKING_ORIENTATIONS,
};
use osm_gpui::layers::{EditableLayer, LayerId};
use osm_gpui::map_lanes::{lane_tint, BIKE_TINT, KERB_STRIP};
use osm_gpui::selection::{FeatureKind, FeatureRef};
use osm_gpui::tags::Tags;
use osm_gpui::ui::style::{hint, muted_text_size};
use osm_gpui::{tr, tr_count};

use crate::road_paint::{
    bike_glyph_on, fill, lane_divider, lane_glyph, stroke, WindowCanvas, ARROW, ASPHALT,
    CENTRE_LINE, LANE_LINE, V,
};
use crate::selection_actions::{record_edit, refused};
use crate::side_panel::SidePanelSection;
use crate::undo::{EditLabel, UndoableAction};
use crate::MapViewer;

/// Height of one lane in the strip, in pixels.
const LANE_H: f32 = 28.0;
/// Space above and below the road.
const MARGIN: f32 = 10.0;
/// Space left and right of the road, where the end badges sit.
const INSET: f32 = 30.0;
/// Diameter of an end badge.
const BADGE: f32 = 20.0;

/// The way's first node ("A", the strip's left end) and last node ("B", its
/// right end): the same badges mark them on the map, so the strip's
/// directions can be matched to the road.
pub(crate) const END_A: u32 = 0xE8590C;
pub(crate) const END_B: u32 = 0x1E6FE8;

/// A round end badge with its letter.
fn end_badge(letter: &'static str, colour: u32) -> gpui::Div {
    div()
        .size(px(BADGE))
        .flex_shrink_0()
        .rounded_full()
        .border_2()
        .border_color(gpui::white())
        .bg(gpui::rgb(colour))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(11.))
        .font_weight(gpui::FontWeight::BOLD)
        .text_color(gpui::white())
        .child(letter)
}

/// A lane of the strip: its group and index (left to right as that group's
/// driver sees them).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Row {
    group: Group,
    lane: usize,
}

/// The strip's rows top to bottom: backward lanes (their driver's leftmost
/// at the bottom, by the centre line), shared centre lanes, then forward
/// lanes (leftmost at the top). Forward traffic drives to the right.
///
/// Left-hand traffic swaps the directions: the forward lanes are on top.
fn rows(c: &LaneConfig, left_hand: bool) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut push = |group, count: u32, rev: bool| {
        let lanes: Vec<usize> = (0..count as usize).collect();
        if rev {
            rows.extend(lanes.into_iter().rev().map(|lane| Row { group, lane }));
        } else {
            rows.extend(lanes.into_iter().map(|lane| Row { group, lane }));
        }
    };
    let backward = |push: &mut dyn FnMut(Group, u32, bool)| {
        if let Some(b) = &c.backward {
            push(Group::Backward, b.count, true);
        }
    };
    let forward = |push: &mut dyn FnMut(Group, u32, bool)| {
        if let Some(f) = &c.forward {
            push(Group::Forward, f.count, false);
        }
    };
    if left_hand {
        forward(&mut push);
        push(Group::BothWays, c.both_ways.count, false);
        backward(&mut push);
    } else {
        backward(&mut push);
        push(Group::BothWays, c.both_ways.count, false);
        forward(&mut push);
    }
    rows
}

/// Height of a parking band beside the road, of a cycle lane or track, and
/// of the kerb strip between a track and the road.
const CYCLE_H: f32 = 16.0;
const KERB_H: f32 = 4.0;

/// Height of a side's parking band in the strip: the map's depth for its
/// orientation, at the strip's scale (a lane is `LANE_H` tall and 3 m wide),
/// or 0 when it has none.
fn park_h(p: &ParkingSide) -> f32 {
    osm_gpui::map_lanes::parking_depth_m(p)
        .map_or(0.0, |m| m * LANE_H / osm_gpui::map_lanes::LANE_WIDTH_M)
}

fn parking_band(p: &ParkingSide) -> bool {
    parking_is_physical(&p.kind)
}

/// A side's cycle lane or track, if it has one drawn beside the lanes.
fn cycle_band(c: &LaneConfig, side: Side) -> Option<CycleSide> {
    match side {
        Side::Left => c.cycle_left,
        Side::Right => c.cycle_right,
    }
    .filter(|cs| matches!(cs.kind, CycleKind::Lane | CycleKind::Track))
}

/// Space above (`Side::Left`, the way's left) or below the lanes for the
/// cycle lane or track and parking band on that side.
fn side_extra(c: &LaneConfig, side: Side) -> f32 {
    let p = if side == Side::Left {
        &c.parking_left
    } else {
        &c.parking_right
    };
    let cycle = cycle_band(c, side).map_or(0.0, |cs| {
        CYCLE_H
            + if cs.kind == CycleKind::Track {
                KERB_H
            } else {
                0.0
            }
    });
    cycle + park_h(p)
}

/// Top of the first lane row.
fn road_top(c: &LaneConfig) -> f32 {
    MARGIN + side_extra(c, Side::Left)
}

/// Height of the whole strip.
fn strip_height(c: &LaneConfig) -> f32 {
    road_top(c)
        + (c.forward.as_ref().map_or(0, |d| d.count)
            + c.backward.as_ref().map_or(0, |d| d.count)
            + c.both_ways.count) as f32
            * LANE_H
        + side_extra(c, Side::Right)
        + MARGIN
}

/// A short description of a lane's access tags, for its label in the strip.
fn lane_label(d: &DirLanes, lane: usize) -> String {
    [
        (Category::Vehicle, "vehicle"),
        (Category::Bicycle, "bicycle"),
        (Category::Cycleway, "cycleway"),
        (Category::Bus, "psv"),
        (Category::BusOnly, "bus"),
        (Category::Hov, "hov"),
    ]
    .iter()
    .filter_map(|&(cat, name)| {
        let v = d.attr(cat, lane);
        (!v.is_empty()).then(|| format!("{name}={v}"))
    })
    .collect::<Vec<_>>()
    .join(" ")
}

/// Cars standing in a parking band between `y0` and `y1`.
fn paint_parking(
    p: &ParkingSide,
    (x0, x1): (f32, f32),
    (y0, y1): (f32, f32),
    window: &mut Window,
    o: Point<Pixels>,
) {
    fill(
        window,
        o,
        &[V(x0, y0), V(x1, y0), V(x1, y1), V(x0, y1)],
        0x464B52,
    );
    let h = y1 - y0;
    let (cw, pitch, slant) = match p.orientation.as_str() {
        "perpendicular" => (10.0, 16.0, 0.0),
        "diagonal" => (10.0, 16.0, 6.0),
        _ => (22.0, 30.0, 0.0),
    };
    let ch = if p.orientation == "perpendicular" || p.orientation == "diagonal" {
        h - 4.0
    } else {
        h - 8.0
    };
    let top = y0 + (h - ch) / 2.0;
    let mut x = x0 + 10.0;
    while x + cw + slant < x1 - 6.0 {
        fill(
            window,
            o,
            &[
                V(x + slant, top),
                V(x + slant + cw, top),
                V(x + cw, top + ch),
                V(x, top + ch),
            ],
            0xAEB3BB,
        );
        x += pitch;
    }
}

fn paint_strip(c: &LaneConfig, left_hand: bool, width: f32, o: Point<Pixels>, window: &mut Window) {
    let rows = rows(c, left_hand);
    let (x0, x1) = (INSET, width - INSET);
    let top = road_top(c);
    let bottom = top + rows.len() as f32 * LANE_H;
    let y = |i: usize| top + i as f32 * LANE_H;
    // Outer bands, outermost parking, then the cycle lane or track next to
    // the lanes (a track behind a kerb strip), as the map draws them.
    for side in [Side::Left, Side::Right] {
        let p = if side == Side::Left {
            &c.parking_left
        } else {
            &c.parking_right
        };
        let (inner, dir) = if side == Side::Left {
            (top, -1.0)
        } else {
            (bottom, 1.0)
        };
        let mut edge = inner;
        let band = |window: &mut Window, a: f32, b: f32, colour: u32| {
            let (ya, yb) = (a.min(b), a.max(b));
            fill(
                window,
                o,
                &[V(x0, ya), V(x1, ya), V(x1, yb), V(x0, yb)],
                colour,
            );
            stroke(window, o, &[V(x0, b), V(x1, b)], 1.0, LANE_LINE);
        };
        if let Some(cs) = cycle_band(c, side) {
            if cs.kind == CycleKind::Track {
                band(window, edge, edge + dir * KERB_H, KERB_STRIP);
                edge += dir * KERB_H;
            }
            let far = edge + dir * CYCLE_H;
            let colour = if cs.advisory { ASPHALT } else { BIKE_TINT };
            band(window, edge, far, colour);
            let cy = (edge + far) / 2.0;
            // Pointing the way bikes ride: towards B with the node order.
            let (h, x) = match cs.dir {
                CycleDir::Backward => (V(-1.0, 0.0), x1 - 24.0),
                CycleDir::Forward | CycleDir::Both => (V(1.0, 0.0), x0 + 24.0),
            };
            bike_glyph_on(
                &mut WindowCanvas {
                    window,
                    o,
                    asphalt_alpha: 1.0,
                },
                V(x, cy),
                h,
                CYCLE_H * 0.8,
                ARROW,
            );
            if cs.dir != CycleDir::Both {
                lane_glyph(
                    window,
                    o,
                    V(x, cy).add(h.mul(10.0)),
                    h,
                    CYCLE_H,
                    &[Arrow::Through],
                );
            }
            edge = far;
        }
        if parking_band(p) {
            let far = edge + dir * park_h(p);
            paint_parking(p, (x0, x1), (edge.min(far), edge.max(far)), window, o);
        }
    }
    fill(
        window,
        o,
        &[V(x0, top), V(x1, top), V(x1, bottom), V(x0, bottom)],
        ASPHALT,
    );
    for (i, row) in rows.iter().enumerate() {
        if let Some(t) = c.group(row.group).and_then(|d| lane_tint(d, row.lane)) {
            fill(
                window,
                o,
                &[V(x0, y(i)), V(x1, y(i)), V(x1, y(i + 1)), V(x0, y(i + 1))],
                t,
            );
        }
    }
    for i in 1..rows.len() {
        let (a, b) = (rows[i - 1], rows[i]);
        // Lanes of the same kind are divided by a dashed line.
        if a.group == b.group {
            lane_divider(window, o, V(x0, y(i)), V(x1, y(i)));
        } else {
            // Between the directions (or beside a shared centre lane).
            for d in [-1.2, 1.2] {
                stroke(
                    window,
                    o,
                    &[V(x0, y(i) + d), V(x1, y(i) + d)],
                    1.2,
                    CENTRE_LINE,
                );
            }
        }
    }
    // Arrows near each direction's far end, pointing the way it drives.
    let len = 24.0;
    for (i, row) in rows.iter().enumerate() {
        let cy = y(i) + LANE_H / 2.0;
        let arrows = c
            .group(row.group)
            .and_then(|d| d.arrows.as_ref())
            .and_then(|a| a.get(row.lane));
        match row.group {
            Group::Forward | Group::Backward => {
                let Some(arrows) = arrows else { continue };
                // Rotated so the glyph's "up" is the driving direction.
                let (h, base) = if row.group == Group::Forward {
                    (V(1.0, 0.0), V(x1 - 16.0 - len, cy))
                } else {
                    (V(-1.0, 0.0), V(x0 + 16.0 + len, cy))
                };
                lane_glyph(window, o, base, h, len, arrows);
            }
            Group::BothWays => {
                // Both-ways turn lane: left arrows facing each way unless
                // `turn:lanes:both_ways` says otherwise.
                let arrows: &[Arrow] = arrows.map_or(&[Arrow::Left], Vec::as_slice);
                for (h, base) in [
                    (V(1.0, 0.0), V(width / 2.0 - 30.0, cy)),
                    (V(-1.0, 0.0), V(width / 2.0 + 30.0, cy)),
                ] {
                    lane_glyph(window, o, base, h, len, arrows);
                }
            }
        }
    }
    // Road edges.
    for yy in [top, bottom] {
        stroke(window, o, &[V(x0, yy), V(x1, yy)], 1.0, LANE_LINE);
    }
}

/// The road names meeting `node`, other than `way`, for "towards ...".
fn names_at(layer: &dyn EditableLayer, layer_id: LayerId, node: NodeId, way: WayId) -> String {
    let mut names: Vec<String> = Vec::new();
    for w in layer.ways_using_node(node) {
        if w == way {
            continue;
        }
        let Some(tags) = layer.feature_tags(&FeatureRef {
            layer_id,
            kind: FeatureKind::Way,
            id: w.get(),
        }) else {
            continue;
        };
        if !is_road(&tags) {
            continue;
        }
        let name = tags
            .get("name")
            .or_else(|| tags.get("ref"))
            .map_or_else(|| format!("w{}", w.get()), str::to_string);
        if !names.contains(&name) {
            names.push(name);
        }
    }
    if names.is_empty() {
        tr!("panel.lanes.way_end").to_string()
    } else {
        names.join(" / ")
    }
}

/// A side's parking bay or cycle lane chosen on the map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SideBand {
    Parking(Side),
    Cycle(Side),
}

/// What a lane-menu entry does: the edit, and the lane to keep chosen after
/// it (moving a lane changes its index).
#[derive(Clone)]
pub(crate) struct LaneMenuEdit {
    edit: LaneEdit,
    select_lane: Option<usize>,
}

/// An entry's label, whether it is the current value, and its index in
/// `MapViewer::lane_menu_edits`.
type LaneMenuEntry = (String, bool, usize);

/// The entries of the right-click menu for what was chosen on the map: a
/// lane, or a side's parking bay or cycle lane.
#[derive(Clone)]
pub(crate) enum LaneMenuPlan {
    Lane(LanePlan),
    Side(SidePlan),
}

impl LaneMenuPlan {
    /// The plan for a lane (tests).
    #[cfg(test)]
    pub(crate) fn lane(self) -> LanePlan {
        match self {
            LaneMenuPlan::Lane(plan) => plan,
            LaneMenuPlan::Side(_) => panic!("the menu is for a parking bay or cycle lane"),
        }
    }

    /// The plan for a parking bay or cycle lane (tests).
    #[cfg(test)]
    pub(crate) fn side(self) -> SidePlan {
        match self {
            LaneMenuPlan::Side(plan) => plan,
            LaneMenuPlan::Lane(_) => panic!("the menu is for a lane"),
        }
    }

    /// Add the entries to `menu`.
    pub(crate) fn add_to(
        &self,
        menu: gpui_component::menu::PopupMenu,
        window: &mut Window,
        cx: &mut Context<gpui_component::menu::PopupMenu>,
    ) -> gpui_component::menu::PopupMenu {
        match self {
            LaneMenuPlan::Lane(plan) => plan.add_to(menu, window, cx),
            LaneMenuPlan::Side(plan) => plan.add_to(menu, window, cx),
        }
    }
}

/// The entries of the right-click menu for a parking bay or cycle lane: a
/// submenu per setting, then removing it.
#[derive(Clone)]
pub(crate) struct SidePlan {
    sections: Vec<(String, Vec<LaneMenuEntry>)>,
    /// The label and edit of the entry that removes the bay or lane.
    remove: Option<(String, usize)>,
}

impl SidePlan {
    fn add_to(
        &self,
        mut menu: gpui_component::menu::PopupMenu,
        window: &mut Window,
        cx: &mut Context<gpui_component::menu::PopupMenu>,
    ) -> gpui_component::menu::PopupMenu {
        use crate::RunLaneMenuItem;
        for (title, entries) in &self.sections {
            let entries = entries.clone();
            menu = menu.submenu(title.clone(), window, cx, move |mut m, _, _| {
                for (label, checked, index) in &entries {
                    m = m.menu_with_check(
                        label.clone(),
                        *checked,
                        Box::new(RunLaneMenuItem { index: *index }),
                    );
                }
                m
            });
        }
        if let Some((label, index)) = &self.remove {
            menu = menu
                .separator()
                .menu(label.clone(), Box::new(RunLaneMenuItem { index: *index }));
        }
        menu
    }
}

/// The entries of the right-click menu for one lane.
#[derive(Clone)]
pub(crate) struct LanePlan {
    arrows: Vec<LaneMenuEntry>,
    cats: Vec<(String, Vec<LaneMenuEntry>)>,
    move_left: Option<usize>,
    move_right: Option<usize>,
    add_left: usize,
    add_right: usize,
    /// `None` when it is the direction's last lane.
    remove: Option<usize>,
}

impl LanePlan {
    /// Add the lane entries to `menu`: a submenu for the turn arrows and one
    /// per access category, then the move entries.
    fn add_to(
        &self,
        menu: gpui_component::menu::PopupMenu,
        window: &mut Window,
        cx: &mut Context<gpui_component::menu::PopupMenu>,
    ) -> gpui_component::menu::PopupMenu {
        use crate::RunLaneMenuItem;
        let run = |index: usize| Box::new(RunLaneMenuItem { index }) as Box<dyn gpui::Action>;
        let submenu = |menu: gpui_component::menu::PopupMenu,
                       title: String,
                       entries: Vec<LaneMenuEntry>,
                       window: &mut Window,
                       cx: &mut Context<gpui_component::menu::PopupMenu>| {
            menu.submenu(title, window, cx, move |mut m, _, _| {
                for (label, checked, index) in &entries {
                    m = m.menu_with_check(label.clone(), *checked, run(*index));
                }
                m
            })
        };
        let mut menu = submenu(
            menu,
            tr!("panel.lanes.menu_arrows").to_string(),
            self.arrows.clone(),
            window,
            cx,
        );
        for (title, entries) in &self.cats {
            menu = submenu(menu, title.clone(), entries.clone(), window, cx);
        }
        if let Some(i) = self.move_left {
            menu = menu.menu(tr!("panel.lanes.menu_move_left").to_string(), run(i));
        }
        if let Some(i) = self.move_right {
            menu = menu.menu(tr!("panel.lanes.menu_move_right").to_string(), run(i));
        }
        menu = menu
            .separator()
            .menu(
                tr!("panel.lanes.menu_add_left").to_string(),
                run(self.add_left),
            )
            .menu(
                tr!("panel.lanes.menu_add_right").to_string(),
                run(self.add_right),
            );
        if let Some(i) = self.remove {
            menu = menu.menu(tr!("panel.lanes.menu_remove").to_string(), run(i));
        }
        menu
    }
}

/// The glyph a toggle button shows for an arrow, with the driving direction
/// up.
fn arrow_symbol(a: Arrow) -> &'static str {
    match a {
        Arrow::Reverse => "↶",
        Arrow::SharpLeft => "↙",
        Arrow::Left => "←",
        Arrow::SlightLeft => "↖",
        Arrow::Through => "↑",
        Arrow::SlightRight => "↗",
        Arrow::Right => "→",
        Arrow::SharpRight => "↘",
        Arrow::MergeToLeft => "⇖",
        Arrow::MergeToRight => "⇗",
    }
}

impl MapViewer {
    /// The single selected way, if it is a road: its layer, id and tags.
    fn selected_road(&self) -> Option<(LayerId, WayId, Tags)> {
        let [feature] = self.selected.as_slice() else {
            return None;
        };
        if feature.kind != FeatureKind::Way {
            return None;
        }
        let layer = self
            .layer_manager
            .find_layer(feature.layer_id)?
            .as_editable()?;
        let tags = layer.feature_tags(feature)?;
        is_road(&tags).then_some((feature.layer_id, WayId(feature.id), tags))
    }

    /// The selected road's way id, tags and centre line in map-local screen
    /// pixels, when its lanes are drawn: the lanes-on-map setting is on, no
    /// overlay covers the map, and the zoom shows lanes. Also the scale.
    fn drawn_selected_road(&self) -> Option<(WayId, Tags, Vec<V>, f32)> {
        if !crate::settings_store::snapshot().show_lanes_on_map
            || osm_gpui::map_overlay::active().is_some()
        {
            return None;
        }
        let px_per_m = osm_gpui::map_lanes::px_per_ground_metre(&self.viewport);
        if !osm_gpui::map_paths::visible(px_per_m) {
            return None;
        }
        let (layer_id, way, tags) = self.selected_road()?;
        let layer = self.layer_manager.find_layer(layer_id)?.as_editable()?;
        let nodes = layer.way_node_ids(way).filter(|n| n.len() >= 2)?;
        // On the flat map, as the lanes are drawn (see `paint_map_lanes`):
        // tilted, `flat_to_screen` lays it on the ground.
        let proj = self.viewport.projector();
        let centre: Vec<V> = nodes
            .iter()
            .filter_map(|n| layer.node_lat_lon(*n))
            .map(|at| {
                let m = osm_gpui::coordinates::lat_lon_to_mercator(at);
                let (x, y) = proj.to_flat(m.x, m.y);
                V(x as f32, y as f32)
            })
            .collect();
        Some((way, tags, centre, px_per_m))
    }

    /// Screen point `p` as a point on the flat map (where the ground under
    /// it would be drawn with no tilt).
    fn screen_to_flat(&self, p: gpui::Point<gpui::Pixels>) -> V {
        let m = self.viewport.transform.screen_to_mercator(p);
        let (x, y) = self.viewport.projector().to_flat(m.x, m.y);
        V(x as f32, y as f32)
    }

    /// After a click on the map at `screen_pt`: if one road is selected and
    /// its lanes are drawn there, pick what is under the point (a traffic
    /// lane, a parking bay or a cycle lane or track) and open the Lanes
    /// section to show it. A click on the road but on none of those (the
    /// kerb beside a cycle track, say) keeps whatever was chosen.
    pub(crate) fn select_lane_at(&mut self, screen_pt: gpui::Point<gpui::Pixels>) -> bool {
        use osm_gpui::map_lanes::Pick;
        let Some((way, tags, centre, px_per_m)) = self.drawn_selected_road() else {
            return false;
        };
        let at = self.screen_to_flat(screen_pt);
        let left_hand = osm_gpui::settings_store::snapshot().left_hand_traffic;
        let cfg = LaneConfig::read_hand(&tags, left_hand);
        let Some(pick) = osm_gpui::map_lanes::pick_at(&centre, &cfg, left_hand, px_per_m, at)
        else {
            return false;
        };
        match pick {
            Pick::Lane(group, lane) => {
                self.lane_selected = Some((way, group, lane));
                self.side_selected = None;
            }
            Pick::Parking(side) => {
                self.side_selected = Some((way, SideBand::Parking(side)));
                self.lane_selected = None;
            }
            Pick::Cycle(side) => {
                self.side_selected = Some((way, SideBand::Cycle(side)));
                self.lane_selected = None;
            }
        }
        self.side_panel_open.set(SidePanelSection::Lanes, true);
        true
    }

    /// The road under a click on a drawn lane that the ordinary hit test (which
    /// measures to the centre line) misses, from any visible OSM layer.
    pub(crate) fn lane_body_hit(&self, pt: Point<Pixels>) -> Option<FeatureRef> {
        self.layer_manager
            .layers()
            .iter()
            .filter(|l| l.is_visible())
            .filter_map(|l| l.as_osm())
            .rev()
            .find_map(|o| o.road_body_at(&self.viewport, pt))
    }

    /// The right-click menu entries for the chosen lane of the selected
    /// road: turn arrows, each access category's values, and moving the lane
    /// sideways. Remembers what each entry does for `run_lane_menu_item`.
    pub(crate) fn lane_menu_plan(&mut self) -> Option<LaneMenuPlan> {
        if let Some((way, band)) = self.side_selected {
            return self.side_menu_plan(way, band).map(LaneMenuPlan::Side);
        }
        let (way, group, lane) = self.lane_selected?;
        let (_, sel_way, tags) = self.selected_road()?;
        if sel_way != way {
            return None;
        }
        let config = LaneConfig::read_hand(
            &tags,
            osm_gpui::settings_store::snapshot().left_hand_traffic,
        );
        let d = config.group(group)?;
        if lane >= d.count as usize {
            return None;
        }
        let mut edits: Vec<LaneMenuEdit> = Vec::new();
        let mut push = |edit: LaneEdit, select_lane: Option<usize>| {
            edits.push(LaneMenuEdit { edit, select_lane });
            edits.len() - 1
        };
        let current: Vec<Arrow> = d
            .arrows
            .as_ref()
            .and_then(|a| a.get(lane))
            .cloned()
            .unwrap_or_default();
        let arrows = Arrow::EDITABLE
            .iter()
            .map(|&arrow| {
                let i = push(LaneEdit::Arrow { group, lane, arrow }, None);
                (
                    format!("{} {}", arrow_symbol(arrow), arrow.as_str()),
                    current.contains(&arrow),
                    i,
                )
            })
            .collect();
        let cats = Category::EDITABLE
            .into_iter()
            .map(|cat| {
                let now = d.attr(cat, lane).to_string();
                let title = match cat {
                    Category::Bicycle => tr!("panel.lanes.cat_bicycle"),
                    Category::Vehicle => tr!("panel.lanes.cat_vehicle"),
                    Category::Cycleway => tr!("panel.lanes.cat_cycleway"),
                    Category::Bus => tr!("panel.lanes.cat_bus"),
                    Category::BusOnly | Category::Hov => cat.key().into(),
                };
                let values = cat
                    .values()
                    .iter()
                    .map(|&value| {
                        let i = push(
                            LaneEdit::Attr {
                                group,
                                lane,
                                cat,
                                value: value.to_string(),
                            },
                            None,
                        );
                        (value.to_string(), now == value, i)
                    })
                    .collect();
                (title.to_string(), values)
            })
            .collect();
        let count = d.count as usize;
        let move_left = (lane > 0).then(|| {
            push(
                LaneEdit::Move {
                    group,
                    lane,
                    left: true,
                },
                Some(lane - 1),
            )
        });
        let move_right = (lane + 1 < count).then(|| {
            push(
                LaneEdit::Move {
                    group,
                    lane,
                    left: false,
                },
                Some(lane + 1),
            )
        });
        // New lanes start with the access values the panel's "+" gives, and
        // the new lane is the one chosen afterwards.
        let defaults: Vec<(Category, String)> = Category::EDITABLE
            .into_iter()
            .zip(self.lane_defaults.iter().cloned())
            .collect();
        let add_left = push(
            LaneEdit::Insert {
                group,
                at: lane,
                defaults: defaults.clone(),
            },
            Some(lane),
        );
        let add_right = push(
            LaneEdit::Insert {
                group,
                at: lane + 1,
                defaults,
            },
            Some(lane + 1),
        );
        let min = if group == Group::BothWays { 0 } else { 1 };
        let remove = (count > min).then(|| {
            push(
                LaneEdit::Remove { group, lane },
                Some(lane.min(count.saturating_sub(2))),
            )
        });
        self.lane_menu_edits = edits;
        Some(LaneMenuPlan::Lane(LanePlan {
            add_left,
            add_right,
            remove,
            arrows,
            cats,
            move_left,
            move_right,
        }))
    }

    /// The right-click menu entries for the chosen parking bay or cycle lane
    /// of the selected road: its type, a parking bay's orientation, and
    /// removing it. Remembers what each entry does for `run_lane_menu_item`.
    fn side_menu_plan(&mut self, way: WayId, band: SideBand) -> Option<SidePlan> {
        let (_, sel_way, tags) = self.selected_road()?;
        if sel_way != way {
            return None;
        }
        let config = LaneConfig::read_hand(
            &tags,
            osm_gpui::settings_store::snapshot().left_hand_traffic,
        );
        let mut edits: Vec<LaneMenuEdit> = Vec::new();
        let mut push = |edit: LaneEdit| {
            edits.push(LaneMenuEdit {
                edit,
                select_lane: None,
            });
            edits.len() - 1
        };
        let mut sections = Vec::new();
        let mut remove = None;
        match band {
            SideBand::Parking(side) => {
                let now = match side {
                    Side::Left => &config.parking_left,
                    Side::Right => &config.parking_right,
                };
                let kinds = PARKING_KINDS
                    .iter()
                    .map(|&kind| {
                        // Choosing the current type clears the parking.
                        let i = push(LaneEdit::Parking {
                            side,
                            kind: kind.to_string(),
                            orientation: String::new(),
                        });
                        (kind.to_string(), now.kind == kind, i)
                    })
                    .collect();
                sections.push((tr!("panel.lanes.menu_parking_type").to_string(), kinds));
                if parking_is_physical(&now.kind) {
                    let orientations = PARKING_ORIENTATIONS
                        .iter()
                        .map(|&o| {
                            let i = push(LaneEdit::Parking {
                                side,
                                kind: String::new(),
                                orientation: o.to_string(),
                            });
                            (o.to_string(), now.orientation == o, i)
                        })
                        .collect();
                    sections.push((
                        tr!("panel.lanes.menu_parking_orientation").to_string(),
                        orientations,
                    ));
                }
                if !now.kind.is_empty() {
                    let i = push(LaneEdit::Parking {
                        side,
                        kind: now.kind.clone(),
                        orientation: String::new(),
                    });
                    remove = Some((tr!("panel.lanes.menu_parking_remove").to_string(), i));
                }
            }
            SideBand::Cycle(side) => {
                let now = config.cycle(side).map(|c| c.kind);
                let kinds = [
                    CycleKind::Lane,
                    CycleKind::Track,
                    CycleKind::SharedLane,
                    CycleKind::ShareBusway,
                ]
                .into_iter()
                .map(|kind| {
                    let i = push(LaneEdit::Cycleway {
                        side,
                        kind: Some(kind),
                    });
                    (kind.tag().to_string(), now == Some(kind), i)
                })
                .collect();
                sections.push((tr!("panel.lanes.menu_cycle_type").to_string(), kinds));
                if now.is_some() {
                    let i = push(LaneEdit::Cycleway { side, kind: None });
                    remove = Some((tr!("panel.lanes.menu_cycle_remove").to_string(), i));
                }
            }
        }
        self.lane_menu_edits = edits;
        Some(SidePlan { sections, remove })
    }

    /// Carry out entry `index` of the lane menu last opened.
    pub(crate) fn run_lane_menu_item(&mut self, index: usize) {
        let Some(item) = self.lane_menu_edits.get(index).cloned() else {
            return;
        };
        if let Some((way, group, _)) = self.lane_selected {
            self.apply_lane_edit(item.edit);
            if let Some(lane) = item.select_lane {
                self.lane_selected = Some((way, group, lane));
            }
        } else if self.side_selected.is_some() {
            self.apply_lane_edit(item.edit);
        }
    }

    /// Tint the chosen lane of the selected road on the map.
    pub(crate) fn paint_selected_lane(&self, o: Point<Pixels>, window: &mut Window) {
        use osm_gpui::map_lanes as lanes;
        let (way, chosen) = match (self.lane_selected, self.side_selected) {
            (Some((way, group, lane)), _) => (way, lanes::Pick::Lane(group, lane)),
            (None, Some((way, SideBand::Parking(side)))) => (way, lanes::Pick::Parking(side)),
            (None, Some((way, SideBand::Cycle(side)))) => (way, lanes::Pick::Cycle(side)),
            (None, None) => return,
        };
        let Some((sel_way, tags, centre, px_per_m)) = self.drawn_selected_road() else {
            return;
        };
        if sel_way != way {
            return;
        }
        let left_hand = osm_gpui::settings_store::snapshot().left_hand_traffic;
        let cfg = LaneConfig::read_hand(&tags, left_hand);
        let Some(band) = lanes::bands(&cfg, left_hand)
            .into_iter()
            .find(|b| b.pick() == Some(chosen))
        else {
            return;
        };
        let mut poly = lanes::offset_polyline(&centre, band.from * px_per_m);
        let mut back = lanes::offset_polyline(&centre, band.to * px_per_m);
        back.reverse();
        poly.extend(back);
        // Flat-map outline onto the (possibly tilted) ground.
        let proj = self.viewport.projector();
        let flat: Vec<[f64; 2]> = poly
            .iter()
            .map(|p| [f64::from(p.0), f64::from(p.1)])
            .collect();
        let poly: Vec<V> = osm_gpui::map3d::ground::clip_polygon(&proj, &flat)
            .into_iter()
            .map(|p| osm_gpui::map3d::ground::to_screen(&proj, p))
            .collect();
        if poly.len() < 3 {
            return;
        }
        let mut b = gpui::PathBuilder::fill();
        for (i, p) in poly.iter().enumerate() {
            let pt = point(o.x + px(p.0), o.y + px(p.1));
            if i == 0 {
                b.move_to(pt);
            } else {
                b.line_to(pt);
            }
        }
        b.close();
        if let Ok(path) = b.build() {
            window.paint_path(path, gpui::rgba(0x3B82F68C));
        }
    }

    /// The A and B badges on the map at the selected road's first and last
    /// nodes, matching the Lanes strip's ends, while that section is open.
    /// Each sits just beyond its end of the way, so it doesn't hide the node.
    pub(crate) fn render_lane_end_markers(&self) -> Vec<gpui::AnyElement> {
        let mut out = Vec::new();
        if !self.side_panel_open.is_open(SidePanelSection::Lanes) {
            return out;
        }
        let Some((layer_id, way, _)) = self.selected_road() else {
            return out;
        };
        let Some(layer) = self
            .layer_manager
            .find_layer(layer_id)
            .and_then(|l| l.as_editable())
        else {
            return out;
        };
        let Some(nodes) = layer.way_node_ids(way).filter(|n| n.len() >= 2) else {
            return out;
        };
        let screen = |n: NodeId| {
            layer.node_lat_lon(n).map(|at| {
                let p = self.viewport.geo_to_screen(at);
                V(p.x.as_f32(), p.y.as_f32())
            })
        };
        let n = nodes.len();
        for (end, inner, letter, colour) in [
            (nodes[0], nodes[1], "A", END_A),
            (nodes[n - 1], nodes[n - 2], "B", END_B),
        ] {
            let (Some(p), Some(q)) = (screen(end), screen(inner)) else {
                continue;
            };
            let d = p.sub(q);
            let len = d.0.hypot(d.1);
            let out_dir = if len > 0.0 {
                d.mul(1.0 / len)
            } else {
                V(0.0, -1.0)
            };
            let c = p.add(out_dir.mul(BADGE * 0.9));
            out.push(
                end_badge(letter, colour)
                    .absolute()
                    .left(px(c.0 - BADGE / 2.0))
                    .top(px(c.1 - BADGE / 2.0))
                    .into_any_element(),
            );
        }
        out
    }

    /// Apply a lane edit to the selected road as one undo step.
    pub(crate) fn apply_lane_edit(&mut self, edit: LaneEdit) {
        if self.refuse_edit_during_upload() {
            return;
        }
        let Some((layer_id, way, tags)) = self.selected_road() else {
            return;
        };
        let mut config = LaneConfig::read_hand(
            &tags,
            osm_gpui::settings_store::snapshot().left_hand_traffic,
        );
        if !config.apply(edit) {
            return;
        }
        let changes = config.tag_changes(&tags);
        self.commit_lane_changes(layer_id, way, changes);
    }

    /// Paste lane tags from the clipboard (`key=value` per line) onto the
    /// selected road: its lane tags become exactly the pasted ones.
    pub(crate) fn paste_lane_tags(&mut self, cx: &mut Context<Self>) {
        if self.refuse_edit_during_upload() {
            return;
        }
        let Some((layer_id, way, tags)) = self.selected_road() else {
            return;
        };
        let text = cx
            .read_from_clipboard()
            .and_then(|c| c.text())
            .unwrap_or_default();
        let pasted = parse_lane_tags(&text);
        if pasted.is_empty() {
            self.set_status(tr!("panel.lanes.paste_none").to_string());
            return;
        }
        self.commit_lane_changes(layer_id, way, paste_changes(&tags, &pasted));
    }

    /// Copy the selected road's lane tags to the clipboard.
    pub(crate) fn copy_lane_tags(&mut self, cx: &mut Context<Self>) {
        let Some((_, _, tags)) = self.selected_road() else {
            return;
        };
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(lane_tags_text(&tags)));
        self.set_status(tr!("panel.lanes.copied").to_string());
    }

    /// Set and remove tags on a way as one undo step.
    fn commit_lane_changes(
        &mut self,
        layer_id: LayerId,
        way: WayId,
        changes: Vec<(String, Option<String>)>,
    ) {
        if changes.is_empty() {
            return;
        }
        let Some(editable) = self
            .layer_manager
            .find_layer_mut(layer_id)
            .and_then(|layer| layer.as_editable_mut())
        else {
            return;
        };
        let result = record_edit(layer_id, editable, |rec| {
            for (key, value) in &changes {
                match value {
                    Some(v) => rec.set_tag(FeatureKind::Way, way.get(), key, v),
                    None => rec.remove_tag(FeatureKind::Way, way.get(), key),
                }
                .map_err(refused)?;
            }
            Ok(())
        });
        match result {
            Ok(((), ops)) => {
                // The Fields inputs (Lanes among them) hold their text until
                // rebuilt; drop them so they show the new tags.
                self.fields_panel.fields_text_inputs.clear();
                self.fields_panel.fields_text_subscribed.clear();
                let label = tr!("action.lanes.changed").to_string();
                self.undo_stack.push(UndoableAction::edit(
                    layer_id,
                    EditLabel::Text(label.clone()),
                    ops,
                ));
                self.set_status(label);
            }
            Err(message) => self.set_status(message),
        }
    }

    /// The Lanes section's content, or `None` unless one road is selected.
    pub(crate) fn render_lanes_section(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let (layer_id, way, tags) = self.selected_road()?;
        let layer = self.layer_manager.find_layer(layer_id)?.as_editable()?;
        let left_hand = osm_gpui::settings_store::snapshot().left_hand_traffic;
        let config = LaneConfig::read_hand(&tags, left_hand);
        let rows = rows(&config, left_hand);
        let nodes = layer.way_node_ids(way)?;
        let (first, last) = (*nodes.first()?, *nodes.last()?);

        let theme = cx.theme();
        let (muted, ground, border, primary, primary_fg, fg) = (
            theme.muted_foreground,
            theme.muted,
            theme.border,
            theme.primary,
            theme.primary_foreground,
            theme.foreground,
        );

        // The chosen lane, if it still exists.
        let chosen = self
            .lane_selected
            .filter(|(w, _, _)| *w == way)
            .map(|(_, group, lane)| Row { group, lane })
            .filter(|r| rows.contains(r));

        let width = (self.side_panel_width - 1.0).max(200.0);
        let height = strip_height(&config);
        let top = road_top(&config);
        let lane_rows = rows.iter().enumerate().map(|(i, row)| {
            let selected = chosen == Some(*row);
            let (group, lane) = (row.group, row.lane);
            let label = config
                .group(group)
                .map(|d| lane_label(d, lane))
                .unwrap_or_default();
            div()
                .id(("lane-row", i))
                .absolute()
                .left(px(INSET))
                .w(px(width - 2.0 * INSET))
                .top(px(top + i as f32 * LANE_H))
                .h(px(LANE_H))
                .cursor_pointer()
                .when(selected, |d| {
                    d.border_2().border_color(primary).bg(primary.opacity(0.25))
                })
                .hover(|d| d.bg(gpui::white().opacity(0.08)))
                .child(
                    div()
                        .px_1()
                        .text_size(px(10.))
                        .text_color(gpui::white())
                        .truncate()
                        .child(label),
                )
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                        this.lane_selected = Some((way, group, lane));
                        this.side_selected = None;
                        cx.notify();
                    }),
                )
        });
        let strip = div()
            .relative()
            .w(px(width))
            .h(px(height))
            .bg(ground)
            .child({
                let config = config.clone();
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        let o = point(bounds.origin.x, bounds.origin.y);
                        paint_strip(&config, left_hand, width, o, window);
                    },
                )
                .absolute()
                .inset_0()
                .size_full()
            })
            .children(lane_rows)
            // A at the left (the way's start), B at the right (its end).
            .child(
                end_badge("A", END_A)
                    .absolute()
                    .left(px((INSET - BADGE) / 2.0))
                    .top(px((height - BADGE) / 2.0)),
            )
            .child(
                end_badge("B", END_B)
                    .absolute()
                    .right(px((INSET - BADGE) / 2.0))
                    .top(px((height - BADGE) / 2.0)),
            );

        let small_button = |id: (&'static str, usize), label: &'static str, on: bool| {
            div()
                .id(id)
                .min_w(px(26.))
                .h(px(24.))
                .px_1()
                .flex()
                .items_center()
                .justify_center()
                .rounded_sm()
                .border_1()
                .border_color(border)
                .cursor_pointer()
                .when(on, |d| d.bg(primary).text_color(primary_fg))
                .when(!on, |d| d.text_color(fg).hover(|d| d.bg(ground)))
                .child(label)
        };
        let caption = |text: gpui::SharedString| {
            div()
                .text_size(muted_text_size())
                .text_color(muted)
                .child(text)
        };

        // One row per direction: where it drives, its count and +/-.
        let direction_row = |group: Group, cx: &mut Context<Self>| {
            let forward = group == Group::Forward;
            let d = config.group(group)?;
            let towards = names_at(layer, layer_id, if forward { last } else { first }, way);
            let title = tr!("panel.lanes.towards", place = towards);
            // A → B for forward traffic, B → A for backward.
            let (from_badge, to_badge) = if forward {
                (end_badge("A", END_A), end_badge("B", END_B))
            } else {
                (end_badge("B", END_B), end_badge("A", END_A))
            };
            let k = if forward { 0 } else { 1 };
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(from_badge)
                    .child("→")
                    .child(to_badge)
                    .child(div().flex_1().min_w(px(0.)).truncate().child(title))
                    .child(hint(tr_count!("panel.lanes.count", d.count), cx))
                    .child(small_button(("lanes-remove", k), "−", false).on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                            this.apply_lane_edit(LaneEdit::Count { group, add: false });
                            cx.notify();
                        }),
                    ))
                    .child(small_button(("lanes-add", k), "+", false).on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                            let defaults = Category::EDITABLE
                                .into_iter()
                                .zip(this.lane_defaults.iter().cloned())
                                .collect::<Vec<_>>();
                            this.apply_lane_edit(LaneEdit::AddLane { group, defaults });
                            cx.notify();
                        }),
                    )),
            )
        };
        let forward_row = direction_row(Group::Forward, cx);
        let backward_row = direction_row(Group::Backward, cx);

        // Shared centre turn lanes, on a road that goes both ways.
        let both_ways_row = (config.forward.is_some() && config.backward.is_some()).then(|| {
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .child(tr!("panel.lanes.both_ways", count = config.both_ways.count)),
                )
                .child(small_button(("lanes-remove", 2), "−", false).on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, _, cx| {
                        this.apply_lane_edit(LaneEdit::Count {
                            group: Group::BothWays,
                            add: false,
                        });
                        cx.notify();
                    }),
                ))
                .child(small_button(("lanes-add", 2), "+", false).on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, _, cx| {
                        let defaults = Category::EDITABLE
                            .into_iter()
                            .zip(this.lane_defaults.iter().cloned())
                            .collect::<Vec<_>>();
                        this.apply_lane_edit(LaneEdit::AddLane {
                            group: Group::BothWays,
                            defaults,
                        });
                        cx.notify();
                    }),
                ))
        });

        // Arrow and access toggles for the chosen lane.
        let lane_editor = match chosen {
            Some(Row { group, lane }) => {
                let d = config.group(group);
                let current: Vec<Arrow> = d
                    .and_then(|d| d.arrows.as_ref())
                    .and_then(|a| a.get(lane))
                    .cloned()
                    .unwrap_or_default();
                let buttons = Arrow::EDITABLE.iter().enumerate().map(|(i, &arrow)| {
                    small_button(
                        ("lane-arrow", i),
                        arrow_symbol(arrow),
                        current.contains(&arrow),
                    )
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                            this.apply_lane_edit(LaneEdit::Arrow { group, lane, arrow });
                            cx.notify();
                        }),
                    )
                });
                let title = match group {
                    Group::Forward => tr!("panel.lanes.arrows_forward", lane = lane + 1),
                    Group::Backward => tr!("panel.lanes.arrows_backward", lane = lane + 1),
                    Group::BothWays => tr!("panel.lanes.arrows_both_ways", lane = lane + 1),
                };
                let count = d.map_or(0, |d| d.count as usize);
                let move_button = |id: usize, label: &'static str, left: bool, ok: bool| {
                    small_button(("lane-move", id), label, false)
                        .when(!ok, |b| b.opacity(0.4))
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                                if ok {
                                    let to = if left { lane - 1 } else { lane + 1 };
                                    this.apply_lane_edit(LaneEdit::Move { group, lane, left });
                                    this.lane_selected = Some((way, group, to));
                                    cx.notify();
                                }
                            }),
                        )
                };
                let mut col = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(div().flex_1().child(caption(title)))
                            .child(move_button(0, "◀", true, lane > 0))
                            .child(move_button(1, "▶", false, lane + 1 < count)),
                    )
                    .child(div().flex().flex_wrap().gap_1().children(buttons));
                for (ci, cat) in Category::EDITABLE.into_iter().enumerate() {
                    let now = d.map_or("", |d| d.attr(cat, lane)).to_string();
                    let name = match cat {
                        Category::Bicycle => tr!("panel.lanes.cat_bicycle"),
                        Category::Vehicle => tr!("panel.lanes.cat_vehicle"),
                        Category::Cycleway => tr!("panel.lanes.cat_cycleway"),
                        Category::Bus => tr!("panel.lanes.cat_bus"),
                        // Not in `EDITABLE`.
                        Category::BusOnly | Category::Hov => cat.key().into(),
                    };
                    let buttons = cat.values().iter().enumerate().map(|(vi, &value)| {
                        small_button(("lane-attr", ci * 10 + vi), value, now == value)
                            .on_mouse_down(
                                gpui::MouseButton::Left,
                                cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                                    this.apply_lane_edit(LaneEdit::Attr {
                                        group,
                                        lane,
                                        cat,
                                        value: value.to_string(),
                                    });
                                    cx.notify();
                                }),
                            )
                    });
                    col = col
                        .child(caption(name))
                        .child(div().flex().flex_wrap().gap_1().children(buttons));
                }
                col.into_any_element()
            }
            None => caption(tr!("panel.lanes.hint")).into_any_element(),
        };

        // Contraflow cycling on a oneway.
        let contraflow = (config.forward.is_some() != config.backward.is_some()).then(|| {
            let now = config.contraflow;
            let side = now.map_or(Side::Left, |c| c.side);
            let kinds = [
                (None, "–"),
                (Some(ContraflowKind::Lane), "lane"),
                (Some(ContraflowKind::Track), "track"),
                (Some(ContraflowKind::Shared), "shared"),
            ];
            let kind_buttons = kinds.into_iter().enumerate().map(|(i, (kind, label))| {
                small_button(("contraflow-kind", i), label, now.map(|c| c.kind) == kind)
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                            this.apply_lane_edit(LaneEdit::Contraflow(
                                kind.map(|kind| Contraflow { side, kind }),
                            ));
                            cx.notify();
                        }),
                    )
            });
            let side_buttons = [(Side::Left, "left"), (Side::Right, "right")]
                .into_iter()
                .enumerate()
                .map(|(i, (s, label))| {
                    small_button(("contraflow-side", i), label, now.is_some() && side == s)
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                                if let Some(c) = now {
                                    this.apply_lane_edit(LaneEdit::Contraflow(Some(Contraflow {
                                        side: s,
                                        ..c
                                    })));
                                    cx.notify();
                                }
                            }),
                        )
                });
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(caption(tr!("panel.lanes.contraflow")))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_1()
                        .children(kind_buttons)
                        .children(side_buttons),
                )
        });

        // On-street parking, per side of the way.
        let mut parking = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(caption(tr!("panel.lanes.parking")));
        for (si, (side, now)) in [
            (Side::Left, &config.parking_left),
            (Side::Right, &config.parking_right),
        ]
        .into_iter()
        .enumerate()
        {
            let name = match side {
                Side::Left => tr!("panel.lanes.parking_left"),
                Side::Right => tr!("panel.lanes.parking_right"),
            };
            let kinds = PARKING_KINDS.iter().enumerate().map(|(i, &kind)| {
                small_button(("parking-kind", si * 20 + i), kind, now.kind == kind).on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                        this.apply_lane_edit(LaneEdit::Parking {
                            side,
                            kind: kind.to_string(),
                            orientation: String::new(),
                        });
                        cx.notify();
                    }),
                )
            });
            let physical = parking_is_physical(&now.kind);
            let orientations = PARKING_ORIENTATIONS
                .iter()
                .enumerate()
                .filter(|_| physical)
                .map(|(i, &o)| {
                    small_button(("parking-orient", si * 20 + i), o, now.orientation == o)
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                                this.apply_lane_edit(LaneEdit::Parking {
                                    side,
                                    kind: String::new(),
                                    orientation: o.to_string(),
                                });
                                cx.notify();
                            }),
                        )
                });
            parking = parking
                .child(caption(name))
                .child(div().flex().flex_wrap().gap_1().children(kinds))
                .child(div().flex().flex_wrap().gap_1().children(orientations));
        }

        // Display and clipboard tools.
        let tool = |id: usize, label: gpui::SharedString, on: bool| {
            div()
                .id(("lane-tool", id))
                .h(px(24.))
                .px_2()
                .flex()
                .items_center()
                .rounded_sm()
                .border_1()
                .border_color(border)
                .cursor_pointer()
                .when(on, |d| d.bg(primary).text_color(primary_fg))
                .when(!on, |d| d.text_color(fg).hover(|d| d.bg(ground)))
                .child(label)
        };
        let toolbar = div()
            .flex()
            .flex_wrap()
            .gap_1()
            .child(tool(1, tr!("panel.lanes.copy"), false).on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, _, cx| {
                    this.copy_lane_tags(cx);
                    cx.notify();
                }),
            ))
            .child(tool(2, tr!("panel.lanes.paste"), false).on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, _, cx| {
                    this.paste_lane_tags(cx);
                    cx.notify();
                }),
            ));

        // Values new lanes start with, and a button to give them to all lanes.
        let mut defaults = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(caption(tr!("panel.lanes.defaults")));
        for (ci, cat) in Category::EDITABLE.into_iter().enumerate() {
            let now = self.lane_defaults[ci].clone();
            let buttons = cat.values().iter().enumerate().map(|(vi, &value)| {
                small_button(("lane-default", ci * 10 + vi), value, now == value).on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                        let d = &mut this.lane_defaults[ci];
                        *d = if d == value {
                            String::new()
                        } else {
                            value.to_string()
                        };
                        cx.notify();
                    }),
                )
            });
            defaults = defaults.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .child(div().w(px(70.)).child(caption(match cat {
                        Category::Bicycle => "bicycle".into(),
                        Category::Vehicle => "vehicle".into(),
                        Category::Cycleway => "cycleway".into(),
                        Category::Bus => "psv".into(),
                        Category::BusOnly => "bus".into(),
                        Category::Hov => "hov".into(),
                    })))
                    .children(buttons),
            );
        }
        defaults = defaults.child(div().flex().child(
            tool(3, tr!("panel.lanes.apply_all"), false).on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, _, cx| {
                    let values = Category::EDITABLE
                        .into_iter()
                        .zip(this.lane_defaults.iter().cloned())
                        .collect();
                    this.apply_lane_edit(LaneEdit::SetAll(values));
                    cx.notify();
                }),
            ),
        ));

        Some(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(strip)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .px_3()
                        .child(toolbar)
                        .children(forward_row)
                        .children(backward_row)
                        .children(both_ways_row)
                        .child(div().pt_1().child(lane_editor))
                        .child(defaults)
                        .children(contraflow)
                        .child(parking),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Held by the tests that turn `show_lanes_on_map` on: the settings store
    /// is shared by the whole test process, so they must not overlap.
    static LANES_ON_MAP: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn lanes_on_map() -> std::sync::MutexGuard<'static, ()> {
        LANES_ON_MAP.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn r(group: Group, lane: usize) -> Row {
        Row { group, lane }
    }

    #[test]
    fn rows_put_each_directions_leftmost_lane_by_the_centre_line() {
        let tags = Tags::from([
            ("highway", "primary"),
            ("lanes", "3"),
            ("lanes:forward", "2"),
            ("lanes:backward", "1"),
        ]);
        assert_eq!(
            rows(&LaneConfig::read(&tags), false),
            [
                r(Group::Backward, 0),
                r(Group::Forward, 0),
                r(Group::Forward, 1)
            ]
        );
        let tags = Tags::from([
            ("highway", "primary"),
            ("lanes", "5"),
            ("lanes:forward", "2"),
            ("lanes:backward", "2"),
            ("lanes:both_ways", "1"),
        ]);
        let rows = rows(&LaneConfig::read(&tags), false);
        assert_eq!(rows[0], r(Group::Backward, 1));
        assert_eq!(rows[2], r(Group::BothWays, 0));
        assert_eq!(rows[3], r(Group::Forward, 0));
    }

    #[test]
    fn left_hand_traffic_puts_the_forward_lanes_on_top() {
        let tags = Tags::from([
            ("highway", "primary"),
            ("lanes", "3"),
            ("lanes:forward", "2"),
            ("lanes:backward", "1"),
        ]);
        assert_eq!(
            rows(&LaneConfig::read(&tags), true),
            [
                r(Group::Forward, 0),
                r(Group::Forward, 1),
                r(Group::Backward, 0)
            ]
        );
    }

    #[test]
    fn parking_and_contraflow_make_the_strip_taller() {
        let plain = Tags::from([("highway", "primary"), ("oneway", "yes"), ("lanes", "1")]);
        let h0 = strip_height(&LaneConfig::read(&plain));
        let mut t = plain.clone();
        t.insert("parking:left", "lane");
        t.insert("oneway:bicycle", "no");
        t.insert("cycleway:right", "lane");
        let c = LaneConfig::read(&t);
        // Parallel parking is 2 m deep, a lane 3 m.
        let park = LANE_H * 2.0 / 3.0;
        assert!((strip_height(&c) - (h0 + park + CYCLE_H)).abs() < 1e-3);
        assert!((road_top(&c) - (MARGIN + park)).abs() < 1e-3);
    }

    #[test]
    fn the_strips_parking_is_as_deep_as_the_maps_for_its_orientation() {
        let tall = |o: &str| {
            let mut t = Tags::from([("highway", "residential"), ("lanes", "2")]);
            t.insert("parking:right", "lane");
            if !o.is_empty() {
                t.insert("parking:right:orientation", o);
            }
            side_extra(&LaneConfig::read(&t), Side::Right)
        };
        let (par, dia, perp) = (tall("parallel"), tall("diagonal"), tall("perpendicular"));
        // Depths 2 : 4 : 5 m.
        assert!((dia / par - 2.0).abs() < 1e-3);
        assert!((perp / par - 2.5).abs() < 1e-3);
        assert!((tall("") - par).abs() < 1e-3);
    }

    /// The lane menu's entries edit the chosen lane's tags as one undo step,
    /// and moving a lane keeps it chosen.
    #[gpui::test]
    fn lane_menu_entries_edit_the_chosen_lane(cx: &mut gpui::TestAppContext) {
        use crate::test_support::*;
        use osm_gpui::edit_mode::EditMode;

        let data = Build::new()
            .node_at(1, LAT, LON - 0.0003)
            .node_at(2, LAT, LON + 0.0003)
            .way(
                10,
                &[1, 2],
                &[("highway", "primary"), ("lanes", "4"), ("oneway", "no")],
            )
            .done();
        with_osm(cx, data, EditMode::Select, |view, _w, _cx, layer| {
            select_features(view, layer, &[(FeatureKind::Way, 10)]);
            let way = WayId(10);
            view.lane_selected = Some((way, Group::Forward, 0));
            let plan = view.lane_menu_plan().expect("a lane is chosen").lane();
            // Forward lane 0 of 2: can move right, not left.
            assert!(plan.move_left.is_none());
            let right = plan.move_right.expect("can move right");
            let (_, values) = plan
                .cats
                .iter()
                .find(|(t, _)| t.contains("bicycle:lanes"))
                .expect("bicycle category");
            let (_, checked, i) = values
                .iter()
                .find(|(v, _, _)| v == "designated")
                .expect("designated")
                .clone();
            assert!(!checked);
            let before = sorted_tags(view, layer, FeatureKind::Way, 10).unwrap();
            view.run_lane_menu_item(i);
            let after = sorted_tags(view, layer, FeatureKind::Way, 10).unwrap();
            assert_ne!(before, after);
            assert!(after.iter().any(|(k, _)| k.starts_with("bicycle:lanes")));
            undo_step(view);
            assert_eq!(
                sorted_tags(view, layer, FeatureKind::Way, 10).unwrap(),
                before
            );
            // Moving the lane right keeps it chosen at its new place.
            let plan = view.lane_menu_plan().unwrap().lane();
            let _ = right;
            view.run_lane_menu_item(plan.move_right.unwrap());
            assert_eq!(view.lane_selected, Some((way, Group::Forward, 1)));
        });
    }

    /// The menu adds a lane beside the chosen one and removes the chosen
    /// one, each as one undo step, and the lane that is chosen afterwards is
    /// the new one (or the neighbour left behind).
    #[gpui::test]
    fn lane_menu_adds_and_removes_the_chosen_lane(cx: &mut gpui::TestAppContext) {
        use crate::test_support::*;
        use osm_gpui::edit_mode::EditMode;

        let data = Build::new()
            .node_at(1, LAT, LON - 0.0003)
            .node_at(2, LAT, LON + 0.0003)
            .way(
                10,
                &[1, 2],
                &[("highway", "primary"), ("lanes", "4"), ("oneway", "no")],
            )
            .done();
        with_osm(cx, data, EditMode::Select, |view, _w, _cx, layer| {
            select_features(view, layer, &[(FeatureKind::Way, 10)]);
            let way = WayId(10);
            let lanes = |view: &MapViewer| {
                sorted_tags(view, layer, FeatureKind::Way, 10)
                    .unwrap()
                    .into_iter()
                    .find(|(k, _)| k == "lanes")
                    .map(|(_, v)| v)
            };
            assert_eq!(lanes(view).as_deref(), Some("4"));
            view.lane_selected = Some((way, Group::Forward, 0));
            let plan = view.lane_menu_plan().unwrap().lane();
            view.run_lane_menu_item(plan.add_right);
            assert_eq!(lanes(view).as_deref(), Some("5"));
            assert_eq!(view.lane_selected, Some((way, Group::Forward, 1)));
            let plan = view.lane_menu_plan().unwrap().lane();
            view.run_lane_menu_item(plan.add_left);
            assert_eq!(lanes(view).as_deref(), Some("6"));
            assert_eq!(view.lane_selected, Some((way, Group::Forward, 1)));
            // Removing the chosen lane keeps a neighbour chosen.
            let plan = view.lane_menu_plan().unwrap().lane();
            view.run_lane_menu_item(plan.remove.expect("three lanes can lose one"));
            assert_eq!(lanes(view).as_deref(), Some("5"));
            assert_eq!(view.lane_selected, Some((way, Group::Forward, 1)));
            undo_step(view);
            assert_eq!(lanes(view).as_deref(), Some("6"));
            // A direction's last lane can't be removed from the menu.
            view.lane_selected = Some((way, Group::Forward, 0));
            while let Some(i) = view.lane_menu_plan().unwrap().lane().remove {
                view.run_lane_menu_item(i);
            }
            // Down to one forward lane (and the two backward ones).
            assert_eq!(lanes(view).as_deref(), Some("3"));
            assert!(view.lane_menu_plan().unwrap().lane().remove.is_none());
        });
    }

    /// A click on a lane of the selected road chooses that lane; one off the
    /// road, or with lanes not drawn, leaves the choice alone.
    #[gpui::test]
    fn clicking_a_lane_on_the_map_chooses_it(cx: &mut gpui::TestAppContext) {
        let _lanes_on_map = lanes_on_map();
        use crate::test_support::*;
        use gpui::{point, px};
        use osm_gpui::edit_mode::EditMode;
        use osm_gpui::selection::FeatureKind;

        // A two-lane-each-way road due east through the viewport centre.
        let data = Build::new()
            .node_at(1, LAT, LON - 0.0003)
            .node_at(2, LAT, LON + 0.0003)
            .way(
                10,
                &[1, 2],
                &[("highway", "primary"), ("lanes", "4"), ("oneway", "no")],
            )
            .done();
        osm_gpui::settings_store::init_store(Default::default());
        osm_gpui::settings_store::update(false, |s| s.show_lanes_on_map = true);
        with_osm(cx, data, EditMode::Select, |view, _w, _cx, layer| {
            select_features(view, layer, &[(FeatureKind::Way, 10)]);
            let ppm = osm_gpui::map_lanes::px_per_ground_metre(&view.viewport);
            // The centre line is at y = 300; the lane width is the same 3 m
            // everywhere, so the second forward lane is 4.5 m to its right.
            let click = |view: &mut MapViewer, metres: f32| {
                let y = 300.0 + metres * ppm;
                view.select_lane_at(point(px(400.0), px(y)));
            };
            let way = WayId(10);
            click(view, 1.5);
            assert_eq!(view.lane_selected, Some((way, Group::Forward, 0)));
            click(view, 4.5);
            assert_eq!(view.lane_selected, Some((way, Group::Forward, 1)));
            click(view, -1.5);
            assert_eq!(view.lane_selected, Some((way, Group::Backward, 0)));
            // A real click on a lane of an unselected road, metres from its
            // centre line, selects the road and the lane.
            view.set_selection(Vec::new());
            view.lane_selected = None;
            crate::modes::select::click(view, point(px(400.0), px(300.0 + 4.5 * ppm)), false, 1);
            assert_eq!(view.selected.len(), 1);
            assert_eq!(view.selected[0].id, 10);
            assert_eq!(view.lane_selected, Some((way, Group::Forward, 1)));
            // Past the end of the road is not on it.
            view.set_selection(Vec::new());
            crate::modes::select::click(view, point(px(790.0), px(300.0 + 1.5 * ppm)), false, 1);
            assert!(view.selected.is_empty());
            select_features(view, layer, &[(FeatureKind::Way, 10)]);
            // Off the road: unchanged.
            click(view, 30.0);
            assert_eq!(view.lane_selected, Some((way, Group::Forward, 1)));
            // Lanes not drawn: unchanged.
            osm_gpui::settings_store::update(false, |s| s.show_lanes_on_map = false);
            click(view, 1.5);
            assert_eq!(view.lane_selected, Some((way, Group::Forward, 1)));
        });
        osm_gpui::settings_store::update(false, |s| s.show_lanes_on_map = false);
    }

    /// A road with a parking bay on its right and a cycle lane on its left,
    /// due east through the viewport centre.
    fn parked_road() -> crate::test_support::Build {
        use crate::test_support::*;
        Build::new()
            .node_at(1, LAT, LON - 0.0003)
            .node_at(2, LAT, LON + 0.0003)
            .way(
                10,
                &[1, 2],
                &[
                    ("highway", "primary"),
                    ("lanes", "2"),
                    ("parking:right", "lane"),
                    ("cycleway:left", "lane"),
                ],
            )
    }

    /// Where the middle of a road's parking bay and cycle lane are, in metres
    /// right of its centre line.
    fn band_mids() -> (f32, f32) {
        use osm_gpui::map_lanes::{bands, BandKind};
        let cfg = LaneConfig::read(&Tags::from([
            ("highway", "primary"),
            ("lanes", "2"),
            ("parking:right", "lane"),
            ("cycleway:left", "lane"),
        ]));
        let b = bands(&cfg, false);
        let mid = |f: &dyn Fn(&BandKind) -> bool| {
            let band = b.iter().find(|b| f(&b.kind)).unwrap();
            (band.from + band.to) / 2.0
        };
        (
            mid(&|k| matches!(k, BandKind::Parking(..))),
            mid(&|k| matches!(k, BandKind::Cycle(_))),
        )
    }

    /// A click on a parking bay or cycle lane of the selected road chooses it
    /// in place of the lane that was chosen, and a click on a lane chooses
    /// the lane again.
    #[gpui::test]
    fn clicking_parking_or_a_cycle_lane_on_the_map_chooses_it(cx: &mut gpui::TestAppContext) {
        let _lanes_on_map = lanes_on_map();
        use crate::test_support::*;
        use gpui::{point, px};
        use osm_gpui::edit_mode::EditMode;
        use osm_gpui::selection::FeatureKind;

        osm_gpui::settings_store::init_store(Default::default());
        osm_gpui::settings_store::update(false, |s| s.show_lanes_on_map = true);
        with_osm(
            cx,
            parked_road().done(),
            EditMode::Select,
            |view, _w, _cx, layer| {
                select_features(view, layer, &[(FeatureKind::Way, 10)]);
                let ppm = osm_gpui::map_lanes::px_per_ground_metre(&view.viewport);
                let (parking, cycle) = band_mids();
                let at = |metres: f32| point(px(400.0), px(300.0 + metres * ppm));
                let way = WayId(10);
                view.lane_selected = Some((way, Group::Forward, 0));
                view.select_lane_at(at(parking));
                assert_eq!(
                    view.side_selected,
                    Some((way, SideBand::Parking(Side::Right)))
                );
                assert_eq!(view.lane_selected, None);
                view.select_lane_at(at(cycle));
                assert_eq!(view.side_selected, Some((way, SideBand::Cycle(Side::Left))));
                view.select_lane_at(at(1.5));
                assert_eq!(view.lane_selected, Some((way, Group::Forward, 0)));
                assert_eq!(view.side_selected, None);
                // A real click on the bay of an unselected road selects the road
                // and the bay.
                view.set_selection(Vec::new());
                view.lane_selected = None;
                crate::modes::select::click(view, at(parking), false, 1);
                assert_eq!(view.selected.len(), 1);
                assert_eq!(view.selected[0].id, 10);
                assert_eq!(
                    view.side_selected,
                    Some((way, SideBand::Parking(Side::Right)))
                );
                // Off the road: unchanged.
                view.select_lane_at(at(40.0));
                assert_eq!(
                    view.side_selected,
                    Some((way, SideBand::Parking(Side::Right)))
                );
            },
        );
        osm_gpui::settings_store::update(false, |s| s.show_lanes_on_map = false);
    }

    /// The parking menu sets the type and orientation and removes the bay,
    /// each as one undo step.
    #[gpui::test]
    fn the_parking_menu_edits_the_chosen_bay(cx: &mut gpui::TestAppContext) {
        use crate::test_support::*;
        use osm_gpui::edit_mode::EditMode;
        use osm_gpui::selection::FeatureKind;

        with_osm(
            cx,
            parked_road().done(),
            EditMode::Select,
            |view, _w, _cx, layer| {
                select_features(view, layer, &[(FeatureKind::Way, 10)]);
                let way = WayId(10);
                let tag = |view: &MapViewer, key: &str| {
                    sorted_tags(view, layer, FeatureKind::Way, 10)
                        .unwrap()
                        .into_iter()
                        .find(|(k, _)| k == key)
                        .map(|(_, v)| v)
                };
                let entry = |view: &mut MapViewer, section: &str, label: &str| {
                    let plan = view.lane_menu_plan().unwrap().side();
                    let (_, entries) = plan
                        .sections
                        .iter()
                        .find(|(title, _)| title == section)
                        .unwrap_or_else(|| panic!("no {section} section"));
                    entries.iter().find(|(l, _, _)| l == label).unwrap().2
                };
                view.side_selected = Some((way, SideBand::Parking(Side::Right)));
                let plan = view.lane_menu_plan().unwrap().side();
                // The current type is the one checked.
                let (_, kinds) = &plan.sections[0];
                assert!(kinds.iter().any(|(l, checked, _)| l == "lane" && *checked));
                let i = entry(view, "Parking type", "street_side");
                view.run_lane_menu_item(i);
                assert_eq!(tag(view, "parking:right").as_deref(), Some("street_side"));
                let i = entry(view, "Parking orientation", "diagonal");
                view.run_lane_menu_item(i);
                assert_eq!(
                    tag(view, "parking:right:orientation").as_deref(),
                    Some("diagonal")
                );
                // The bay stays chosen, and removing it takes both tags away.
                assert_eq!(
                    view.side_selected,
                    Some((way, SideBand::Parking(Side::Right)))
                );
                let plan = view.lane_menu_plan().unwrap().side();
                let (_, i) = plan.remove.expect("a bay can be removed");
                view.run_lane_menu_item(i);
                assert_eq!(tag(view, "parking:right"), None);
                assert_eq!(tag(view, "parking:right:orientation"), None);
                // Nothing to orient or remove any more.
                let plan = view.lane_menu_plan().unwrap().side();
                assert!(plan.remove.is_none());
                assert_eq!(plan.sections.len(), 1);
                undo_step(view);
                assert_eq!(
                    tag(view, "parking:right:orientation").as_deref(),
                    Some("diagonal")
                );
            },
        );
    }

    /// The cycleway menu changes the chosen side's type and removes it.
    #[gpui::test]
    fn the_cycleway_menu_edits_the_chosen_side(cx: &mut gpui::TestAppContext) {
        use crate::test_support::*;
        use osm_gpui::edit_mode::EditMode;
        use osm_gpui::selection::FeatureKind;

        with_osm(
            cx,
            parked_road().done(),
            EditMode::Select,
            |view, _w, _cx, layer| {
                select_features(view, layer, &[(FeatureKind::Way, 10)]);
                let way = WayId(10);
                let tag = |view: &MapViewer, key: &str| {
                    sorted_tags(view, layer, FeatureKind::Way, 10)
                        .unwrap()
                        .into_iter()
                        .find(|(k, _)| k == key)
                        .map(|(_, v)| v)
                };
                view.side_selected = Some((way, SideBand::Cycle(Side::Left)));
                let plan = view.lane_menu_plan().unwrap().side();
                let (_, kinds) = &plan.sections[0];
                assert!(kinds.iter().any(|(l, checked, _)| l == "lane" && *checked));
                let track = kinds.iter().find(|(l, _, _)| l == "track").unwrap().2;
                view.run_lane_menu_item(track);
                assert_eq!(tag(view, "cycleway:left").as_deref(), Some("track"));
                let plan = view.lane_menu_plan().unwrap().side();
                let (_, i) = plan.remove.expect("a cycleway can be removed");
                view.run_lane_menu_item(i);
                assert_eq!(tag(view, "cycleway:left"), None);
                assert!(view.lane_menu_plan().unwrap().side().remove.is_none());
                undo_step(view);
                assert_eq!(tag(view, "cycleway:left").as_deref(), Some("track"));
            },
        );
    }
}
