//! Footways, paths, sidewalks and crossings drawn on the map at metric
//! widths, alongside the lanes of [`crate::map_lanes`] and behind the same
//! setting and zoom gate.
//!
//! - Ways for people on foot or by bike (`highway=footway`, `path`,
//!   `cycleway`, `pedestrian`, `steps`, `bridleway`) are paved strips of
//!   their `width` (or a typical one), coloured by kind and `surface`.
//! - Sidewalks tagged on a road (`sidewalk=*`, `sidewalk:<side>=*`) are a
//!   strip outside the road's asphalt. `separate` draws nothing here: the
//!   separately mapped sidewalk draws itself.
//! - Crossings are marked per `crossing:markings` (or the older `crossing=*`)
//!   where they lie on a drawn road: `footway=crossing` (and
//!   `cycleway`/`path=crossing`) ways, the segments of a path either side of
//!   a `highway=crossing` node, and crossing nodes on a road that no path
//!   goes through.
//!
//! Pavement is painted before the roads' asphalt, so a road covers the ends
//! of sidewalks at a junction and its rounded corners cut into them;
//! crossings and bridges are painted after. Geometry is in canvas pixels,
//! like `map_lanes`, so it runs headless too (`examples/lane_gallery.rs`).

use crate::ids::NodeId;
use crate::map_lanes::{bands, offset_polyline, LaneWay, LANE_WIDTH_M, MIN_LANE_PX};
use crate::road_paint::{Canvas, ASPHALT, V};
use crate::tags::Tags;
use std::collections::{HashMap, HashSet};

/// Width of a sidewalk tagged on a road without its own width, in metres.
pub const SIDEWALK_M: f32 = 1.8;
/// Width of a crosswalk (along the road), in metres.
pub const CROSSING_M: f32 = 3.0;
/// Length of one zebra bar (and the gap after it) across the road, in metres.
const BAR_M: f32 = 0.6;

pub const CONCRETE: u32 = 0xD4D0C8;
const PAVERS: u32 = 0xCDBFAE;
/// An asphalt footpath: lighter than a road, so the two read apart.
const PAVED_PATH: u32 = 0x9EA3A8;
const UNPAVED: u32 = 0xC4AC80;
const BOARDWALK: u32 = 0xA88A66;
const CYCLEWAY: u32 = 0x7FA88A;
const MARKING: u32 = 0xF4F4F4;
/// Zebra bars too fine to draw one by one: a pale band instead.
const MARKING_FAINT: u32 = 0xB8BABC;
/// `crossing:markings=surface`: a coloured surface.
const SURFACE_MARKING: u32 = 0xA8604A;

/// What a path is for, which sets its default width and colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathKind {
    Footway,
    Sidewalk,
    Path,
    Cycleway,
    Pedestrian,
    Steps,
    Bridleway,
}

/// How a crossing is painted on the road.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Markings {
    /// Bars across the crossing (`zebra`, `yes`, and when nothing says).
    Zebra,
    /// Two lines along its edges.
    Lines,
    /// Lines and bars.
    Ladder,
    /// Dashed edge lines.
    Dashes,
    /// A coloured surface.
    Surface,
    /// Nothing painted (`no`, `crossing=unmarked`).
    Unmarked,
}

/// How a path is drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathStyle {
    pub kind: PathKind,
    /// `footway`, `cycleway` or `path` `=crossing`: marked across the road.
    pub crossing: bool,
    pub width_m: f32,
    pub fill: u32,
    /// On a bridge: drawn over the roads rather than under them.
    pub bridge: bool,
    /// Its own crossing markings, if its tags say.
    pub markings: Option<Markings>,
}

/// A path to draw: its node ids (to find crossings and joins) and its centre
/// line in canvas pixels.
#[derive(Debug, Clone)]
pub struct PathWay {
    pub nodes: Vec<NodeId>,
    pub centre: Vec<V>,
    pub style: PathStyle,
}

/// Which way a path is, if it's one drawn here. Areas (`area=yes`), tunnels
/// and indoor ways aren't.
pub fn path_kind(tags: &Tags) -> Option<PathKind> {
    if tags.is("area", "yes")
        || tags.is("indoor", "yes")
        || tags.get("tunnel").is_some_and(|v| v != "no")
    {
        return None;
    }
    Some(match tags.get("highway")? {
        "footway" | "path" if tags.is("footway", "sidewalk") || tags.is("path", "sidewalk") => {
            PathKind::Sidewalk
        }
        "footway" => PathKind::Footway,
        "path" => PathKind::Path,
        "cycleway" => PathKind::Cycleway,
        "pedestrian" => PathKind::Pedestrian,
        "steps" => PathKind::Steps,
        "bridleway" => PathKind::Bridleway,
        _ => return None,
    })
}

/// A width tag in metres: `2`, `2.5 m`, `6'` or `6 ft`. `None` when it can't
/// be read or is implausible for a path.
pub fn parse_width(v: &str) -> Option<f32> {
    let v = v.trim();
    let (num, k) = if let Some(n) = v.strip_suffix("ft").or_else(|| v.strip_suffix('\'')) {
        (n, 0.3048)
    } else if let Some(n) = v.strip_suffix('m') {
        (n, 1.0)
    } else {
        (v, 1.0)
    };
    num.trim()
        .parse::<f32>()
        .ok()
        .map(|w| w * k)
        .filter(|w| w.is_finite() && *w >= 0.3 && *w <= 40.0)
}

