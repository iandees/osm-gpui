//! Headless rendering of the lane-drawing test cases in
//! `tests/fixtures/lane-cases.osm` (built by `scripts/make-lane-cases.py`):
//! each case's roads go through the same selection and painting as the map
//! ([`crate::map_lanes`]), onto an SVG instead of the window. Used by
//! `examples/lane_gallery.rs` (to look at every case side by side) and by
//! `tests/lane_cases.rs` (geometry sanity checks).

use crate::coordinates::{lat_lon_to_mercator, LatLon};
use crate::ids::NodeId;
use crate::lanes::LaneConfig;
use crate::map_lanes::{self, Candidate, LaneWay, LANE_WIDTH_M};
use crate::map_paths::{self, PathWay, Sidewalks, Streets};
use crate::osm::OsmData;
use crate::road_paint::{SvgCanvas, V};
use std::collections::{BTreeMap, HashMap};

/// One case, drawn.
pub struct CaseRender {
    pub id: String,
    pub title: String,
    /// A standalone SVG document.
    pub svg: String,
    /// What looks wrong in the drawn geometry (empty when nothing does).
    pub problems: Vec<String>,
}

/// Canvas size, in px, for each case.
pub const CANVAS_PX: f32 = 900.0;

/// How far drawn geometry may reach from the nearest centre line before it
/// counts as a spike: a road's half width plus a generous corner allowance,
/// in metres.
const STRAY_SLACK_M: f32 = 14.0;

/// How to draw the cases.
#[derive(Clone, Debug)]
pub struct Options {
    /// Screen pixels per ground metre.
    pub px_per_m: f32,
    /// Fill asphalt in a colour per paint stage (see
    /// [`crate::road_paint::STAGE_TINTS`]).
    pub tint_stages: bool,
    /// Only the cases whose id starts with one of these (all when empty).
    pub only: Vec<String>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            px_per_m: 4.0,
            tint_stages: false,
            only: Vec::new(),
        }
    }
}

/// Every case in `data` that `opts` selects, in id order.
pub fn render_cases(data: &OsmData, opts: &Options) -> Vec<CaseRender> {
    let mut ways_by_case: BTreeMap<String, Vec<&crate::osm::OsmWay>> = BTreeMap::new();
    let mut titles: BTreeMap<String, String> = BTreeMap::new();
    let mut centres: BTreeMap<String, LatLon> = BTreeMap::new();
    let mut ways: Vec<_> = data.ways.values().collect();
    ways.sort_by_key(|w| w.id);
    for w in ways {
        if let Some(id) = w.tags.get("fixture:case") {
            ways_by_case.entry(id.to_string()).or_default().push(w);
        }
    }
    for n in data.nodes.values() {
        if let (Some(id), Some(t)) = (n.tags.get("fixture:case"), n.tags.get("fixture:title")) {
            titles.insert(id.to_string(), t.to_string());
            let c = n.tags.get("fixture:centre").and_then(|v| {
                let (a, b) = v.split_once(',')?;
                Some(LatLon::new(a.trim().parse().ok()?, b.trim().parse().ok()?))
            });
            if let Some(c) = c {
                centres.insert(id.to_string(), c);
            }
        }
    }
    ways_by_case
        .into_iter()
        .filter(|(id, _)| opts.only.is_empty() || opts.only.iter().any(|p| id.starts_with(p)))
        .map(|(id, ways)| {
            let title = titles.get(&id).cloned().unwrap_or_default();
            let centre = centres.get(&id).copied();
            render_case(data, id, title, &ways, centre, opts)
        })
        .collect()
}

