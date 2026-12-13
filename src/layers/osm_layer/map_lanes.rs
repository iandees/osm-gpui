//! Lanes, sidewalks, footways and crossings drawn on the map (see
//! [`crate::map_lanes`] and [`crate::map_paths`]), for the ways in view.

use super::*;
use crate::lanes::LaneConfig;
use crate::map_lanes as lanes;
use crate::map_paths as paths;
use crate::road_paint::{WindowCanvas, V};

impl OsmLayer {
    /// The road whose drawn lanes, parking bays or cycle lanes lie under `pt`,
    /// when lanes are drawn: a click on one is a click on its road, though it
    /// is metres from the centre line the ordinary hit test measures to.
    pub fn road_body_at(
        &self,
        viewport: &Viewport,
        pt: Point<Pixels>,
    ) -> Option<crate::selection::FeatureRef> {
        let data = self.store.osm_data.as_ref()?;
        let px_per_m = lanes::px_per_ground_metre(viewport);
        let settings = crate::settings_store::snapshot();
        if !paths::visible(px_per_m)
            || !settings.show_lanes_on_map
            || crate::map_overlay::active().is_some()
        {
            return None;
        }
        let left_hand = settings.left_hand_traffic;
        let view = viewport.mercator_view_bounds();
        let proj = viewport.projector();
        // Lanes are laid out on the flat map (see `paint_map_lanes`): test
        // where the ground under the pointer is on it.
        let ground = viewport.screen_to_mercator(pt);
        let (ax, ay) = proj.to_flat(ground.x, ground.y);
        let at = V(ax as f32, ay as f32);
        // The widest road is a few lanes each way plus parking.
        let reach = 20.0 * px_per_m;
        let mut centre: Vec<V> = Vec::new();
        for (i, verts) in self.derived.way_vertices.iter().enumerate() {
            if self.way_hidden_at(i) {
                continue;
            }
            let Some(bbox) = self.derived.way_bboxes.get(i).and_then(|b| b.as_ref()) else {
                continue;
            };
            if !bbox.intersects(view) {
                continue;
            }
            let Some(way) = self.derived.way_ids.get(i).and_then(|id| data.ways.get(id)) else {
                continue;
            };
            if !lanes::is_candidate(&way.tags) {
                continue;
            }
            centre.clear();
            for &(_, mx, my) in verts.iter() {
                let (fx, fy) = proj.to_flat(mx, my);
                let (x, y) = (fx as f32, fy as f32);
                if !(x.is_finite() && y.is_finite()) {
                    centre.clear();
                    break;
                }
                centre.push(V(x, y));
            }
            if centre.len() < 2 {
                continue;
            }
            let (mut lo, mut hi) = (centre[0], centre[0]);
            for p in &centre {
                lo = V(lo.0.min(p.0), lo.1.min(p.1));
                hi = V(hi.0.max(p.0), hi.1.max(p.1));
            }
            if at.0 < lo.0 - reach
                || at.0 > hi.0 + reach
                || at.1 < lo.1 - reach
                || at.1 > hi.1 + reach
            {
                continue;
            }
            let cfg = LaneConfig::read_hand(&way.tags, left_hand);
            if lanes::pick_at(&centre, &cfg, left_hand, px_per_m, at).is_some() {
                return Some(crate::selection::FeatureRef {
                    layer_id: self.id,
                    kind: crate::selection::FeatureKind::Way,
                    id: self.derived.way_ids[i].0,
                });
            }
        }
        None
    }