/// A crossing's markings from its tags: `crossing:markings`, else the older
/// `crossing=zebra/marked/uncontrolled/traffic_signals/unmarked` and
/// `crossing_ref=zebra`. `None` when they don't say.
pub fn markings(tags: &Tags) -> Option<Markings> {
    if let Some(m) = tags.get("crossing:markings") {
        // `zebra:double`, `ladder:skewed`, `lines:paired`, ...
        let base = m.split(':').next().unwrap_or(m);
        return Some(match base {
            "no" => Markings::Unmarked,
            "lines" => Markings::Lines,
            "ladder" => Markings::Ladder,
            "dashes" | "dots" => Markings::Dashes,
            "surface" | "pictograms" => Markings::Surface,
            _ => Markings::Zebra,
        });
    }
    match tags.get("crossing") {
        Some("unmarked" | "no" | "informal") => Some(Markings::Unmarked),
        Some("zebra" | "marked" | "uncontrolled") => Some(Markings::Zebra),
        Some("traffic_signals") => Some(Markings::Lines),
        _ => tags.is("crossing_ref", "zebra").then_some(Markings::Zebra),
    }
}

/// How a path with these tags is drawn, if it's one drawn here.
pub fn read_path(tags: &Tags) -> Option<PathStyle> {
    let kind = path_kind(tags)?;
    let crossing = ["footway", "cycleway", "path"]
        .iter()
        .any(|k| tags.is(k, "crossing"));
    let default_w = if crossing {
        CROSSING_M
    } else {
        match kind {
            PathKind::Footway | PathKind::Sidewalk => 1.8,
            PathKind::Path => 1.5,
            PathKind::Cycleway | PathKind::Steps | PathKind::Bridleway => 2.0,
            PathKind::Pedestrian => 5.0,
        }
    };
    Some(PathStyle {
        kind,
        crossing,
        width_m: tags.get("width").and_then(parse_width).unwrap_or(default_w),
        fill: path_fill(kind, tags.get("surface")),
        bridge: tags.get("bridge").is_some_and(|v| v != "no"),
        markings: markings(tags),
    })
}

/// A path's colour: its kind's, unless its `surface` says otherwise.
fn path_fill(kind: PathKind, surface: Option<&str>) -> u32 {
    let unpaved = matches!(
        surface,
        Some(
            "unpaved"
                | "gravel"
                | "fine_gravel"
                | "compacted"
                | "dirt"
                | "earth"
                | "ground"
                | "grass"
                | "sand"
                | "mud"
                | "pebblestone"
                | "woodchips"
                | "rock"
        )
    );
    if unpaved {
        return UNPAVED;
    }
    if kind == PathKind::Cycleway {
        return CYCLEWAY;
    }
    match surface {
        Some("asphalt" | "chipseal") => PAVED_PATH,
        Some("concrete" | "concrete:plates" | "concrete:lanes" | "paved") => CONCRETE,
        Some(
            "paving_stones" | "sett" | "cobblestone" | "unhewn_cobblestone" | "bricks" | "brick",
        ) => PAVERS,
        Some("wood" | "metal" | "metal_grid") => BOARDWALK,
        _ => match kind {
            PathKind::Path | PathKind::Bridleway => UNPAVED,
            PathKind::Pedestrian => PAVERS,
            _ => CONCRETE,
        },
    }
}

/// The sidewalks a road's tags give it, as each side's width in metres
/// (left and right of its node order).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Sidewalks {
    pub left: Option<f32>,
    pub right: Option<f32>,
}

impl Sidewalks {
    /// `sidewalk:<side>`, else `sidewalk:both`, else `sidewalk` (`both`,
    /// `yes`, `left`, `right`). Only `yes` draws: `separate` is mapped as
    /// its own way, and `no`/`none` have none.
    pub fn read(tags: &Tags) -> Sidewalks {
        if !crate::lanes::is_road(tags) {
            return Sidewalks::default();
        }
        let general = tags.get("sidewalk");
        let side = |name: &str| -> Option<f32> {
            let v = tags
                .get(&format!("sidewalk:{name}"))
                .or_else(|| tags.get("sidewalk:both"))
                .or(match general {
                    Some("both" | "yes") => Some("yes"),
                    Some(s) if s == name => Some("yes"),
                    other => other,
                })?;
            if v != "yes" {
                return None;
            }
            let width = [
                format!("sidewalk:{name}:width"),
                "sidewalk:both:width".to_string(),
                "sidewalk:width".to_string(),
            ]
            .iter()
            .find_map(|k| tags.get(k).and_then(parse_width));
            Some(width.unwrap_or(SIDEWALK_M))
        };
        Sidewalks {
            left: side("left"),
            right: side("right"),
        }
    }

    pub fn any(&self) -> bool {
        self.left.is_some() || self.right.is_some()
    }
}