fn render_case(
    data: &OsmData,
    id: String,
    title: String,
    ways: &[&crate::osm::OsmWay],
    centre: Option<LatLon>,
    opts: &Options,
) -> CaseRender {
    let px_per_m = opts.px_per_m;
    let mut problems = Vec::new();
    // The case's centre as tagged, else the middle of its nodes' bounding box.
    let centre = centre.unwrap_or_else(|| {
        let (mut lo, mut hi) = (LatLon::new(90.0, 180.0), LatLon::new(-90.0, -180.0));
        for p in ways
            .iter()
            .flat_map(|w| w.nodes.iter())
            .filter_map(|n| data.nodes.get(n))
        {
            lo = LatLon::new(lo.lat.min(p.lat), lo.lon.min(p.lon));
            hi = LatLon::new(hi.lat.max(p.lat), hi.lon.max(p.lon));
        }
        LatLon::new((lo.lat + hi.lat) / 2.0, (lo.lon + hi.lon) / 2.0)
    });
    let mc = lat_lon_to_mercator(centre);
    // Pixels per Mercator metre at this latitude.
    let k = px_per_m as f64 * centre.lat.to_radians().cos();
    let half = CANVAS_PX as f64 / 2.0;
    let project = |at: LatLon| {
        let m = lat_lon_to_mercator(at);
        V(
            ((m.x - mc.x) * k + half) as f32,
            (-(m.y - mc.y) * k + half) as f32,
        )
    };

    let mut candidates = Vec::new();
    let mut sidewalks = Vec::new();
    let mut paths = Vec::new();
    let mut crossing_nodes = HashMap::new();
    let mut centres: Vec<Vec<V>> = Vec::new();
    for w in ways {
        let pts: Option<Vec<(NodeId, V, bool)>> = w
            .nodes
            .iter()
            .map(|n| {
                data.nodes.get(n).map(|node| {
                    if node.tags.is("highway", "crossing") {
                        crossing_nodes.insert(*n, map_paths::markings(&node.tags));
                    }
                    (
                        *n,
                        project(node.lat_lon()),
                        node.tags.is("highway", "turning_circle"),
                    )
                })
            })
            .collect();
        let Some(pts) = pts else {
            problems.push(format!("way {} has a missing node", w.id.0));
            continue;
        };
        centres.push(pts.iter().map(|p| p.1).collect());
        if let Some(style) = map_paths::read_path(&w.tags) {
            paths.push(PathWay {
                nodes: pts.iter().map(|p| p.0).collect(),
                centre: pts.iter().map(|p| p.1).collect(),
                style,
            });
            continue;
        }
        if !map_lanes::is_candidate(&w.tags) {
            continue;
        }
        let sw = Sidewalks::read(&w.tags);
        sidewalks.push(sw);
        candidates.push(Candidate {
            way: LaneWay {
                nodes: pts.iter().map(|p| p.0).collect(),
                centre: pts.iter().map(|p| p.1).collect(),
                cfg: LaneConfig::read(&w.tags),
                circles: pts
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| p.2)
                    .map(|(i, _)| i)
                    .collect(),
            },
            explicit: map_lanes::has_lane_tags(&w.tags) || sw.any(),
            key: map_lanes::candidate_key(&w.tags),
        });
    }
    let keep = map_lanes::selected(&candidates);
    let sidewalks: Vec<Sidewalks> = sidewalks
        .into_iter()
        .zip(&keep)
        .filter(|(_, k)| **k)
        .map(|(s, _)| s)
        .collect();
    let selected: Vec<LaneWay> = candidates
        .into_iter()
        .zip(&keep)
        .filter(|(_, k)| **k)
        .map(|(c, _)| c.way)
        .collect();
    let widest_m = selected
        .iter()
        .map(|w| {
            let b = map_lanes::bands(&w.cfg, false);
            b.iter()
                .map(|x| x.from.abs().max(x.to.abs()))
                .fold(LANE_WIDTH_M, f32::max)
        })
        .fold(LANE_WIDTH_M, f32::max);
    let mut canvas = SvgCanvas::default();
    canvas.tint_stages = opts.tint_stages;
    let streets = Streets {
        roads: &selected,
        sidewalks: &sidewalks,
        paths: &paths,
        crossing_nodes: &crossing_nodes,
        left_hand: false,
        px_per_m,
    };
    let mut drawn = map_paths::paint_under(&mut canvas, &streets);
    drawn += map_lanes::paint_all_on(&mut canvas, &selected, false, px_per_m);
    drawn += map_paths::paint_over(&mut canvas, &streets);
    if drawn == 0 {
        problems.push("nothing drawn".into());
    }

    // Sanity checks on what was drawn.
    let bad = canvas
        .points
        .iter()
        .filter(|p| !(p.0.is_finite() && p.1.is_finite()))
        .count();
    if bad > 0 {
        problems.push(format!("{bad} non-finite points"));
    }
    let reach = (widest_m + STRAY_SLACK_M) * px_per_m;
    let stray: Vec<V> = canvas
        .points
        .iter()
        .copied()
        .filter(|p| p.0.is_finite() && p.1.is_finite())
        .filter(|&p| centres.iter().all(|c| dist_to_line(p, c) > reach))
        .collect();
    if let Some(p) = stray.first() {
        problems.push(format!(
            "{} points far from every road (first at {:.0},{:.0})",
            stray.len(),
            p.0,
            p.1
        ));
    }

    // The OSM geometry on top, thin, so drawing can be compared with it.
    let mut overlay = String::new();
    for line in &centres {
        let d: String = line
            .iter()
            .enumerate()
            .map(|(i, p)| format!("{}{:.1} {:.1}", if i == 0 { 'M' } else { 'L' }, p.0, p.1))
            .collect();
        overlay.push_str(&format!(
            "<path d=\"{d}\" fill=\"none\" stroke=\"#E0309A\" stroke-width=\"0.8\" \
             stroke-opacity=\"0.7\"/>"
        ));
        for p in line {
            overlay.push_str(&format!(
                "<circle cx=\"{:.1}\" cy=\"{:.1}\" r=\"1.6\" fill=\"#E0309A\" fill-opacity=\"0.8\"/>",
                p.0, p.1
            ));
        }
    }
    canvas.body.push_str(&overlay);
    let svg = canvas.document(CANVAS_PX, CANVAS_PX, "#E9E5DC");
    CaseRender {
        id,
        title,
        svg,
        problems,
    }
}

fn dist_to_line(p: V, line: &[V]) -> f32 {
    if line.len() == 1 {
        let d = p.sub(line[0]);
        return d.0.hypot(d.1);
    }
    line.windows(2)
        .map(|w| {
            let (a, b) = (w[0], w[1]);
            let ab = b.sub(a);
            let len2 = ab.0 * ab.0 + ab.1 * ab.1;
            let t = if len2 > 0.0 {
                (((p.0 - a.0) * ab.0 + (p.1 - a.1) * ab.1) / len2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let q = a.add(ab.mul(t));
            (p.0 - q.0).hypot(p.1 - q.1)
        })
        .fold(f32::MAX, f32::min)
}