    /// Paint the lanes of every road in view that has lane or sidewalk tags,
    /// and the footways, paths and crossings around them, when the zoom is
    /// high enough for lanes to be at least [`lanes::MIN_LANE_PX`] wide. Does
    /// nothing (and costs one compare) below that.
    pub(super) fn paint_map_lanes(
        &self,
        viewport: &Viewport,
        bounds: Bounds<Pixels>,
        window: &mut Window,
    ) {
        let Some(data) = self.store.osm_data.as_ref() else {
            return;
        };
        let view = viewport.mercator_view_bounds();
        let proj = viewport.projector();
        let px_per_m = lanes::px_per_ground_metre(viewport);
        if !paths::visible(px_per_m) {
            return;
        }
        // A map overlay's colours would be painted over.
        let settings = crate::settings_store::snapshot();
        if !settings.show_lanes_on_map || crate::map_overlay::active().is_some() {
            return;
        }
        let left_hand = settings.left_hand_traffic;
        let o = bounds.origin;
        let (ox, oy) = (f32::from(o.x), f32::from(o.y));
        let fs_phase = crate::frame_stats::start();
        let mut candidates: Vec<lanes::Candidate> = Vec::new();
        let mut sidewalks: Vec<paths::Sidewalks> = Vec::new();
        let mut path_ways: Vec<paths::PathWay> = Vec::new();
        let mut crossing_nodes: HashMap<NodeId, Option<paths::Markings>> = HashMap::new();
        let mut screen: Vec<V> = Vec::new();
        for (i, verts) in self.derived.way_vertices.iter().enumerate() {
            if self.way_hidden_at(i) {
                continue;
            }
            let Some(bbox) = self.derived.way_bboxes.get(i).and_then(|b| b.as_ref()) else {
                continue;
            };
            if !bbox.intersects(view) {
                continue;
            }
            let Some(way) = self.derived.way_ids.get(i).and_then(|id| data.ways.get(id)) else {
                continue;
            };
            let is_road = lanes::is_candidate(&way.tags);
            let path_style = if is_road {
                None
            } else {
                paths::read_path(&way.tags)
            };
            if !is_road && path_style.is_none() {
                continue;
            }
            screen.clear();
            let mut nodes = Vec::with_capacity(verts.len());
            for &(node_id, mx, my) in verts.iter() {
                // Built on the flat map; a tilted view lays it on the ground
                // (see `GroundCanvas` below).
                let (fx, fy) = proj.to_flat(mx, my);
                let (x, y) = (fx as f32, fy as f32);
                if !(x.is_finite() && y.is_finite()) {
                    screen.clear();
                    break;
                }
                let off = self.drag_preview_offset(node_id);
                screen.push(V(x + f32::from(off.x), y + f32::from(off.y)));
                nodes.push(node_id);
            }
            let mut circles = Vec::new();
            for (vi, id) in nodes.iter().enumerate() {
                let Some(n) = data.nodes.get(id) else {
                    continue;
                };
                if n.tags.is("highway", "turning_circle") {
                    circles.push(vi);
                } else if n.tags.is("highway", "crossing") {
                    crossing_nodes.insert(*id, paths::markings(&n.tags));
                }
            }
            if let Some(style) = path_style {
                if screen.len() >= 2 {
                    path_ways.push(paths::PathWay {
                        nodes,
                        centre: screen.clone(),
                        style,
                    });
                }
                continue;
            }
            let sw = paths::Sidewalks::read(&way.tags);
            candidates.push(lanes::Candidate {
                way: lanes::LaneWay {
                    circles,
                    nodes,
                    centre: screen.clone(),
                    cfg: LaneConfig::read_hand(&way.tags, left_hand),
                },
                // A road with sidewalks is drawn at its width too, so they
                // have an edge to sit beside.
                explicit: lanes::has_lane_tags(&way.tags) || sw.any(),
                key: lanes::candidate_key(&way.tags),
            });
            sidewalks.push(sw);
        }
        let keep = lanes::selected(&candidates);
        let sidewalks: Vec<paths::Sidewalks> = sidewalks
            .into_iter()
            .zip(&keep)
            .filter(|(_, k)| **k)
            .map(|(s, _)| s)
            .collect();
        let ways: Vec<lanes::LaneWay> = candidates
            .into_iter()
            .zip(&keep)
            .filter(|(_, k)| **k)
            .map(|(c, _)| c.way)
            .collect();
        if ways.is_empty() && path_ways.is_empty() {
            return;
        }
        let streets = paths::Streets {
            roads: &ways,
            sidewalks: &sidewalks,
            paths: &path_ways,
            crossing_nodes: &crossing_nodes,
            left_hand,
            px_per_m,
        };
        let mut window_canvas = WindowCanvas {
            window,
            o: point(px(ox), px(oy)),
            asphalt_alpha: crate::settings_store::snapshot().lanes_asphalt_opacity(),
        };
        let (drawn, drawn_paths) = if proj.is_flat() {
            let canvas = &mut window_canvas;
            let mut drawn_paths = paths::paint_under(canvas, &streets);
            let drawn = lanes::paint_all_on(canvas, &ways, left_hand, px_per_m);
            drawn_paths += paths::paint_over(canvas, &streets);
            (drawn, drawn_paths)
        } else {
            let mut canvas = crate::map3d::ground::GroundCanvas {
                inner: &mut window_canvas,
                proj,
            };
            let mut drawn_paths = paths::paint_under(&mut canvas, &streets);
            let drawn = lanes::paint_all_on(&mut canvas, &ways, left_hand, px_per_m);
            drawn_paths += paths::paint_over(&mut canvas, &streets);
            (drawn, drawn_paths)
        };
        crate::frame_stats::count("count.lane_ways", drawn);
        crate::frame_stats::count("count.path_ways", drawn_paths);
        crate::frame_stats::lap("osm.lanes", fs_phase);
    }
}