/// Everything drawn here, in canvas pixels.
pub struct Streets<'a> {
    /// The roads drawn with lanes.
    pub roads: &'a [LaneWay],
    /// Each road's sidewalks, in the order of `roads`.
    pub sidewalks: &'a [Sidewalks],
    pub paths: &'a [PathWay],
    /// `highway=crossing` nodes on roads and paths, with their own markings
    /// if their tags say.
    pub crossing_nodes: &'a HashMap<NodeId, Option<Markings>>,
    pub left_hand: bool,
    /// Screen pixels per ground metre.
    pub px_per_m: f32,
}

/// Whether paths are drawn at this scale: the lanes' zoom gate.
pub fn visible(px_per_m: f32) -> bool {
    LANE_WIDTH_M * px_per_m >= MIN_LANE_PX
}

/// How far a road's asphalt reaches left and right of its centre line, in
/// metres.
fn road_ext(w: &LaneWay, left_hand: bool) -> (f32, f32) {
    let b = bands(&w.cfg, left_hand);
    match (b.first(), b.last()) {
        (Some(f), Some(l)) => ((-f.from).max(0.0), l.to.max(0.0)),
        _ => (0.0, 0.0),
    }
}

/// Pavement under the roads: sidewalks tagged on roads, and every path not
/// on a bridge. Paint before the lanes. Returns how many ways were drawn.
pub fn paint_under(c: &mut dyn Canvas, s: &Streets) -> usize {
    if !visible(s.px_per_m) {
        return 0;
    }
    let ppm = s.px_per_m;
    let mut items: Vec<Pave> = Vec::new();
    let mut drawn = 0;
    for (road, sw) in s.roads.iter().zip(s.sidewalks) {
        if road.centre.len() < 2 || !sw.any() {
            continue;
        }
        let (l, r) = road_ext(road, s.left_hand);
        // From the centre line out, so no gap opens between the sidewalk and
        // the asphalt where the lanes round a bend differently.
        if let Some(w) = sw.left {
            items.push(Pave::strip(&road.centre, -(l + w) * ppm, 0.0, CONCRETE));
        }
        if let Some(w) = sw.right {
            items.push(Pave::strip(&road.centre, 0.0, (r + w) * ppm, CONCRETE));
        }
        drawn += 1;
    }
    let under: Vec<&PathWay> = s.paths.iter().filter(|p| !p.style.bridge).collect();
    drawn += path_items(&under, ppm, &mut items);
    c.stage("pavement");
    paint_pavement(c, &items);
    paint_treads(c, &under, ppm);
    drawn
}

/// Over the roads: paths on bridges, then crossing markings. Paint after
/// the lanes. Returns how many bridges and crossings were drawn.
pub fn paint_over(c: &mut dyn Canvas, s: &Streets) -> usize {
    if !visible(s.px_per_m) {
        return 0;
    }
    let ppm = s.px_per_m;
    let mut drawn = 0;
    let bridges: Vec<&PathWay> = s.paths.iter().filter(|p| p.style.bridge).collect();
    if !bridges.is_empty() {
        let mut items = Vec::new();
        drawn += path_items(&bridges, ppm, &mut items);
        c.stage("bridge");
        paint_pavement(c, &items);
        paint_treads(c, &bridges, ppm);
    }
    let asphalt: Vec<Area> = s
        .roads
        .iter()
        .filter(|w| w.centre.len() >= 2)
        .map(|w| {
            let (l, r) = road_ext(w, s.left_hand);
            Area::new(strip(&w.centre, -l * ppm, r * ppm))
        })
        .collect();
    c.stage("crossing");
    for m in crossing_marks(s) {
        if paint_mark(c, &m, &asphalt, ppm) {
            drawn += 1;
        }
    }
    drawn
}

/// A piece of pavement, drawn with a darker outline.
struct Pave {
    line: Vec<V>,
    /// For a strip, px right of `line` (negative: left); for a disc (`line`
    /// is its centre), its radius in `to`.
    from: f32,
    to: f32,
    disc: bool,
    fill: u32,
}

impl Pave {
    fn strip(line: &[V], from: f32, to: f32, fill: u32) -> Pave {
        Pave {
            line: line.to_vec(),
            from,
            to,
            disc: false,
            fill,
        }
    }

    fn disc(c: V, r: f32, fill: u32) -> Pave {
        Pave {
            line: vec![c],
            from: 0.0,
            to: r,
            disc: true,
            fill,
        }
    }

    /// The outline, `grow` px bigger all round.
    fn poly(&self, grow: f32) -> Vec<V> {
        if self.disc {
            return disc(self.line[0], self.to + grow);
        }
        strip(
            &extend_ends(&self.line, grow),
            self.from - grow,
            self.to + grow,
        )
    }
}

const OUTLINE_PX: f32 = 1.0;

/// Every piece's outline first and then every fill, so pieces that touch
/// read as one surface with one outline.
fn paint_pavement(c: &mut dyn Canvas, items: &[Pave]) {
    for p in items {
        c.fill(&p.poly(OUTLINE_PX), darker(p.fill));
    }
    for p in items {
        c.fill(&p.poly(0.0), p.fill);
    }
}

