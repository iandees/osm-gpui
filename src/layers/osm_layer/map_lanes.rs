//! Lanes drawn on the map (see [`crate::map_lanes`]), for the roads in view.

use super::*;
use crate::lanes::LaneConfig;
use crate::map_lanes as lanes;
use crate::road_paint::V;

impl OsmLayer {
    /// Paint the lanes of every road in view that has lane tags, when the
    /// zoom is high enough for lanes to be at least [`lanes::MIN_LANE_PX`]
    /// wide. Does nothing (and costs one compare) below that.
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
        let (ppm_x, _) = proj.pixels_per_meter();
        // Pixels per ground metre: a Mercator metre is 1/cos(lat) ground
        // metres long.
        let mid_y = (view.2 + view.3) / 2.0;
        let lat = (mid_y / 6_378_137.0).sinh().atan();
        let px_per_m = (ppm_x / lat.cos()) as f32;
        if lanes::LANE_WIDTH_M * px_per_m < lanes::MIN_LANE_PX {
            return;
        }
        if !crate::settings_store::snapshot().show_lanes_on_map {
            return;
        }
        let o = bounds.origin;
        let (ox, oy) = (f32::from(o.x), f32::from(o.y));
        let fs_phase = crate::frame_stats::start();
        let mut candidates: Vec<lanes::Candidate> = Vec::new();
        let mut screen: Vec<V> = Vec::new();
        for (i, verts) in self.derived.way_vertices.iter().enumerate() {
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
            screen.clear();
            let mut nodes = Vec::with_capacity(verts.len());
            for &(node_id, mx, my) in verts.iter() {
                let (x, y) = proj.to_screen(mx, my);
                if !(x.is_finite() && y.is_finite()) {
                    screen.clear();
                    break;
                }
                let off = self.drag_preview_offset(node_id);
                screen.push(V(x + f32::from(off.x), y + f32::from(off.y)));
                nodes.push(node_id);
            }
            let circles = nodes
                .iter()
                .enumerate()
                .filter(|(_, id)| {
                    data.nodes
                        .get(id)
                        .is_some_and(|n| n.tags.is("highway", "turning_circle"))
                })
                .map(|(i, _)| i)
                .collect();
            candidates.push(lanes::Candidate {
                way: lanes::LaneWay {
                    circles,
                    nodes,
                    centre: screen.clone(),
                    cfg: LaneConfig::read(&way.tags),
                },
                explicit: lanes::has_lane_tags(&way.tags),
                key: lanes::candidate_key(&way.tags),
            });
        }
        let ways = lanes::select_ways(candidates);
        if ways.is_empty() {
            return;
        }
        let drawn = lanes::paint_all(window, point(px(ox), px(oy)), &ways, false, px_per_m);
        crate::frame_stats::count("count.lane_ways", drawn);
        crate::frame_stats::lap("osm.lanes", fs_phase);
    }
}