/// Strips for `paths`, with a disc at every join between them and at sharp
/// bends, so they meet and turn without notches. Returns how many paths.
fn path_items(paths: &[&PathWay], ppm: f32, items: &mut Vec<Pave>) -> usize {
    // How many of these paths touch each node, and the widest of them.
    let mut at: HashMap<NodeId, (usize, f32)> = HashMap::new();
    for p in paths {
        let half = p.style.width_m * ppm / 2.0;
        for n in &p.nodes {
            let e = at.entry(*n).or_insert((0, 0.0));
            e.0 += 1;
            e.1 = e.1.max(half);
        }
    }
    let mut drawn = 0;
    let mut joined: HashSet<NodeId> = HashSet::new();
    for p in paths {
        if p.centre.len() < 2 || p.centre.len() != p.nodes.len() {
            continue;
        }
        let half = p.style.width_m * ppm / 2.0;
        items.push(Pave::strip(&p.centre, -half, half, p.style.fill));
        for (i, (&v, n)) in p.centre.iter().zip(&p.nodes).enumerate() {
            let join = at
                .get(n)
                .filter(|e| e.0 > 1 && joined.insert(*n))
                .map(|e| e.1);
            let sharp = (i > 0 && i + 1 < p.centre.len())
                .then(|| turn(p.centre[i - 1], v, p.centre[i + 1]))
                .is_some_and(|t| t > 0.6);
            if let Some(r) = join.or(sharp.then_some(half)) {
                items.push(Pave::disc(v, r, p.style.fill));
            }
        }
        drawn += 1;
    }
    drawn
}

/// Tread lines across steps.
fn paint_treads(c: &mut dyn Canvas, paths: &[&PathWay], ppm: f32) {
    let step = (0.4 * ppm).max(3.0);
    for p in paths.iter().filter(|p| p.style.kind == PathKind::Steps) {
        if p.centre.len() < 2 {
            continue;
        }
        let half = p.style.width_m * ppm / 2.0 * 0.9;
        let cum = cumulative(&p.centre);
        let total = *cum.last().unwrap_or(&0.0);
        let colour = darker(p.style.fill);
        let mut s = step / 2.0;
        while s < total {
            let (at, dir) = sample(&p.centre, &cum, s);
            let n = V(-dir.1, dir.0).mul(half);
            c.stroke(&[at.sub(n), at.add(n)], 1.0, colour);
            s += step;
        }
    }
}

/// A stretch of path marked as a crossing.
struct Mark {
    line: Vec<V>,
    /// Across the line, in px.
    width: f32,
    markings: Markings,
    /// Only drawn on a road's asphalt; else, when it's over none, drawn
    /// along its whole length (a crossing way over a road not drawn with
    /// lanes).
    only_on_road: bool,
}

/// The crossings to mark: crossing ways, the segments of other paths either
/// side of a crossing node, and crossing nodes on roads no path goes
/// through (across the road, a crosswalk wide).
fn crossing_marks(s: &Streets) -> Vec<Mark> {
    let ppm = s.px_per_m;
    let mut out = Vec::new();
    for p in s.paths {
        if p.centre.len() < 2 || p.centre.len() != p.nodes.len() {
            continue;
        }
        let node_marks = |n: &NodeId| {
            s.crossing_nodes
                .get(n)
                .map(|m| m.unwrap_or(Markings::Zebra))
        };
        if p.style.crossing {
            let m = p
                .style
                .markings
                .or_else(|| {
                    p.nodes
                        .iter()
                        .find_map(|n| s.crossing_nodes.get(n).copied().flatten())
                })
                .unwrap_or(Markings::Zebra);
            out.push(Mark {
                line: p.centre.clone(),
                width: p.style.width_m * ppm,
                markings: m,
                only_on_road: false,
            });
            continue;
        }
        for (i, n) in p.nodes.iter().enumerate() {
            let Some(m) = node_marks(n) else { continue };
            let (a, b) = (i.saturating_sub(1), (i + 1).min(p.centre.len() - 1));
            out.push(Mark {
                line: p.centre[a..=b].to_vec(),
                width: CROSSING_M * ppm,
                markings: m,
                only_on_road: true,
            });
        }
    }
    let on_paths: HashSet<NodeId> = s
        .paths
        .iter()
        .flat_map(|p| p.nodes.iter().copied())
        .collect();
    let mut done: HashSet<NodeId> = HashSet::new();
    for w in s.roads {
        if w.centre.len() < 2 || w.centre.len() != w.nodes.len() {
            continue;
        }
        let (l, r) = road_ext(w, s.left_hand);
        for (i, n) in w.nodes.iter().enumerate() {
            let Some(m) = s.crossing_nodes.get(n) else {
                continue;
            };
            if on_paths.contains(n) || !done.insert(*n) {
                continue;
            }
            let prev = w.centre[i.saturating_sub(1)];
            let next = w.centre[(i + 1).min(w.centre.len() - 1)];
            let d = unit(next.sub(prev));
            // Right of travel on a y-down screen, as `offset_polyline`.
            let right = V(-d.1, d.0);
            let at = w.centre[i];
            out.push(Mark {
                line: vec![at.sub(right.mul(l * ppm)), at.add(right.mul(r * ppm))],
                width: CROSSING_M * ppm,
                markings: m.unwrap_or(Markings::Zebra),
                only_on_road: true,
            });
        }
    }
    out
}

/// Paint one crossing, in bar-length pieces along it: asphalt (over the lane
/// lines), then its markings. Pieces off the asphalt are left out. Returns
/// whether anything was painted.
fn paint_mark(c: &mut dyn Canvas, m: &Mark, asphalt: &[Area], ppm: f32) -> bool {
    if m.markings == Markings::Unmarked {
        return false;
    }
    let cum = cumulative(&m.line);
    let total = *cum.last().unwrap_or(&0.0);
    if total <= 0.0 {
        return false;
    }
    let piece = BAR_M * ppm;
    let fine = piece < 1.5;
    let piece = piece.max(1.0);
    let n = (total / piece).ceil() as usize;
    let mid = |k: usize| point_at(&m.line, &cum, ((k as f32 + 0.5) * piece).min(total));
    let on_road = |p: V| asphalt.iter().any(|a| a.contains(p));
    let clip = m.only_on_road || (0..n).any(|k| on_road(mid(k)));
    let half = m.width / 2.0;
    let line_w = (0.2 * ppm).max(1.0);
    let mut any = false;
    for k in 0..n {
        if clip && !on_road(mid(k)) {
            continue;
        }
        let (s0, s1) = (k as f32 * piece, ((k + 1) as f32 * piece).min(total));
        let seg = sub_line(&m.line, &cum, s0, s1);
        c.fill(&strip(&seg, -half, half), ASPHALT);
        let bar = k % 2 == 0;
        match m.markings {
            Markings::Zebra | Markings::Ladder if fine => {
                c.fill(&strip(&seg, -half, half), MARKING_FAINT)
            }
            Markings::Zebra | Markings::Ladder if bar => c.fill(&strip(&seg, -half, half), MARKING),
            Markings::Surface => c.fill(&strip(&seg, -half, half), SURFACE_MARKING),
            _ => {}
        }
        let edges = match m.markings {
            Markings::Lines | Markings::Ladder => true,
            Markings::Dashes => bar,
            _ => false,
        };
        if edges {
            for side in [-1.0f32, 1.0] {
                c.stroke(
                    &offset_polyline(&seg, side * (half - line_w / 2.0)),
                    line_w,
                    MARKING,
                );
            }
        }
        any = true;
    }
    any
}

/// A polygon to test points against, with its bounding box.
struct Area {
    poly: Vec<V>,
    lo: V,
    hi: V,
}

impl Area {
    fn new(poly: Vec<V>) -> Area {
        let mut lo = V(f32::MAX, f32::MAX);
        let mut hi = V(f32::MIN, f32::MIN);
        for p in &poly {
            lo = V(lo.0.min(p.0), lo.1.min(p.1));
            hi = V(hi.0.max(p.0), hi.1.max(p.1));
        }
        Area { poly, lo, hi }
    }

    /// Even-odd point in polygon.
    fn contains(&self, p: V) -> bool {
        if p.0 < self.lo.0 || p.0 > self.hi.0 || p.1 < self.lo.1 || p.1 > self.hi.1 {
            return false;
        }
        let mut inside = false;
        let n = self.poly.len();
        for i in 0..n {
            let (a, b) = (self.poly[i], self.poly[(i + 1) % n]);
            if (a.1 > p.1) != (b.1 > p.1) {
                let x = a.0 + (p.1 - a.1) / (b.1 - a.1) * (b.0 - a.0);
                if p.0 < x {
                    inside = !inside;
                }
            }
        }
        inside
    }
}

/// `c` a third darker, for outlines.
fn darker(c: u32) -> u32 {
    let ch = |shift: u32| ((((c >> shift) & 0xFF) as f32) * 0.66) as u32;
    (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

fn unit(d: V) -> V {
    d.mul(1.0 / d.0.hypot(d.1).max(1e-6))
}

/// How sharply a line turns at `b`, in radians.
fn turn(a: V, b: V, c: V) -> f32 {
    let (u, v) = (unit(b.sub(a)), unit(c.sub(b)));
    (u.0 * v.0 + u.1 * v.1).clamp(-1.0, 1.0).acos()
}

/// The polygon between two offset lines of the same polyline.
fn strip(line: &[V], from: f32, to: f32) -> Vec<V> {
    let mut poly = offset_polyline(line, from);
    let mut back = offset_polyline(line, to);
    back.reverse();
    poly.extend(back);
    poly
}

/// `line` with both ends pushed `by` px further out along it.
fn extend_ends(line: &[V], by: f32) -> Vec<V> {
    let mut out = line.to_vec();
    let n = out.len();
    if n < 2 || by == 0.0 {
        return out;
    }
    out[0] = line[0].add(unit(line[0].sub(line[1])).mul(by));
    out[n - 1] = line[n - 1].add(unit(line[n - 1].sub(line[n - 2])).mul(by));
    out
}

fn disc(c: V, r: f32) -> Vec<V> {
    (0..20)
        .map(|i| {
            let t = i as f32 / 20.0 * std::f32::consts::TAU;
            V(c.0 + r * t.cos(), c.1 + r * t.sin())
        })
        .collect()
}

/// Cumulative arc length at each vertex.
fn cumulative(line: &[V]) -> Vec<f32> {
    let mut cum = vec![0.0];
    for w in line.windows(2) {
        let d = w[1].sub(w[0]);
        cum.push(cum.last().unwrap() + d.0.hypot(d.1));
    }
    cum
}

/// The point at arc length `s` along `line`.
fn point_at(line: &[V], cum: &[f32], s: f32) -> V {
    sample(line, cum, s).0
}

/// The point at arc length `s` along `line`, and the line's direction there.
fn sample(line: &[V], cum: &[f32], s: f32) -> (V, V) {
    let i = cum.partition_point(|&c| c <= s).clamp(1, line.len() - 1);
    let span = (cum[i] - cum[i - 1]).max(1e-6);
    let t = ((s - cum[i - 1]) / span).clamp(0.0, 1.0);
    let d = line[i].sub(line[i - 1]);
    (line[i - 1].add(d.mul(t)), unit(d))
}

/// The part of `line` between arc lengths `s0` and `s1`.
fn sub_line(line: &[V], cum: &[f32], s0: f32, s1: f32) -> Vec<V> {
    let mut out = vec![point_at(line, cum, s0)];
    out.extend(
        (0..line.len())
            .filter(|&i| cum[i] > s0 && cum[i] < s1)
            .map(|i| line[i]),
    );
    out.push(point_at(line, cum, s1));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lanes::LaneConfig;
    use crate::road_paint::SvgCanvas;

    fn tags(pairs: &[(&str, &str)]) -> Tags {
        let mut t = Tags::new();
        for (k, v) in pairs {
            t.insert(*k, *v);
        }
        t
    }

    #[test]
    fn path_kinds_and_widths_come_from_the_tags() {
        let s = read_path(&tags(&[("highway", "footway"), ("footway", "sidewalk")])).unwrap();
        assert_eq!(s.kind, PathKind::Sidewalk);
        assert!(!s.crossing);
        assert_eq!(s.width_m, 1.8);
        let s = read_path(&tags(&[("highway", "footway"), ("footway", "crossing")])).unwrap();
        assert!(s.crossing);
        assert_eq!(s.width_m, CROSSING_M);
        let s = read_path(&tags(&[("highway", "cycleway"), ("width", "3.5 m")])).unwrap();
        assert_eq!(
            (s.kind, s.width_m, s.fill),
            (PathKind::Cycleway, 3.5, CYCLEWAY)
        );
        let s = read_path(&tags(&[("highway", "path"), ("surface", "asphalt")])).unwrap();
        assert_eq!(s.fill, PAVED_PATH);
        assert_eq!(
            read_path(&tags(&[("highway", "path")])).unwrap().fill,
            UNPAVED
        );
        assert!(
            read_path(&tags(&[("highway", "steps"), ("bridge", "yes")]))
                .unwrap()
                .bridge
        );
        // Not drawn: roads, areas, tunnels.
        assert!(read_path(&tags(&[("highway", "residential")])).is_none());
        assert!(read_path(&tags(&[("highway", "pedestrian"), ("area", "yes")])).is_none());
        assert!(read_path(&tags(&[("highway", "footway"), ("tunnel", "yes")])).is_none());
    }

    #[test]
    fn widths_read_metres_and_feet() {
        assert_eq!(parse_width("2"), Some(2.0));
        assert_eq!(parse_width("2.5m"), Some(2.5));
        assert_eq!(parse_width(" 3 m "), Some(3.0));
        assert!((parse_width("10'").unwrap() - 3.048).abs() < 1e-4);
        assert!((parse_width("10 ft").unwrap() - 3.048).abs() < 1e-4);
        assert_eq!(parse_width("wide"), None);
        assert_eq!(parse_width("0"), None);
    }

    #[test]
    fn crossing_markings_read_the_new_and_old_tags() {
        let m = |p: &[(&str, &str)]| markings(&tags(p));
        assert_eq!(m(&[("crossing:markings", "zebra")]), Some(Markings::Zebra));
        assert_eq!(m(&[("crossing:markings", "yes")]), Some(Markings::Zebra));
        assert_eq!(
            m(&[("crossing:markings", "ladder:skewed")]),
            Some(Markings::Ladder)
        );
        assert_eq!(m(&[("crossing:markings", "lines")]), Some(Markings::Lines));
        assert_eq!(
            m(&[("crossing:markings", "dashes")]),
            Some(Markings::Dashes)
        );
        assert_eq!(
            m(&[("crossing:markings", "surface")]),
            Some(Markings::Surface)
        );
        assert_eq!(m(&[("crossing:markings", "no")]), Some(Markings::Unmarked));
        // The new tag wins over the old.
        assert_eq!(
            m(&[("crossing:markings", "lines"), ("crossing", "zebra")]),
            Some(Markings::Lines)
        );
        assert_eq!(m(&[("crossing", "marked")]), Some(Markings::Zebra));
        assert_eq!(m(&[("crossing", "uncontrolled")]), Some(Markings::Zebra));
        assert_eq!(m(&[("crossing", "traffic_signals")]), Some(Markings::Lines));
        assert_eq!(m(&[("crossing", "unmarked")]), Some(Markings::Unmarked));
        assert_eq!(m(&[("crossing_ref", "zebra")]), Some(Markings::Zebra));
        assert_eq!(m(&[("highway", "crossing")]), None);
    }

    #[test]
    fn sidewalks_read_each_side_with_the_most_specific_tag_winning() {
        let sw = |p: &[(&str, &str)]| {
            let mut all = vec![("highway", "residential")];
            all.extend_from_slice(p);
            Sidewalks::read(&tags(&all))
        };
        assert_eq!(
            sw(&[("sidewalk", "both")]),
            Sidewalks {
                left: Some(1.8),
                right: Some(1.8)
            }
        );
        assert_eq!(sw(&[("sidewalk", "yes")]).left, Some(1.8));
        assert_eq!(
            sw(&[("sidewalk", "right")]),
            Sidewalks {
                left: None,
                right: Some(1.8)
            }
        );
        assert_eq!(
            sw(&[("sidewalk", "left")]),
            Sidewalks {
                left: Some(1.8),
                right: None
            }
        );
        assert!(!sw(&[("sidewalk", "separate")]).any());
        assert!(!sw(&[("sidewalk", "no")]).any());
        assert!(!sw(&[]).any());
        assert_eq!(
            sw(&[("sidewalk:both", "yes"), ("sidewalk:left", "no")]),
            Sidewalks {
                left: None,
                right: Some(1.8)
            }
        );
        assert_eq!(
            sw(&[("sidewalk:right", "yes"), ("sidewalk:right:width", "3")]).right,
            Some(3.0)
        );
        assert_eq!(
            sw(&[("sidewalk", "both"), ("sidewalk:width", "2.5")]),
            Sidewalks {
                left: Some(2.5),
                right: Some(2.5)
            }
        );
        // Only roads have sidewalks drawn this way.
        assert!(!Sidewalks::read(&tags(&[("highway", "footway"), ("sidewalk", "both")])).any());
    }

    fn road(ids: &[i64], pts: &[(f32, f32)], t: &[(&str, &str)]) -> LaneWay {
        LaneWay {
            nodes: ids.iter().map(|&i| NodeId(i)).collect(),
            centre: pts.iter().map(|&(x, y)| V(x, y)).collect(),
            cfg: LaneConfig::read(&tags(t)),
            circles: Vec::new(),
        }
    }

    fn path(ids: &[i64], pts: &[(f32, f32)], t: &[(&str, &str)]) -> PathWay {
        PathWay {
            nodes: ids.iter().map(|&i| NodeId(i)).collect(),
            centre: pts.iter().map(|&(x, y)| V(x, y)).collect(),
            style: read_path(&tags(t)).unwrap(),
        }
    }

    fn count_fills(svg: &SvgCanvas, colour: u32) -> usize {
        svg.body.matches(&format!("fill=\"#{colour:06X}\"")).count()
    }

    #[test]
    fn a_sidewalk_reaches_past_the_road_edge_by_its_width() {
        // A 1+1 road (6 m) along y = 100, sidewalk on its right (below on
        // screen, travelling east), 4 px per metre.
        let roads = [road(
            &[1, 2],
            &[(0.0, 100.0), (200.0, 100.0)],
            &[
                ("highway", "residential"),
                ("lanes", "2"),
                ("sidewalk", "right"),
            ],
        )];
        let sw = [Sidewalks::read(&tags(&[
            ("highway", "residential"),
            ("sidewalk", "right"),
        ]))];
        let nodes = HashMap::new();
        let s = Streets {
            roads: &roads,
            sidewalks: &sw,
            paths: &[],
            crossing_nodes: &nodes,
            left_hand: false,
            px_per_m: 4.0,
        };
        let mut c = SvgCanvas::default();
        assert_eq!(paint_under(&mut c, &s), 1);
        let max_y = c.points.iter().map(|p| p.1).fold(f32::MIN, f32::max);
        let min_y = c.points.iter().map(|p| p.1).fold(f32::MAX, f32::min);
        // (3 m road half + 1.8 m) x 4 px, plus the 1 px outline.
        assert!(
            (max_y - (100.0 + 4.8 * 4.0 + OUTLINE_PX)).abs() < 0.01,
            "{max_y}"
        );
        // Nothing on the left.
        assert!(min_y >= 100.0 - OUTLINE_PX - 0.01, "{min_y}");
    }

    #[test]
    fn a_zebra_crossing_way_is_marked_only_on_the_road() {
        // A 1+1 road along y = 100 (6 m = 24 px wide at 4 px/m), a crossing
        // way from y = 60 to y = 140 through its node 2.
        let roads = [road(
            &[1, 2, 3],
            &[(0.0, 100.0), (100.0, 100.0), (200.0, 100.0)],
            &[("highway", "residential"), ("lanes", "2")],
        )];
        let paths = [path(
            &[10, 2, 11],
            &[(100.0, 60.0), (100.0, 100.0), (100.0, 140.0)],
            &[
                ("highway", "footway"),
                ("footway", "crossing"),
                ("crossing:markings", "zebra"),
            ],
        )];
        let nodes = HashMap::from([(NodeId(2), Some(Markings::Zebra))]);
        let s = Streets {
            roads: &roads,
            sidewalks: &[Sidewalks::default()],
            paths: &paths,
            crossing_nodes: &nodes,
            left_hand: false,
            px_per_m: 4.0,
        };
        let mut c = SvgCanvas::default();
        assert_eq!(paint_over(&mut c, &s), 1);
        // 24 px of road in 2.4 px pieces: 10 pieces, every other one a bar.
        assert_eq!(count_fills(&c, ASPHALT), 10);
        assert_eq!(count_fills(&c, MARKING), 5);
        // Nothing beyond the road's edges (plus a piece's half).
        assert!(c.points.iter().all(|p| (p.1 - 100.0).abs() <= 12.0 + 2.5));
    }

    #[test]
    fn a_crossing_node_with_no_path_is_marked_across_the_road() {
        let roads = [road(
            &[1, 2, 3],
            &[(0.0, 100.0), (100.0, 100.0), (200.0, 100.0)],
            &[("highway", "primary"), ("lanes", "4")],
        )];
        let nodes = HashMap::from([(NodeId(2), Some(Markings::Lines))]);
        let s = Streets {
            roads: &roads,
            sidewalks: &[Sidewalks::default()],
            paths: &[],
            crossing_nodes: &nodes,
            left_hand: false,
            px_per_m: 4.0,
        };
        let mut c = SvgCanvas::default();
        assert_eq!(paint_over(&mut c, &s), 1);
        // Across the whole 12 m road and a crosswalk wide along it.
        let ys: Vec<f32> = c.points.iter().map(|p| p.1).collect();
        let xs: Vec<f32> = c.points.iter().map(|p| p.0).collect();
        let span = |v: &[f32]| {
            v.iter().fold(f32::MIN, |a, &b| a.max(b)) - v.iter().fold(f32::MAX, |a, &b| a.min(b))
        };
        assert!(
            span(&ys) > 40.0 && span(&ys) <= 48.0 + 0.01,
            "{}",
            span(&ys)
        );
        assert!((span(&xs) - CROSSING_M * 4.0).abs() < 0.01, "{}", span(&xs));
        // Lines only: no bars.
        assert_eq!(count_fills(&c, MARKING), 0);
        assert!(c.body.contains("stroke=\"#F4F4F4\""));
    }

    #[test]
    fn an_unmarked_crossing_paints_nothing() {
        let roads = [road(
            &[1, 2, 3],
            &[(0.0, 100.0), (100.0, 100.0), (200.0, 100.0)],
            &[("highway", "residential"), ("lanes", "2")],
        )];
        let nodes = HashMap::from([(NodeId(2), Some(Markings::Unmarked))]);
        let s = Streets {
            roads: &roads,
            sidewalks: &[Sidewalks::default()],
            paths: &[],
            crossing_nodes: &nodes,
            left_hand: false,
            px_per_m: 4.0,
        };
        let mut c = SvgCanvas::default();
        assert_eq!(paint_over(&mut c, &s), 0);
        assert!(c.body.is_empty());
    }

    #[test]
    fn paths_join_with_a_disc_and_bridges_go_over_the_roads() {
        let paths = [
            path(
                &[1, 2],
                &[(0.0, 0.0), (100.0, 0.0)],
                &[("highway", "footway")],
            ),
            path(
                &[2, 3],
                &[(100.0, 0.0), (100.0, 100.0)],
                &[("highway", "footway")],
            ),
            path(
                &[4, 5],
                &[(0.0, 50.0), (200.0, 50.0)],
                &[("highway", "footway"), ("bridge", "yes")],
            ),
        ];
        let nodes = HashMap::new();
        let s = Streets {
            roads: &[],
            sidewalks: &[],
            paths: &paths,
            crossing_nodes: &nodes,
            left_hand: false,
            px_per_m: 4.0,
        };
        let mut under = SvgCanvas::default();
        assert_eq!(paint_under(&mut under, &s), 2);
        // Two strips and the join's disc, each outlined then filled.
        assert_eq!(count_fills(&under, CONCRETE), 3);
        assert_eq!(count_fills(&under, darker(CONCRETE)), 3);
        let mut over = SvgCanvas::default();
        assert_eq!(paint_over(&mut over, &s), 1);
        assert_eq!(count_fills(&over, CONCRETE), 1);
    }

    #[test]
    fn nothing_is_drawn_below_the_zoom_gate() {
        let paths = [path(
            &[1, 2],
            &[(0.0, 0.0), (100.0, 0.0)],
            &[("highway", "footway")],
        )];
        let nodes = HashMap::new();
        let s = Streets {
            roads: &[],
            sidewalks: &[],
            paths: &paths,
            crossing_nodes: &nodes,
            left_hand: false,
            px_per_m: 1.0,
        };
        let mut c = SvgCanvas::default();
        assert_eq!(paint_under(&mut c, &s), 0);
        assert!(c.body.is_empty());
    }
}
