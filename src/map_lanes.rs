//! Drawing a road's lanes on the map itself, at metric widths, from the lane
//! tags (`lanes`, `lanes:forward/backward`, `turn:lanes*`, `*:lanes`).
//!
//! The layout comes from [`LaneConfig`], the same model the side panel's
//! Lanes section edits, and the glyphs and colours from [`crate::road_paint`],
//! so the panel and the map match. Geometry here is pure (screen-space
//! polylines in, polygons out) so it is unit-tested; [`paint_way`] is the only
//! part that touches the window.

use gpui::{Pixels, Point, Window};

use crate::ids::NodeId;
use crate::lanes::{
    parking_is_physical, Arrow, Category, CycleDir, CycleKind, CycleSide, DirLanes, Group,
    LaneConfig, ParkingSide, Side,
};
use crate::road_paint::{
    bike_glyph_on, lane_glyph_on, lane_glyph_sized_on, Canvas, WindowCanvas, ARROW, ASPHALT,
    CENTRE_LINE, LANE_LINE, V,
};
use crate::tags::Tags;
use std::collections::HashMap;

/// Width of one lane on the ground, in metres.
pub const LANE_WIDTH_M: f32 = 3.0;
/// Lanes narrower than this on screen are not drawn: the road keeps its
/// ordinary stroke. This is the zoom gate (about zoom 18 at mid latitudes).
pub const MIN_LANE_PX: f32 = 5.0;

/// Whether the tags carry any lane information worth drawing. Roads with an
/// unknown lane count keep rendering as they do without this feature.
pub fn has_lane_tags(tags: &Tags) -> bool {
    crate::lanes::is_road(tags)
        && [
            "lanes",
            "lanes:forward",
            "lanes:backward",
            "lanes:both_ways",
        ]
        .iter()
        .any(|k| tags.get(k).is_some())
}

/// Width of a painted cycle lane, of a cycle track, and of the kerb strip
/// between a track and the carriageway, in metres.
pub const CYCLE_LANE_M: f32 = 1.5;
pub const CYCLE_TRACK_M: f32 = 2.0;
pub const KERB_STRIP_M: f32 = 0.6;

/// Fill of a cycle lane or track, and of the strip separating a track.
pub const BIKE_TINT: u32 = 0x4E9B63;
pub const KERB_STRIP: u32 = 0xB9BDB2;

/// Depth of a parking bay on the ground, by orientation, in metres.
pub const PARKING_PARALLEL_M: f32 = 2.0;
pub const PARKING_DIAGONAL_M: f32 = 4.0;
pub const PARKING_PERPENDICULAR_M: f32 = 5.0;
/// Spacing of the stall ticks along a bay, in metres.
const STALL_M: f32 = 5.5;
/// Fewest pixels between stall ticks: zoomed out further than this a bay is
/// drawn plain, as ticks would only be a comb of noise.
const MIN_STALL_PX: f32 = 18.0;
/// How far parking stops short of a junction, in metres: the usual no-parking
/// zone before a corner, which keeps the crossing in view.
pub const PARKING_SETBACK_M: f32 = 5.0;

/// Fill of a parking bay: asphalt a shade lighter than the traffic lanes.
pub const PARKING_TINT: u32 = 0x6B7279;
/// A `street_side` bay: paved apart from the carriageway, lighter again.
pub const PARKING_BAY_TINT: u32 = 0x868B91;
/// Parking on the pavement (`on_kerb`, `half_on_kerb`): the pavement's colour.
pub const PARKING_KERB_TINT: u32 = crate::map_paths::CONCRETE;

/// What a [`Band`] across the road is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BandKind {
    /// A side's parking bay (`parking:<side>`), by orientation.
    Parking(ParkingShape, Place),
    /// A lane of the band's group; `bike` when its per-lane tags make it a
    /// cycle lane (drawn narrower, behind a solid line).
    Lane { bike: bool },
    /// A side's cycle lane or track (`cycleway:<side>`), outside the lanes.
    Cycle(CycleSide),
    /// The kerb between the carriageway and a cycle track.
    Kerb,
}

/// How cars stand in a parking bay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParkingShape {
    Parallel,
    Diagonal,
    Perpendicular,
}

impl ParkingShape {
    pub fn depth_m(self) -> f32 {
        match self {
            ParkingShape::Parallel => PARKING_PARALLEL_M,
            ParkingShape::Diagonal => PARKING_DIAGONAL_M,
            ParkingShape::Perpendicular => PARKING_PERPENDICULAR_M,
        }
    }
}

/// Where a parking bay stands relative to the carriageway (`parking:<side>`
/// values).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// `lane`, `shoulder`, `yes`: on the asphalt, inside the road's width.
    Road,
    /// `street_side`: a paved bay beside the carriageway, set off by a kerb.
    Bay,
    /// `half_on_kerb`: straddles the carriageway's edge, half on the pavement.
    HalfKerb,
    /// `on_kerb`: entirely on the pavement.
    Kerb,
}

impl Place {
    fn of(kind: &str) -> Place {
        match kind {
            "street_side" => Place::Bay,
            "half_on_kerb" => Place::HalfKerb,
            "on_kerb" => Place::Kerb,
            _ => Place::Road,
        }
    }
}

/// The bay a side's parking tags draw, if vehicles stand beside the road.
fn parking_bay(p: &ParkingSide) -> Option<(ParkingShape, Place)> {
    if !parking_is_physical(&p.kind) {
        return None;
    }
    let shape = match p.orientation.as_str() {
        "diagonal" => ParkingShape::Diagonal,
        "perpendicular" => ParkingShape::Perpendicular,
        _ => ParkingShape::Parallel,
    };
    Some((shape, Place::of(&p.kind)))
}

/// How deep a side's parking bay is on the map, in metres, if it has one.
pub fn parking_depth_m(p: &ParkingSide) -> Option<f32> {
    parking_bay(p).map(|(shape, _)| shape.depth_m())
}

impl BandKind {
    fn is_parking(self) -> bool {
        matches!(self, BandKind::Parking(..))
    }

    fn is_bike(self) -> bool {
        matches!(self, BandKind::Lane { bike: true } | BandKind::Cycle(_))
    }
}

/// One drawn lane, left to right across the way (looking along its node
/// order): `from`/`to` are metres to the *right* of the centre line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Band {
    /// The direction it carries ([`Group::Forward`] for a cycle lane both
    /// ways, and for a kerb).
    pub group: Group,
    /// Index within its group, as the driver sees it (leftmost first); only
    /// meaningful for [`BandKind::Lane`].
    pub lane: usize,
    pub from: f32,
    pub to: f32,
    pub kind: BandKind,
}

/// Where the asphalt ends on each side, in metres right of the centre line
/// (the left edge is negative). The outermost band's outer edge, except that
/// parking on the pavement stands outside the road: `on_kerb` parking does
/// not widen it, and `half_on_kerb` parking widens it by half its depth.
pub fn asphalt_edges(bands: &[Band]) -> (f32, f32) {
    let edge = |b: &Band, outer: f32, inner: f32| match b.kind {
        BandKind::Parking(_, Place::Kerb) => inner,
        BandKind::Parking(_, Place::HalfKerb) => (outer + inner) / 2.0,
        _ => outer,
    };
    match (bands.first(), bands.last()) {
        (Some(f), Some(l)) => (edge(f, f.from, f.to), edge(l, l.to, l.from)),
        _ => (0.0, 0.0),
    }
}

/// What a click on a road's drawn bands can choose: a traffic lane (its
/// direction group and index within it), or a side's parking bay or cycle
/// lane or track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    Lane(Group, usize),
    Parking(Side),
    Cycle(Side),
}

impl Band {
    /// The side of the way a band outside the traffic lanes is on, looking
    /// along the node order (bands are measured to the right of the line).
    pub fn side(&self) -> Side {
        if self.from + self.to < 0.0 {
            Side::Left
        } else {
            Side::Right
        }
    }

    /// What a click on this band chooses, if anything: a lane, a parking
    /// bay or a cycle lane or track (not the kerb strip before a track).
    pub fn pick(&self) -> Option<Pick> {
        match self.kind {
            BandKind::Lane { .. } => Some(Pick::Lane(self.group, self.lane)),
            BandKind::Parking(..) => Some(Pick::Parking(self.side())),
            BandKind::Cycle(_) => Some(Pick::Cycle(self.side())),
            BandKind::Kerb => None,
        }
    }
}

/// The traffic lane of `cfg` under screen point `p`, as its direction group
/// and index within it, for a way whose centre line is `centre` (screen
/// pixels). `None` when `p` is off the road, or over a parking bay, cycle
/// lane or kerb rather than a traffic lane (see [`pick_at`] for those).
///
/// Uses the nearest part of the centre line, so at a bend the lanes are
/// measured square to the line rather than along the mitred edges; close
/// enough for picking.
pub fn lane_at(
    centre: &[V],
    cfg: &LaneConfig,
    left_hand: bool,
    px_per_m: f32,
    p: V,
) -> Option<(Group, usize)> {
    match pick_at(centre, cfg, left_hand, px_per_m, p) {
        Some(Pick::Lane(group, lane)) => Some((group, lane)),
        _ => None,
    }
}

/// What is drawn under screen point `p` for a way whose centre line is
/// `centre`: a traffic lane, a parking bay or a cycle lane or track. `None`
/// off the road, and over the kerb strip beside a cycle track. Measured as
/// for [`lane_at`].
pub fn pick_at(
    centre: &[V],
    cfg: &LaneConfig,
    left_hand: bool,
    px_per_m: f32,
    p: V,
) -> Option<Pick> {
    if px_per_m <= 0.0 {
        return None;
    }
    // Signed distance to the nearest segment, positive to the right of the
    // way's direction (on a y-down screen, `(-dy, dx)` is the right).
    let mut best: Option<(f32, f32)> = None;
    for w in centre.windows(2) {
        let d = w[1].sub(w[0]);
        let len2 = d.0 * d.0 + d.1 * d.1;
        if len2 <= f32::EPSILON {
            continue;
        }
        let t = (((p.0 - w[0].0) * d.0 + (p.1 - w[0].1) * d.1) / len2).clamp(0.0, 1.0);
        let q = w[0].add(d.mul(t));
        let off = p.sub(q);
        let dist = off.0.hypot(off.1);
        let len = len2.sqrt();
        let side = (off.0 * -d.1 + off.1 * d.0) / len;
        // Past the end of the way (nearest point clamped to the end): the
        // road's asphalt doesn't reach there.
        if dist - side.abs() > 1.0 {
            continue;
        }
        if best.is_none_or(|(b, _)| dist < b) {
            best = Some((dist, side));
        }
    }
    let (_, side_px) = best?;
    let x = side_px / px_per_m;
    bands(cfg, left_hand)
        .into_iter()
        .find(|b| x >= b.from && x < b.to)
        .and_then(|b| b.pick())
}

/// Pixels per ground metre at the middle of the view: a Mercator metre is
/// `1 / cos(lat)` ground metres long.
pub fn px_per_ground_metre(viewport: &crate::viewport::Viewport) -> f32 {
    let view = viewport.mercator_view_bounds();
    let (ppm_x, _) = viewport.projector().pixels_per_meter();
    let mid_y = (view.2 + view.3) / 2.0;
    let lat = (mid_y / 6_378_137.0).sinh().atan();
    (ppm_x / lat.cos()) as f32
}

/// Whether a lane's per-lane tags make it a cycle lane.
pub fn is_bike_lane(d: &DirLanes, lane: usize) -> bool {
    let a = |cat| d.attr(cat, lane);
    matches!(a(Category::Cycleway), "lane" | "track")
        || (a(Category::Vehicle) == "no" && a(Category::Bicycle) == "designated")
}

/// The bands a side's cycleway adds outside the lanes, innermost first.
///
/// Parking goes outside a cycle lane (cars stand at the kerb) but inside a
/// track, which is set back behind them.
fn cycle_stack(side: Option<CycleSide>, parking: &ParkingSide) -> Vec<Band> {
    let band = |kind, width: f32, group| Band {
        group,
        lane: usize::MAX,
        from: 0.0,
        to: width,
        kind,
    };
    let park = parking_bay(parking)
        .map(|(s, place)| band(BandKind::Parking(s, place), s.depth_m(), Group::Forward));
    let Some(cs) = side else {
        return park.into_iter().collect();
    };
    let group = match cs.dir {
        CycleDir::Backward => Group::Backward,
        CycleDir::Forward | CycleDir::Both => Group::Forward,
    };
    match cs.kind {
        CycleKind::Lane => {
            let mut v = vec![band(BandKind::Cycle(cs), CYCLE_LANE_M, group)];
            v.extend(park);
            v
        }
        CycleKind::Track => {
            let mut v: Vec<Band> = park.into_iter().collect();
            v.push(band(BandKind::Kerb, KERB_STRIP_M, Group::Forward));
            v.push(band(BandKind::Cycle(cs), CYCLE_TRACK_M, group));
            v
        }
        CycleKind::SharedLane | CycleKind::ShareBusway => park.into_iter().collect(),
    }
}

/// The lanes of `c` left to right across the way, centred on its centre line,
/// with any cycle lanes and tracks outside them.
pub fn bands(c: &LaneConfig, left_hand: bool) -> Vec<Band> {
    let mut out = lane_bands(c, left_hand);
    // Cycle lanes and tracks go outside, leaving the traffic lanes where they
    // would be without them, in line with the ways before and after.
    let left_edge = out.first().map_or(0.0, |b| b.from);
    let right_edge = out.last().map_or(0.0, |b| b.to);
    let mut x = left_edge;
    let mut left: Vec<Band> = cycle_stack(c.cycle_left, &c.parking_left)
        .into_iter()
        .map(|b| {
            let w = b.to;
            x -= w;
            Band {
                from: x,
                to: x + w,
                ..b
            }
        })
        .collect();
    left.reverse();
    let mut x = right_edge;
    let right = cycle_stack(c.cycle_right, &c.parking_right)
        .into_iter()
        .map(|b| {
            let w = b.to;
            x += w;
            Band {
                from: x - w,
                to: x,
                ..b
            }
        });
    left.append(&mut out);
    left.extend(right);
    left
}

/// The traffic lanes (and per-lane cycle lanes) of `c`, left to right.
fn lane_bands(c: &LaneConfig, left_hand: bool) -> Vec<Band> {
    let mut rows: Vec<(Group, usize)> = Vec::new();
    let backward = |rows: &mut Vec<(Group, usize)>| {
        if let Some(b) = &c.backward {
            // A driver going against the node order has their leftmost lane
            // at the way's right, so it comes last here.
            rows.extend((0..b.count as usize).rev().map(|l| (Group::Backward, l)));
        }
    };
    let forward = |rows: &mut Vec<(Group, usize)>| {
        if let Some(f) = &c.forward {
            rows.extend((0..f.count as usize).map(|l| (Group::Forward, l)));
        }
    };
    let both = |rows: &mut Vec<(Group, usize)>| {
        rows.extend((0..c.both_ways.count as usize).map(|l| (Group::BothWays, l)));
    };
    // Right-hand traffic: forward lanes on the way's right.
    if left_hand {
        forward(&mut rows);
        both(&mut rows);
        backward(&mut rows);
    } else {
        backward(&mut rows);
        both(&mut rows);
        forward(&mut rows);
    }
    // The through lanes stay centred on the way's line, in line with the
    // through lanes of the ways before and after, and lanes at the road's
    // outer edges that don't go straight on are added beside them: a
    // left-turn lane to the left of a oneway, a right-turn lane at the right
    // of either, and a lane that ends by merging into its neighbour (a lane
    // drop) on its own side. A left-turn lane in the middle of a two-way road
    // counts with the through lanes, so both directions move out around it.
    let turn_only = |&(g, lane): &(Group, usize)| {
        c.group(g)
            .and_then(|d| d.arrows.as_ref())
            .and_then(|a| a.get(lane))
            .is_some_and(|a| !a.is_empty() && a.iter().all(|x| *x != Arrow::Through))
    };
    // The turn-only lanes at one edge, all in the edge lane's direction.
    let edge_run = |mut it: Box<dyn Iterator<Item = &(Group, usize)> + '_>| {
        let Some(first) = it.next() else { return 0 };
        if !turn_only(first) {
            return 0;
        }
        1 + it.take_while(|r| r.0 == first.0 && turn_only(r)).count()
    };
    // On a two-way road an edge turn lane is only added beside the through
    // lanes as far as its direction has more lanes than the other (a turn
    // bay widening the road). Where both directions have as many lanes, a
    // turn-only lane is one of the road's own (`left;through|right` on a
    // 2+2 road), and the road stays centred.
    let count = |g: Group| rows.iter().filter(|r| r.0 == g).count();
    let added = |run: usize, edge: Option<&(Group, usize)>| -> usize {
        let Some(&(g, _)) = edge else { return 0 };
        let other = match g {
            Group::Forward => Group::Backward,
            Group::Backward => Group::Forward,
            Group::BothWays => return 0,
        };
        if count(other) == 0 {
            run
        } else {
            run.min(count(g).saturating_sub(count(other)))
        }
    };
    let lead = added(edge_run(Box::new(rows.iter())), rows.first());
    let trail = added(edge_run(Box::new(rows.iter().rev())), rows.last());
    let through = rows.len().saturating_sub(lead + trail);
    let bike: Vec<bool> = rows
        .iter()
        .map(|&(g, lane)| c.group(g).is_some_and(|d| is_bike_lane(d, lane)))
        .collect();
    let width: Vec<f32> = bike
        .iter()
        .map(|&b| if b { CYCLE_LANE_M } else { LANE_WIDTH_M })
        .collect();
    let span = |r: std::ops::Range<usize>| width[r].iter().sum::<f32>();
    let left = if !rows.is_empty() && through > 0 {
        -span(lead..lead + through) / 2.0 - span(0..lead)
    } else {
        -span(0..rows.len()) / 2.0
    };
    let mut x = left;
    rows.into_iter()
        .enumerate()
        .map(|(i, (group, lane))| {
            x += width[i];
            Band {
                group,
                lane,
                from: x - width[i],
                to: x,
                kind: BandKind::Lane { bike: bike[i] },
            }
        })
        .collect()
}

/// A lane's fill when its access tags give it a purpose. The side panel's
/// Lanes strip uses the same tints.
pub fn lane_tint(d: &DirLanes, lane: usize) -> Option<u32> {
    let a = |cat| d.attr(cat, lane);
    let no_cars = a(Category::Vehicle) == "no";
    if is_bike_lane(d, lane) {
        Some(BIKE_TINT)
    } else if a(Category::Bus) == "designated" || a(Category::BusOnly) == "designated" {
        Some(0xB5604F)
    } else if matches!(a(Category::Vehicle), "hov" | "designated")
        || matches!(a(Category::Hov), "designated" | "lane")
    {
        Some(0x9B7A2F)
    } else if no_cars {
        Some(0x7A4C4C)
    } else {
        None
    }
}

/// `line` shifted `offset` px to its right. Vertices use the mitred normal,
/// clamped so a sharp turn doesn't spike.
pub fn offset_polyline(line: &[V], offset: f32) -> Vec<V> {
    let mut out = offset_polyline_raw(line, offset);
    defold(line, &mut out);
    out
}

/// Where the infinite lines through `a0..a1` and `b0..b1` cross.
fn line_cross(a0: V, a1: V, b0: V, b1: V) -> Option<V> {
    let (d, e) = (a1.sub(a0), b1.sub(b0));
    let det = d.0 * e.1 - d.1 * e.0;
    if det.abs() < 1e-6 {
        return None;
    }
    let w = b0.sub(a0);
    let t = (w.0 * e.1 - w.1 * e.0) / det;
    Some(a0.add(d.mul(t)))
}

/// Undo the loops an offset line makes on the inside of a bend tighter than
/// the offset: a segment that now runs against its original direction is
/// collapsed to where its neighbours cross, so the line stays one smooth
/// curve and the road's inside edge no longer folds back on itself. The
/// vertex count is unchanged.
fn defold(line: &[V], off: &mut [V]) {
    let n = line.len();
    if n < 4 || off.len() != n {
        return;
    }
    let reversed = |off: &[V], j: usize| {
        let (d, e) = (line[j + 1].sub(line[j]), off[j + 1].sub(off[j]));
        d.0 * e.0 + d.1 * e.1 < -1e-4
    };
    for _ in 0..n {
        let Some(j) = (1..n - 2).find(|&j| reversed(off, j)) else {
            return;
        };
        // The whole run of reversed segments j..=k collapses to where the
        // segments around it cross.
        let mut k = j;
        while k + 1 < n - 2 && reversed(off, k + 1) {
            k += 1;
        }
        let p = line_cross(off[j - 1], off[j], off[k + 1], off[k + 2])
            .filter(|p| p.0.is_finite() && p.1.is_finite())
            .unwrap_or_else(|| off[j].add(off[k + 1]).mul(0.5));
        for v in &mut off[j..=k + 1] {
            *v = p;
        }
    }
}

fn offset_polyline_raw(line: &[V], offset: f32) -> Vec<V> {
    let n = line.len();
    let seg_normal = |a: V, b: V| {
        let d = b.sub(a);
        let l = d.0.hypot(d.1);
        if l <= f32::EPSILON {
            None
        } else {
            // Right of travel on a y-down screen.
            Some(V(-d.1 / l, d.0 / l))
        }
    };
    (0..n)
        .map(|i| {
            let prev = (i > 0).then(|| seg_normal(line[i - 1], line[i])).flatten();
            let next = (i + 1 < n)
                .then(|| seg_normal(line[i], line[i + 1]))
                .flatten();
            let (nrm, scale) = match (prev, next) {
                (Some(p), Some(q)) => {
                    let m = V(p.0 + q.0, p.1 + q.1);
                    let ml = m.0.hypot(m.1);
                    if ml < 1e-3 {
                        (p, 1.0)
                    } else {
                        let m = m.mul(1.0 / ml);
                        let cos_half = (m.0 * p.0 + m.1 * p.1).max(0.5);
                        (m, 1.0 / cos_half)
                    }
                }
                (Some(p), None) | (None, Some(p)) => (p, 1.0),
                (None, None) => (V(0.0, 0.0), 0.0),
            };
            line[i].add(nrm.mul(offset * scale))
        })
        .collect()
}

/// The polygon between two offset lines of the same polyline.
fn strip(line: &[V], from_px: f32, to_px: f32) -> Vec<V> {
    let mut poly = offset_polyline(line, from_px);
    let mut back = offset_polyline(line, to_px);
    back.reverse();
    poly.extend(back);
    poly
}

/// Painted lengths on the ground, in metres: a lane line's dash and the gap
/// after it (US MUTCD: 10 ft and 30 ft), and a `turn:lanes` arrow.
pub const DASH_M: f32 = 3.0;
pub const DASH_GAP_M: f32 = 9.0;
pub const TURN_ARROW_M: f32 = 6.0;
/// Shortest dash or gap drawn, in pixels, so a line stays visibly dashed
/// when zoomed out.
const MIN_DASH_PX: f32 = 2.0;

/// A dashed stroke along a polyline, with dashes and gaps `dash` and `gap`
/// px long.
fn dashed(c: &mut dyn Canvas, line: &[V], width: f32, colour: u32, dash: f32, gap: f32) {
    let (dash, gap) = (dash.max(MIN_DASH_PX), gap.max(MIN_DASH_PX));
    let mut on = true;
    let mut left = dash;
    let mut cur: Vec<V> = Vec::new();
    for w in line.windows(2) {
        let (a, b) = (w[0], w[1]);
        let d = b.sub(a);
        let total = d.0.hypot(d.1);
        if total <= 0.0 {
            continue;
        }
        let dir = d.mul(1.0 / total);
        let mut t = 0.0;
        if on && cur.is_empty() {
            cur.push(a);
        }
        while t < total {
            let step = left.min(total - t);
            t += step;
            left -= step;
            let p = a.add(dir.mul(t));
            if on {
                cur.push(p);
            }
            if left <= 0.0 {
                if on {
                    c.stroke(&cur, width, colour);
                    cur.clear();
                    on = false;
                    left = gap;
                } else {
                    on = true;
                    left = dash;
                    cur.push(p);
                }
            }
        }
    }
    if on && cur.len() > 1 {
        c.stroke(&cur, width, colour);
    }
}

/// Where along `line` to put arrows: the middle of its longest segment,
/// as (point, unit direction, arc length along the line), if it is long
/// enough.
fn arrow_site(line: &[V], cum: &[f32], need: f32) -> Option<(V, V, f32)> {
    let (mut best, mut best_len) = (None, 0.0);
    for (i, w) in line.windows(2).enumerate() {
        let d = w[1].sub(w[0]);
        let l = d.0.hypot(d.1);
        if l > best_len {
            best_len = l;
            best = Some((w[0].add(d.mul(0.5)), d.mul(1.0 / l), cum[i] + l / 2.0));
        }
    }
    best.filter(|_| best_len >= need)
}

/// A road to draw: its node ids (for finding junctions), its centre line in
/// screen px relative to the paint origin, and its lane layout.
#[derive(Clone)]
pub struct LaneWay {
    pub nodes: Vec<NodeId>,
    pub centre: Vec<V>,
    pub cfg: LaneConfig,
    /// Vertex indices tagged `highway=turning_circle`.
    pub circles: Vec<usize>,
}

/// A road in view that might be drawn with lanes.
pub struct Candidate {
    pub way: LaneWay,
    /// Whether its own tags carry lane information ([`has_lane_tags`]).
    pub explicit: bool,
    /// Its `highway` and `name`: a tag-less road is followed into the ways
    /// that continue it only when these match.
    pub key: (String, String),
}

/// The roads to draw: those with lane tags, plus the tag-less roads that meet
/// them (with an inferred layout) and those roads' end-to-end continuations
/// of the same class and name.
pub fn select_ways(candidates: Vec<Candidate>) -> Vec<LaneWay> {
    let keep = selected(&candidates);
    candidates
        .into_iter()
        .zip(keep)
        .filter(|(_, inc)| *inc)
        .map(|(c, _)| c.way)
        .collect()
}

/// Which of `candidates` [`select_ways`] keeps.
pub fn selected(candidates: &[Candidate]) -> Vec<bool> {
    let touch: std::collections::HashSet<NodeId> = candidates
        .iter()
        .filter(|c| c.explicit)
        .flat_map(|c| c.way.nodes.iter().copied())
        .collect();
    if touch.is_empty() {
        return vec![false; candidates.len()];
    }
    let mut included: Vec<bool> = candidates
        .iter()
        .map(|c| c.explicit || c.way.nodes.iter().any(|n| touch.contains(n)))
        .collect();
    let mut ends: std::collections::HashSet<(NodeId, (String, String))> = Default::default();
    let add_ends = |ends: &mut std::collections::HashSet<_>, c: &Candidate| {
        if !c.explicit {
            for n in [c.way.nodes.first(), c.way.nodes.last()]
                .into_iter()
                .flatten()
            {
                ends.insert((*n, c.key.clone()));
            }
        }
    };
    for (c, &inc) in candidates.iter().zip(&included) {
        if inc {
            add_ends(&mut ends, c);
        }
    }
    for _ in 0..8 {
        let mut changed = false;
        for (i, c) in candidates.iter().enumerate() {
            if included[i] {
                continue;
            }
            let continues = [c.way.nodes.first(), c.way.nodes.last()]
                .into_iter()
                .flatten()
                .any(|n| ends.contains(&(*n, c.key.clone())));
            if continues {
                included[i] = true;
                add_ends(&mut ends, c);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    included
}

/// Whether a road is a candidate for lane drawing at all: it has lane tags,
/// or it is a road (not a driveway or parking aisle) that may get an inferred
/// layout where it meets one that does.
pub fn is_candidate(tags: &Tags) -> bool {
    has_lane_tags(tags) || (crate::lanes::is_road(tags) && !tags.is("highway", "service"))
}

/// A candidate's [`Candidate::key`].
pub fn candidate_key(tags: &Tags) -> (String, String) {
    (
        tags.get("highway").unwrap_or("").to_string(),
        tags.get("name").unwrap_or("").to_string(),
    )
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
    let i = cum.partition_point(|&c| c <= s).clamp(1, line.len() - 1);
    let span = (cum[i] - cum[i - 1]).max(1e-6);
    let t = ((s - cum[i - 1]) / span).clamp(0.0, 1.0);
    line[i - 1].add(line[i].sub(line[i - 1]).mul(t))
}

/// The pieces of `line` (whose vertices sit at arc lengths `cum`) outside the
/// `cut` arc-length ranges.
fn without(line: &[V], cum: &[f32], cut: &[(f32, f32)]) -> Vec<Vec<V>> {
    let total = *cum.last().unwrap_or(&0.0);
    let mut cut: Vec<(f32, f32)> = cut.to_vec();
    cut.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut keep = Vec::new();
    let mut at = 0.0f32;
    for (a, b) in cut {
        if a > at {
            keep.push((at, a.min(total)));
        }
        at = at.max(b);
    }
    if at < total {
        keep.push((at, total));
    }
    keep.into_iter()
        .filter(|(a, b)| b - a > 0.5)
        .map(|(a, b)| {
            let mut piece = vec![point_at(line, cum, a)];
            piece.extend(
                (0..line.len())
                    .filter(|&i| cum[i] > a && cum[i] < b)
                    .map(|i| line[i]),
            );
            piece.push(point_at(line, cum, b));
            piece
        })
        .collect()
}

/// Which (way, vertex) pairs sit at each node.
fn node_index(ways: &[LaneWay]) -> HashMap<NodeId, Vec<(usize, usize)>> {
    let mut at_node: HashMap<NodeId, Vec<(usize, usize)>> = HashMap::new();
    for (wi, w) in ways.iter().enumerate() {
        if w.centre.len() != w.nodes.len() {
            continue;
        }
        for (vi, &n) in w.nodes.iter().enumerate() {
            if n != NO_NODE {
                at_node.entry(n).or_default().push((wi, vi));
            }
        }
    }
    at_node
}

/// Stands in for the points a smoothed bend adds: they belong to no node.
const NO_NODE: NodeId = NodeId(i64::MIN);

/// Whether two layouts draw the same lanes (contraflow is drawn as the
/// side's cycle lane).
fn same_lanes(a: &LaneConfig, b: &LaneConfig) -> bool {
    parking_bay(&a.parking_left) == parking_bay(&b.parking_left)
        && parking_bay(&a.parking_right) == parking_bay(&b.parking_right)
        && a.forward == b.forward
        && a.backward == b.backward
        && a.both_ways == b.both_ways
        && a.cycle_left == b.cycle_left
        && a.cycle_right == b.cycle_right
}

/// A placeholder for a way merged into another.
fn empty_way() -> LaneWay {
    LaneWay {
        nodes: Vec::new(),
        centre: Vec::new(),
        cfg: LaneConfig::read(&Tags::default()),
        circles: Vec::new(),
    }
}

/// `c` as seen from the other end of its way: forward and backward swap,
/// and so do the sides.
fn reversed_cfg(c: &LaneConfig) -> LaneConfig {
    let mut both = c.both_ways.clone();
    // Centre lanes are listed left to right along the way.
    if let Some(a) = both.arrows.as_mut() {
        a.reverse();
    }
    for v in both.attrs.values_mut() {
        v.reverse();
    }
    LaneConfig {
        forward: c.backward.clone(),
        backward: c.forward.clone(),
        both_ways: both,
        contraflow: c.contraflow.map(|cf| crate::lanes::Contraflow {
            side: match cf.side {
                crate::lanes::Side::Left => crate::lanes::Side::Right,
                crate::lanes::Side::Right => crate::lanes::Side::Left,
            },
            ..cf
        }),
        cycle_left: c.cycle_right.map(reversed_cycle),
        cycle_right: c.cycle_left.map(reversed_cycle),
        parking_left: c.parking_right.clone(),
        parking_right: c.parking_left.clone(),
        left_hand: c.left_hand,
    }
}

fn reversed_cycle(s: CycleSide) -> CycleSide {
    CycleSide {
        dir: match s.dir {
            CycleDir::Forward => CycleDir::Backward,
            CycleDir::Backward => CycleDir::Forward,
            CycleDir::Both => CycleDir::Both,
        },
        ..s
    }
}

/// The way drawn from its other end, with its lanes as seen from there.
fn reversed_way(w: &LaneWay) -> LaneWay {
    let n = w.centre.len();
    LaneWay {
        nodes: w.nodes.iter().rev().copied().collect(),
        centre: w.centre.iter().rev().copied().collect(),
        cfg: reversed_cfg(&w.cfg),
        circles: w.circles.iter().map(|&i| n - 1 - i).collect(),
    }
}

/// Join ways that continue into each other end to end, with the same lanes,
/// into one way, so a bend between them is drawn as one road (mitred strips,
/// unbroken markings) rather than two butted ones. A way drawn the other way
/// round whose lanes match once reversed is turned round to join.
fn merge_continuations(ways: &[LaneWay]) -> Vec<LaneWay> {
    let mut ways: Vec<Option<LaneWay>> = ways.iter().cloned().map(Some).collect();
    // Turn round each way that meets an equivalent way head to head or tail
    // to tail; a way is turned at most once, so this settles.
    let mut turned = vec![false; ways.len()];
    loop {
        let flat: Vec<LaneWay> = ways
            .iter()
            .map(|w| w.clone().unwrap_or_else(empty_way))
            .collect();
        let mut flip = None;
        for entries in node_index(&flat).values() {
            let [(p, vp), (q, vq)] = entries[..] else {
                continue;
            };
            let last = |w: usize| flat[w].centre.len() - 1;
            let head_to_head = (vp == last(p) && vq == last(q)) || (vp == 0 && vq == 0);
            if p != q && head_to_head && same_lanes(&flat[p].cfg, &reversed_cfg(&flat[q].cfg)) {
                // Turn whichever hasn't been turned yet.
                flip = [q, p].into_iter().find(|&w| !turned[w]);
                if flip.is_some() {
                    break;
                }
            }
        }
        let Some(w) = flip else { break };
        turned[w] = true;
        ways[w] = ways[w].as_ref().map(reversed_way);
    }
    loop {
        let flat: Vec<LaneWay> = ways
            .iter()
            .map(|w| w.clone().unwrap_or_else(empty_way))
            .collect();
        let mut pairs: Vec<(usize, usize)> = Vec::new();
        for entries in node_index(&flat).values() {
            let [(p, vp), (q, vq)] = entries[..] else {
                continue;
            };
            let last = |w: usize| flat[w].centre.len() - 1;
            let pair = if vp == last(p) && vq == 0 {
                (p, q)
            } else if vq == last(q) && vp == 0 {
                (q, p)
            } else {
                continue;
            };
            if pair.0 != pair.1 && same_lanes(&flat[pair.0].cfg, &flat[pair.1].cfg) {
                pairs.push(pair);
            }
        }
        pairs.sort_unstable();
        let mut used = std::collections::HashSet::new();
        let mut merged = false;
        for (a, b) in pairs {
            if used.contains(&a) || used.contains(&b) {
                continue;
            }
            used.insert(a);
            used.insert(b);
            let (Some(mut wa), Some(wb)) = (ways[a].take(), ways[b].take()) else {
                continue;
            };
            let shift = wa.centre.len() - 1;
            wa.nodes.extend(wb.nodes.iter().skip(1));
            wa.centre.extend(wb.centre.iter().skip(1));
            wa.circles.extend(wb.circles.iter().map(|i| i + shift));
            ways[a] = Some(wa);
            merged = true;
        }
        if !merged {
            return ways.into_iter().flatten().collect();
        }
    }
}

/// Round the sharp bends of a way's centre line (those at nodes no other way
/// uses) with a smooth curve, wide enough that the road's edges curve too.
/// Round the bend where two ways that weren't joined (their lanes differ)
/// meet end to end at an angle: the same curve [`smooth_bends`] would draw,
/// split at the node between the two ways, so both still end there, on a
/// smooth line that a taper between them can follow.
fn smooth_joints(ways: &mut [LaneWay], half_px: &[f32]) {
    let index = node_index(ways);
    let mut joints: Vec<(NodeId, usize, usize)> = Vec::new();
    for (&n, entries) in &index {
        let [(a, va), (b, vb)] = entries[..] else {
            continue;
        };
        let end = |w: usize, v: usize| v == 0 || v + 1 == ways[w].centre.len();
        if a != b && end(a, va) && end(b, vb) {
            joints.push((n, a, b));
        }
    }
    joints.sort_unstable_by_key(|j| j.0 .0);
    for (n, a, b) in joints {
        // `a` ending at the node and `b` starting there (turned round if not).
        let a_at_end = ways[a].nodes.last() == Some(&n);
        let b_at_start = ways[b].nodes.first() == Some(&n);
        let mut wa = if a_at_end {
            ways[a].clone()
        } else {
            reversed_way(&ways[a])
        };
        let mut wb = if b_at_start {
            ways[b].clone()
        } else {
            reversed_way(&ways[b])
        };
        let (la, lb) = (wa.centre.len(), wb.centre.len());
        if la < 2 || lb < 2 || wa.nodes[la - 1] != n || wb.nodes[0] != n {
            continue;
        }
        let v = wa.centre[la - 1];
        let (din, dout) = (v.sub(wa.centre[la - 2]), wb.centre[1].sub(v));
        let (lin, lout) = (din.0.hypot(din.1), dout.0.hypot(dout.1));
        if lin < 1e-3 || lout < 1e-3 {
            continue;
        }
        let (u, t) = (din.mul(1.0 / lin), dout.mul(1.0 / lout));
        let turn = (u.0 * t.1 - u.1 * t.0).atan2(u.0 * t.0 + u.1 * t.1).abs();
        if turn < 0.12 {
            continue;
        }
        let curve = bend_curve(v, u, t, lin, lout, half_px[a].max(half_px[b]), false);
        let mid = curve.len() / 2;
        // `a` runs on to the middle of the curve, which stands for the node.
        wa.centre.truncate(la - 1);
        wa.nodes.truncate(la - 1);
        wa.centre.extend_from_slice(&curve[..=mid]);
        wa.nodes.extend(std::iter::repeat_n(NO_NODE, mid));
        wa.nodes.push(n);
        wa.circles = wa
            .circles
            .iter()
            .map(|&i| if i == la - 1 { i + mid } else { i })
            .collect();
        // `b` starts there.
        let shift = curve.len() - mid - 1;
        let mut centre = curve[mid..].to_vec();
        centre.extend_from_slice(&wb.centre[1..]);
        let mut nodes = vec![n];
        nodes.extend(std::iter::repeat_n(NO_NODE, shift));
        nodes.extend_from_slice(&wb.nodes[1..]);
        wb.circles = wb
            .circles
            .iter()
            .map(|&i| if i == 0 { 0 } else { i + shift })
            .collect();
        wb.centre = centre;
        wb.nodes = nodes;
        // Back the way round each was (turning round twice restores the
        // lanes too).
        ways[a] = if a_at_end { wa } else { reversed_way(&wa) };
        ways[b] = if b_at_start { wb } else { reversed_way(&wb) };
    }
}

/// The largest bend a junction node may be rounded through: past this the
/// roads meeting there must keep meeting at the node itself.
const SHARED_BEND_MAX: f32 = 35.0 * std::f32::consts::PI / 180.0;

/// The curve that rounds the bend at `v` between a segment `lin` long coming
/// in along unit `u` and one `lout` long going out along unit `w`, on a road
/// `half` px wide: as long as the segments allow (so a polygon of gentle
/// bends becomes one smooth curve), but straying no more than three quarters
/// of the half-width from the node, so the road still covers it, unless the
/// bend is so sharp that the curve would then be tighter than the road is
/// wide (its inside edge would fold). At a node other roads meet at
/// (`at_junction`) the curve stays very close to the node, where they end.
/// Returns the points, an odd number, the middle one standing for the node.
fn bend_curve(v: V, u: V, w: V, lin: f32, lout: f32, half: f32, at_junction: bool) -> Vec<V> {
    let turn = (u.0 * w.1 - u.1 * w.0).atan2(u.0 * w.0 + u.1 * w.1).abs();
    let reach = 0.49 * lin.min(lout);
    // A quadratic curve's middle is t * sin(turn / 2) / 2 from the corner.
    let stray_to = if at_junction { 0.15 } else { 0.75 } * half;
    let stray = (2.0 * stray_to / (turn / 2.0).sin().max(1e-3)).max(1.0);
    // About the tangent length of an arc as tight as the road is wide.
    let no_fold = if at_junction {
        0.0
    } else {
        1.1 * half * (turn / 2.0).tan()
    };
    let t = reach.min(stray.max(no_fold));
    let (p0, p2) = (v.sub(u.mul(t)), v.add(w.mul(t)));
    let ctrl = v;
    // More points the sharper the bend, an even number of steps.
    let half_steps = ((turn / (std::f32::consts::PI / 16.0)).ceil() as usize).clamp(2, 8);
    let steps = 2 * half_steps;
    (0..=steps)
        .map(|k| {
            let s = k as f32 / steps as f32;
            p0.mul((1.0 - s) * (1.0 - s))
                .add(ctrl.mul(2.0 * s * (1.0 - s)))
                .add(p2.mul(s * s))
        })
        .collect()
}

/// Round the bends of each way's centre line with a smooth curve, wide
/// enough that the road's edges curve too: freely at nodes no other way
/// uses, and only gently, through the node itself, where other roads meet.
fn smooth_bends(ways: &mut [LaneWay], half_px: &[f32]) {
    let mut uses: HashMap<NodeId, u32> = HashMap::new();
    for w in ways.iter() {
        for &n in &w.nodes {
            *uses.entry(n).or_default() += 1;
        }
    }
    for (wi, w) in ways.iter_mut().enumerate() {
        let len = w.centre.len();
        if len < 3 || len != w.nodes.len() {
            continue;
        }
        // A closed way (a roundabout) is a loop: start it at a node another
        // way shares, so its own closing vertex is a bend like the others.
        if w.nodes[0] == w.nodes[len - 1] && uses[&w.nodes[0]] == 2 {
            if let Some(k) = (1..len - 1).find(|&i| uses[&w.nodes[i]] > 1) {
                let ring = len - 1;
                let rot = |v: &[V]| -> Vec<V> {
                    let mut r: Vec<V> = v[k..ring].to_vec();
                    r.extend_from_slice(&v[..=k]);
                    r
                };
                let mut nodes: Vec<NodeId> = w.nodes[k..ring].to_vec();
                nodes.extend_from_slice(&w.nodes[..=k]);
                w.centre = rot(&w.centre);
                w.nodes = nodes;
                w.circles = w.circles.iter().map(|&i| (i + ring - k) % ring).collect();
            }
        }
        let (mut nodes, mut centre, mut circles) = (Vec::new(), Vec::new(), Vec::new());
        for i in 0..len {
            let v = w.centre[i];
            let shared = uses[&w.nodes[i]] > 1;
            let interior = i > 0 && i + 1 < len;
            let (a, b) = (
                w.centre[i.saturating_sub(1)],
                w.centre[(i + 1).min(len - 1)],
            );
            let (din, dout) = (v.sub(a), b.sub(v));
            let (lin, lout) = (din.0.hypot(din.1), dout.0.hypot(dout.1));
            let turn = if interior && lin > 1e-3 && lout > 1e-3 {
                let (u, t) = (din.mul(1.0 / lin), dout.mul(1.0 / lout));
                (u.0 * t.1 - u.1 * t.0).atan2(u.0 * t.0 + u.1 * t.1).abs()
            } else {
                0.0
            };
            if turn < 0.12 || (shared && turn > SHARED_BEND_MAX) {
                if w.circles.contains(&i) {
                    circles.push(centre.len());
                }
                nodes.push(w.nodes[i]);
                centre.push(v);
                continue;
            }
            let curve = bend_curve(
                v,
                din.mul(1.0 / lin),
                dout.mul(1.0 / lout),
                lin,
                lout,
                half_px[wi],
                shared,
            );
            let mid = curve.len() / 2;
            for (k, pt) in curve.into_iter().enumerate() {
                // The node itself stays on one point of the curve.
                if k == mid && w.circles.contains(&i) {
                    circles.push(centre.len());
                }
                nodes.push(if k == mid { w.nodes[i] } else { NO_NODE });
                centre.push(pt);
            }
        }
        // A loop's start and end are one node: round that bend too, half of
        // the curve at each end.
        let (v, a, b) = (w.centre[0], w.centre[len - 2], w.centre[1]);
        let (din, dout) = (v.sub(a), b.sub(v));
        let (lin, lout) = (din.0.hypot(din.1), dout.0.hypot(dout.1));
        if w.nodes[0] == w.nodes[len - 1] && len > 3 && lin > 1e-3 && lout > 1e-3 {
            let (u, t) = (din.mul(1.0 / lin), dout.mul(1.0 / lout));
            let turn = (u.0 * t.1 - u.1 * t.0).atan2(u.0 * t.0 + u.1 * t.1).abs();
            let shared = uses[&w.nodes[0]] > 2;
            if turn >= 0.12 && !(shared && turn > SHARED_BEND_MAX) {
                let curve = bend_curve(v, u, t, lin, lout, half_px[wi], shared);
                let mid = curve.len() / 2;
                let n = w.nodes[0];
                let mut c2: Vec<V> = curve[mid..].to_vec();
                let mut n2: Vec<NodeId> = vec![n];
                n2.extend(std::iter::repeat_n(NO_NODE, curve.len() - mid - 1));
                c2.extend_from_slice(&centre[1..centre.len() - 1]);
                n2.extend_from_slice(&nodes[1..nodes.len() - 1]);
                let shift = curve.len() - mid - 1;
                circles = circles
                    .iter()
                    .filter(|&&i| i > 0 && i + 1 < centre.len())
                    .map(|&i| i + shift)
                    .collect();
                c2.extend_from_slice(&curve[..=mid]);
                n2.extend(std::iter::repeat_n(NO_NODE, mid));
                n2.push(n);
                centre = c2;
                nodes = n2;
            }
        }
        w.nodes = nodes;
        w.centre = centre;
        w.circles = circles;
    }
}

/// Length of the flare where the lane layout changes, in pixels: long enough
/// to look like a taper (about 4 m of road per metre of width change).
const TAPER_PER_WIDTH: f32 = 4.0;

/// Asphalt polygons that ease a change of lane layout where two ways meet
/// end to end: the narrower road flares out to the wider one's width at the
/// shared node and narrows back to its own over a taper length.
fn tapers(ways: &[LaneWay], ext: &[Ext], px_per_m: f32) -> Vec<Taper> {
    let mut out = Vec::new();
    let is_end = |wi: usize, vi: usize| vi == 0 || vi + 1 == ways[wi].centre.len();
    for entries in node_index(ways).values() {
        let [(a, va), (b, vb)] = entries[..] else {
            continue;
        };
        let differs = (ext[a].0 - ext[b].0).abs() >= 0.5 || (ext[a].1 - ext[b].1).abs() >= 0.5;
        if !(is_end(a, va) && is_end(b, vb)) || !differs {
            continue;
        }
        // The narrower road (by total width) flares to the other's extent on
        // each side; a road that is wider on one side keeps that.
        let width = |w: usize| ext[w].0 + ext[w].1;
        let (n, vn, o, vo) = if width(a) <= width(b) {
            (a, va, b, vb)
        } else {
            (b, vb, a, va)
        };
        let own = ext[n];
        let wide = (own.0.max(ext[o].0), own.1.max(ext[o].1));
        let line = &ways[n].centre;
        // The narrow way's centre line leading away from the shared node.
        let mut away: Vec<V> = line.clone();
        if vn != 0 {
            away.reverse();
        }
        let cum = cumulative(&away);
        let total = *cum.last().unwrap();
        let len = (TAPER_PER_WIDTH * ((wide.0 - own.0) + (wide.1 - own.1)))
            .max(3.0 * px_per_m * LANE_WIDTH_M)
            .min(total * 0.6);
        if len < 1.0 {
            continue;
        }
        let mut piece = vec![away[0]];
        piece.extend((1..away.len()).filter(|&i| cum[i] < len).map(|i| away[i]));
        piece.push(point_at(&away, &cum, len));
        let pc = cumulative(&piece);
        // Unit normals scaled by the mitre factor.
        let unit = offset_polyline(&piece, 1.0);
        let k_at = |s: f32| 1.0 - (s / len).clamp(0.0, 1.0);
        let side = |sign: f32| -> Vec<V> {
            // `sign` is right (+1) or left (-1) of the way `piece` follows,
            // which runs against the way's own travel direction when the
            // shared node is at the way's end.
            let travel_sign = if vn == 0 { sign } else { -sign };
            let (own_s, wide_s) = if travel_sign < 0.0 {
                (own.0, wide.0)
            } else {
                (own.1, wide.1)
            };
            piece
                .iter()
                .zip(&unit)
                .zip(&pc)
                .map(|((p, u), &s)| {
                    let h = own_s + (wide_s - own_s) * k_at(s);
                    p.add(u.sub(*p).mul(sign * h))
                })
                .collect()
        };
        let mut poly = side(-1.0);
        let mut back = side(1.0);
        back.reverse();
        poly.extend(back);
        out.push(Taper {
            way: n,
            at_start: vn == 0,
            other: o,
            same_dir: (vn == 0) != (vo == 0),
            links: Vec::new(),
            len,
            own,
            wide,
            poly,
        });
    }
    out
}

/// A painted line between two bands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Line {
    /// Between lanes going the same way, and beside an advisory cycle lane.
    Dashed,
    /// Double yellow, between the directions.
    Centre,
    /// Solid white: beside a cycle lane, and the kerbs of a track's strip.
    Solid,
}

fn line_between(a: &Band, b: &Band) -> Line {
    let advisory = |k: BandKind| matches!(k, BandKind::Cycle(cs) if cs.advisory);
    if advisory(a.kind) || advisory(b.kind) {
        Line::Dashed
    } else if a.kind.is_parking()
        || b.kind.is_parking()
        || a.kind.is_bike()
        || b.kind.is_bike()
        || a.kind == BandKind::Kerb
        || b.kind == BandKind::Kerb
    {
        Line::Solid
    } else if a.group != b.group {
        Line::Centre
    } else {
        Line::Dashed
    }
}

/// A way's lane lines: offset in metres right of its centre line, and what
/// kind of line.
fn dividers(bands: &[Band]) -> Vec<(f32, Line)> {
    bands
        .windows(2)
        .map(|w| (w[0].to, line_between(&w[0], &w[1])))
        .collect()
}

/// Which lane lines of a narrower way carry on into which of the wider way's
/// where they meet: (offset on the narrow way, offset on the other in the
/// narrow way's terms, centre line), in metres. Lines pair with their own
/// kind, in order across the road, each moving as little as possible and no
/// more than about a lane and a half; a single centre line forks round a
/// centre turn lane (or two join). Lines left over start or end at the node.
fn divider_links(narrow: &[Band], other: &[Band], same_dir: bool) -> Vec<(f32, f32, Line)> {
    const REACH: f32 = 1.6 * LANE_WIDTH_M;
    let mut out = Vec::new();
    for kind in [Line::Centre, Line::Dashed, Line::Solid] {
        let centre = kind == Line::Centre;
        let mut a: Vec<f32> = dividers(narrow)
            .into_iter()
            .filter(|d| d.1 == kind)
            .map(|d| d.0)
            .collect();
        let mut b: Vec<f32> = dividers(other)
            .into_iter()
            .filter(|d| d.1 == kind)
            .map(|d| if same_dir { d.0 } else { -d.0 })
            .collect();
        a.sort_by(f32::total_cmp);
        b.sort_by(f32::total_cmp);
        if centre && a.len() == 1 && b.len() > 1 {
            out.extend(
                b.iter()
                    .filter(|y| (*y - a[0]).abs() <= REACH)
                    .map(|&y| (a[0], y, Line::Centre)),
            );
            continue;
        }
        if centre && b.len() == 1 && a.len() > 1 {
            out.extend(
                a.iter()
                    .filter(|x| (*x - b[0]).abs() <= REACH)
                    .map(|&x| (x, b[0], Line::Centre)),
            );
            continue;
        }
        // Order-preserving matching: as many pairs as possible, then the
        // least total movement.
        let (n, m) = (a.len(), b.len());
        let mut best = vec![vec![(0usize, 0.0f32); m + 1]; n + 1];
        let better = |x: (usize, f32), y: (usize, f32)| x.0 > y.0 || (x.0 == y.0 && x.1 < y.1);
        for i in 0..=n {
            for j in 0..=m {
                if i == 0 && j == 0 {
                    continue;
                }
                let mut c = (0usize, f32::MAX);
                if i > 0 && better(best[i - 1][j], c) {
                    c = best[i - 1][j];
                }
                if j > 0 && better(best[i][j - 1], c) {
                    c = best[i][j - 1];
                }
                if i > 0 && j > 0 && (a[i - 1] - b[j - 1]).abs() <= REACH {
                    let p = best[i - 1][j - 1];
                    let take = (p.0 + 1, p.1 + (a[i - 1] - b[j - 1]).abs());
                    if better(take, c) {
                        c = take;
                    }
                }
                best[i][j] = c;
            }
        }
        let (mut i, mut j) = (n, m);
        while i > 0 && j > 0 {
            let here = best[i][j];
            if (a[i - 1] - b[j - 1]).abs() <= REACH {
                let p = best[i - 1][j - 1];
                if here.0 == p.0 + 1 && (here.1 - (p.1 + (a[i - 1] - b[j - 1]).abs())).abs() < 1e-4
                {
                    out.push((a[i - 1], b[j - 1], kind));
                    i -= 1;
                    j -= 1;
                    continue;
                }
            }
            if best[i - 1][j] == here {
                i -= 1;
            } else {
                j -= 1;
            }
        }
    }
    out
}

/// The flare at one end of a narrower way.
struct Taper {
    way: usize,
    at_start: bool,
    /// The wider way it meets, and whether that runs the same way round
    /// (one ends at the node, the other starts there).
    other: usize,
    same_dir: bool,
    /// Lane lines carried through the taper to the other way's, as
    /// (offset here, offset on the other way in this way's terms, what kind
    /// of line), in metres right of the centre line.
    links: Vec<(f32, f32, Line)>,
    len: f32,
    /// The way's own extents (left, right of travel) and those it flares to
    /// at the shared node.
    own: Ext,
    wide: Ext,
    /// The asphalt polygon.
    poly: Vec<V>,
}

/// How far a way's asphalt reaches to the left and to the right of its centre
/// line (travel direction), in pixels, both positive. A turn lane makes a road
/// reach further on one side.
type Ext = (f32, f32);

/// One of a way's edge lines (`sign` -1 left, +1 right of travel), at `hw`
/// px from the centre line, following the flare of any `tapers` at its ends.
/// Also returns, for each vertex, how far along the *centre line* it is, so
/// stretches can be cut by centre-line position: the edge's own length drifts
/// from the centre's on a curve.
fn edge_line(centre: &[V], sign: f32, hw: f32, tapers: &[&Taper]) -> (Vec<V>, Vec<f32>) {
    let cum = cumulative(centre);
    let total = *cum.last().unwrap_or(&0.0);
    // Where the flares end, so the edge bends there.
    let mut stops: Vec<f32> = cum.clone();
    for t in tapers {
        stops.push(if t.at_start { t.len } else { total - t.len });
    }
    stops.retain(|&s| (0.0..=total).contains(&s));
    stops.sort_by(f32::total_cmp);
    stops.dedup_by(|a, b| (*a - *b).abs() < 1e-3);
    let pts: Vec<V> = stops.iter().map(|&s| point_at(centre, &cum, s)).collect();
    let unit = offset_polyline(&pts, 1.0);
    let hw_at = |s: f32| {
        tapers.iter().fold(hw, |h, t| {
            let d = if t.at_start { s } else { total - s };
            let k = (1.0 - d / t.len).clamp(0.0, 1.0);
            let (own, wide) = if sign < 0.0 {
                (t.own.0, t.wide.0)
            } else {
                (t.own.1, t.wide.1)
            };
            h.max(own + (wide - own) * k)
        })
    };
    let mut edge: Vec<V> = pts
        .iter()
        .zip(&unit)
        .zip(&stops)
        .map(|((p, u), &s)| p.add(u.sub(*p).mul(sign * hw_at(s))))
        .collect();
    defold(&pts, &mut edge);
    // Where along the centre line each edge vertex really sits: at a bend
    // the mitred vertex is ahead of or behind its centre vertex (by up to
    // the half-width times the tangent of half the turn), so cuts measured
    // on the centre line would otherwise land short or long of their mark.
    let mut along: Vec<f32> = edge
        .iter()
        .enumerate()
        .map(|(i, &e)| {
            let mut best = (f32::MAX, stops[i]);
            for j in i.saturating_sub(1)..=i {
                if j + 1 >= pts.len() {
                    continue;
                }
                let (a, b) = (pts[j], pts[j + 1]);
                let d = b.sub(a);
                let l2 = d.0 * d.0 + d.1 * d.1;
                if l2 < 1e-9 {
                    continue;
                }
                let t = (((e.0 - a.0) * d.0 + (e.1 - a.1) * d.1) / l2).clamp(0.0, 1.0);
                let q = a.add(d.mul(t));
                let dist = (e.0 - q.0).hypot(e.1 - q.1);
                if dist < best.0 {
                    best = (dist, stops[j] + t * (stops[j + 1] - stops[j]));
                }
            }
            best.1
        })
        .collect();
    // Kept in order along the road.
    for i in 1..along.len() {
        along[i] = along[i].max(along[i - 1]);
    }
    (edge, along)
}

/// A road's asphalt outline, with its bounding box, that markings of other
/// roads are clipped against.
struct ClipPoly {
    way: usize,
    min: V,
    max: V,
    pts: Vec<V>,
}

impl ClipPoly {
    fn new(way: usize, pts: Vec<V>) -> Self {
        let mut min = V(f32::MAX, f32::MAX);
        let mut max = V(f32::MIN, f32::MIN);
        for p in &pts {
            min = V(min.0.min(p.0), min.1.min(p.1));
            max = V(max.0.max(p.0), max.1.max(p.1));
        }
        ClipPoly { way, min, max, pts }
    }

    fn contains(&self, p: V) -> bool {
        if p.0 < self.min.0 || p.0 > self.max.0 || p.1 < self.min.1 || p.1 > self.max.1 {
            return false;
        }
        let mut inside = false;
        let n = self.pts.len();
        let mut j = n - 1;
        for i in 0..n {
            let (a, b) = (self.pts[i], self.pts[j]);
            if (a.1 > p.1) != (b.1 > p.1) && p.0 < (b.0 - a.0) * (p.1 - a.1) / (b.1 - a.1) + a.0 {
                inside = !inside;
            }
            j = i;
        }
        inside
    }
}

/// The pieces of `line` that lie outside every polygon of `clips`.
fn outside(line: &[V], clips: &[&ClipPoly]) -> Vec<Vec<V>> {
    if clips.is_empty() {
        return vec![line.to_vec()];
    }
    let mut pieces: Vec<Vec<V>> = Vec::new();
    let mut run: Vec<V> = Vec::new();
    for w in line.windows(2) {
        let (a, b) = (w[0], w[1]);
        let d = b.sub(a);
        let steps = ((d.0.hypot(d.1) / 3.0).ceil() as usize).max(1);
        for k in 0..steps {
            let p = a.add(d.mul(k as f32 / steps as f32));
            let q = a.add(d.mul((k + 1) as f32 / steps as f32));
            let mid = a.add(d.mul((k as f32 + 0.5) / steps as f32));
            if clips.iter().any(|c| c.contains(mid)) {
                if run.len() > 1 {
                    pieces.push(std::mem::take(&mut run));
                }
                run.clear();
            } else {
                if run.is_empty() {
                    run.push(p);
                }
                run.push(q);
            }
        }
    }
    if run.len() > 1 {
        pieces.push(run);
    }
    pieces
}

/// A narrower road leaving or joining within this angle of a road (a ramp, a
/// slip road) doesn't interrupt that road's markings: its lanes run on.
const SHALLOW_FORK: f32 = 35.0 * std::f32::consts::PI / 180.0;

/// How far along an arm (unit direction `u` from the node, half-width `ha`)
/// its markings run inside another arm's road (direction `v`, half-width
/// `hb`): the furthest point of the arm's cross-section that lies on the
/// other road's strip, which starts at the node and runs along `v`.
fn reach_into(u: V, ha: f32, v: V, hb: f32) -> f32 {
    let dot = |p: V, q: V| p.0 * q.0 + p.1 * q.1;
    let (n, nv) = (V(-u.1, u.0), V(-v.1, v.0));
    let mut far = 0.0f32;
    for o in [-ha, 0.0, ha] {
        // The point s*u + o*n is on the other road when it is past the node
        // along v (c1*s + k1 >= 0) and within hb of its axis
        // (|c2*s + k2| <= hb).
        let (c1, k1) = (dot(u, v), o * dot(n, v));
        let (c2, k2) = (dot(u, nv), o * dot(n, nv));
        let (mut lo, mut hi) = (0.0f32, f32::INFINITY);
        if c1.abs() < 1e-6 {
            if k1 < 0.0 {
                continue;
            }
        } else if c1 > 0.0 {
            lo = lo.max(-k1 / c1);
        } else {
            hi = hi.min(k1 / -c1);
        }
        if c2.abs() < 1e-6 {
            if k2.abs() > hb {
                continue;
            }
        } else {
            let (a, b) = ((-hb - k2) / c2, (hb - k2) / c2);
            lo = lo.max(a.min(b));
            hi = hi.min(a.max(b));
        }
        if lo <= hi {
            far = far.max(hi);
        }
    }
    // Roads lying along each other overlap without end; keep it to a few
    // road-widths.
    far.min(8.0 * (ha + hb))
}

/// Arc-length ranges of each road's centre line to leave unmarked, where
/// another road crosses or joins it: each arm leaving the node stays
/// unmarked as far as it runs over another arm's road. A road that just
/// continues into another at its end (a change of lane count), or carries on
/// through the node in another way, is not in its way.
fn junction_cuts(ways: &[LaneWay], half_px: &[f32]) -> Vec<Vec<(f32, f32)>> {
    struct Arm {
        entry: usize,
        s: f32,
        forward: bool,
        u: V,
        h: f32,
    }
    let cums: Vec<Vec<f32>> = ways.iter().map(|w| cumulative(&w.centre)).collect();
    let at_node = node_index(ways);
    let is_end = |wi: usize, vi: usize| vi == 0 || vi + 1 == ways[wi].centre.len();
    let mut cuts = vec![Vec::new(); ways.len()];
    for entries in at_node.values().filter(|e| e.len() > 1) {
        if entries.len() == 2 && entries.iter().all(|&(w, v)| is_end(w, v)) {
            continue;
        }
        let mut arms: Vec<Arm> = Vec::new();
        for (entry, &(wi, vi)) in entries.iter().enumerate() {
            let (c, cum) = (&ways[wi].centre, &cums[wi]);
            let h = half_px[wi];
            let total = *cum.last().unwrap_or(&0.0);
            for (forward, ok) in [(false, vi > 0), (true, vi + 1 < c.len())] {
                if !ok {
                    continue;
                }
                // Its direction about a road-width out, not just to the next
                // vertex.
                let ahead = (2.0 * h).max(1.0);
                let s = if forward {
                    (cum[vi] + ahead).min(total)
                } else {
                    (cum[vi] - ahead).max(0.0)
                };
                let d = point_at(c, cum, s).sub(c[vi]);
                let l = d.0.hypot(d.1);
                if l > 1e-3 {
                    arms.push(Arm {
                        entry,
                        s: cum[vi],
                        forward,
                        u: d.mul(1.0 / l),
                        h,
                    });
                }
            }
        }
        let dot = |p: V, q: V| p.0 * q.0 + p.1 * q.1;
        // The arm most nearly straight on from `a` (within the shallow-fork
        // angle): `a`'s own road carrying on, whether as the same way or not.
        let straight_on = |a: &Arm| {
            (0..arms.len())
                .filter(|&k| dot(arms[k].u, a.u) < -SHALLOW_FORK.cos())
                .min_by(|&i, &j| dot(arms[i].u, a.u).total_cmp(&dot(arms[j].u, a.u)))
        };
        // Per entry, how far to leave unmarked behind and ahead of the node.
        let mut reach = vec![(0.0f32, 0.0f32); entries.len()];
        for a in &arms {
            let own = straight_on(a);
            let mut r = 0.0f32;
            for b in &arms {
                if b.entry == a.entry {
                    continue;
                }
                // A narrower road forking off (or merging) at a shallow angle
                // and ending here leaves this road's lanes running on; one
                // that carries on across, on an arm that isn't this road's
                // own continuation, is a crossing.
                let crosses = (0..arms.len())
                    .any(|k| Some(k) != own && dot(arms[k].u, b.u) < -SHALLOW_FORK.cos());
                if dot(a.u, b.u) > SHALLOW_FORK.cos() && b.h < a.h - 0.5 && !crosses {
                    continue;
                }
                r = r.max(reach_into(a.u, a.h, b.u, b.h));
            }
            let e = &mut reach[a.entry];
            if a.forward {
                e.1 = e.1.max(r);
            } else {
                e.0 = e.0.max(r);
            }
        }
        for (a, &(back, ahead)) in reach.iter().enumerate().filter(|(_, r)| r.0 + r.1 > 0.0) {
            let s = arms.iter().find(|x| x.entry == a).map_or(0.0, |x| x.s);
            let way = entries[a].0;
            cuts[way].push((s - back - 1.0, s + ahead + 1.0));
        }
    }
    cuts
}

/// Ground radius of the rounded corners between roads at a junction.
pub const CORNER_RADIUS_M: f32 = 5.0;
/// Corners between arms closer than this (radians) are not rounded: the
/// roads are effectively one.
const MIN_CORNER_ANGLE: f32 = 0.08;
/// How far past the tip of a gap a corner's tangent points may be, per pixel
/// of the two roads' half-widths added together.
const MAX_TANGENT_PER_WIDTH: f32 = 4.0;
/// Smallest turning circle radius (the cul-de-sac head), in metres.
pub const TURNING_CIRCLE_M: f32 = 8.0;

/// A rounded pavement corner between two roads meeting at a junction.
struct Fillet {
    /// Asphalt that fills the sharp notch: the corner, then the arc.
    poly: Vec<V>,
    /// The curb arc, drawn as an edge line.
    arc: Vec<V>,
}

/// Edge-line stretches not to draw because a fillet replaces them: per way,
/// (side sign, from arc length, to arc length) along the way's own vertices.
type EdgeCuts = Vec<Vec<(f32, f32, f32)>>;

/// The pavement where three or more road arms meet at a node, gap by gap
/// between neighbouring arms.
#[derive(Default)]
struct JunctionShapes {
    /// Asphalt behind the roads' square-cut ends: up to where two roads'
    /// edges meet, a taper where one road's corner stands out past a
    /// narrower one's edge, or a bevel across an open gap.
    fills: Vec<Vec<V>>,
    /// Rounded corners.
    fillets: Vec<Fillet>,
    /// Straight curbs along the outer side of tapers and bevels.
    curbs: Vec<Vec<V>>,
    /// Edge-line stretches the shapes above replace.
    cuts: EdgeCuts,
}

/// Shape the junctions where three or more road arms meet: each gap between
/// neighbouring arms is filled behind the roads' square ends, and a corner
/// between them gets an arc tangent to both roads' edges.
fn junction_shapes(ways: &[LaneWay], ext: &[Ext], px_per_m: f32) -> JunctionShapes {
    struct Arm {
        way: usize,
        /// Where this way's centre line passes through the junction node.
        node: V,
        /// Arc length of the node along its way.
        s_node: f32,
        /// Whether the arm runs toward higher vertex indices.
        forward: bool,
        u: V,
        /// How far a corner may reach along the arm.
        room: f32,
        /// How far the road reaches to the left and right of its travel
        /// direction.
        ext: Ext,
    }
    // How far an arm's road reaches on the side facing a neighbouring arm.
    let facing = |a: &Arm, right_of_u: bool| {
        // The way's right is the arm's right when the arm runs forward.
        if right_of_u == a.forward {
            a.ext.1
        } else {
            a.ext.0
        }
    };
    /// Drop `arm`'s edge line on the side `normal` points to, from the node
    /// out to `dist` along the arm.
    fn cut_edge(cuts: &mut EdgeCuts, arm: &Arm, normal: V, dist: f32) {
        let right = V(-arm.u.1, arm.u.0);
        let faces_right = normal.0 * right.0 + normal.1 * right.1 > 0.0;
        // Edge side in the way's own travel direction.
        let sign = if faces_right == arm.forward {
            1.0
        } else {
            -1.0
        };
        let (s0, s1) = if arm.forward {
            (arm.s_node - 1.0, arm.s_node + dist)
        } else {
            (arm.s_node - dist, arm.s_node + 1.0)
        };
        cuts[arm.way].push((sign, s0, s1));
    }
    let cums: Vec<Vec<f32>> = ways.iter().map(|w| cumulative(&w.centre)).collect();
    let mut shapes = JunctionShapes {
        cuts: vec![Vec::new(); ways.len()],
        ..Default::default()
    };
    let index = node_index(ways);
    let is_junction = |n: NodeId| index.get(&n).is_some_and(|e| e.len() > 1);
    for entries in index.values().filter(|e| e.len() > 1) {
        let mut arms: Vec<Arm> = Vec::new();
        for &(wi, vi) in entries {
            let c = &ways[wi].centre;
            let node = c[vi];
            let half = ext[wi].0.max(ext[wi].1);
            for (forward, ok) in [(false, vi > 0), (true, vi + 1 < c.len())] {
                if !ok || half <= 0.0 {
                    continue;
                }
                // How far the arm runs before the next junction or the end
                // of the way: the room a corner has, however closely the
                // road's vertices are spaced.
                let cum = &cums[wi];
                let mut j = vi;
                loop {
                    let next = if forward { j + 1 } else { j - 1 };
                    j = next;
                    let end = if forward { j + 1 >= c.len() } else { j == 0 };
                    if end || is_junction(ways[wi].nodes[j]) {
                        break;
                    }
                }
                let len = (cum[j] - cum[vi]).abs();
                if len < 1.0 {
                    continue;
                }
                // Its direction: toward a point a little way along it (about
                // a road-width), not just the next vertex.
                let hw = half;
                let ahead = len.min(2.0 * hw);
                let s = cum[vi] + if forward { ahead } else { -ahead };
                let d = point_at(c, cum, s).sub(node);
                let dl = d.0.hypot(d.1);
                if dl < 1e-3 {
                    continue;
                }
                let u = d.mul(1.0 / dl);
                // The corner is built on a straight arm, so it may only reach
                // as far as the road really is straight: past a bend its
                // tangent points would land off the road.
                let tol = (0.12 * hw).max(1.5);
                let mut straight = len;
                let (mut prev_s, mut prev_dev) = (0.0f32, 0.0f32);
                let mut k = vi;
                while k != j {
                    k = if forward { k + 1 } else { k - 1 };
                    let sd = (cum[k] - cum[vi]).abs();
                    let off = c[k].sub(node);
                    let dev = (u.0 * off.1 - u.1 * off.0).abs();
                    if dev > tol {
                        let t = (tol - prev_dev) / (dev - prev_dev).max(1e-6);
                        straight = prev_s + t.clamp(0.0, 1.0) * (sd - prev_s);
                        break;
                    }
                    prev_s = sd;
                    prev_dev = dev;
                }
                arms.push(Arm {
                    way: wi,
                    node,
                    s_node: cum[vi],
                    forward,
                    u,
                    // Next to another junction the stretch is shared with
                    // its corners (half each); up to a bend it is all ours.
                    room: if straight < len {
                        straight * 0.95
                    } else {
                        len * 0.5
                    },
                    ext: ext[wi],
                });
            }
        }
        if arms.len() < 3 {
            continue;
        }
        let angle = |a: &Arm| a.u.1.atan2(a.u.0);
        arms.sort_by(|a, b| angle(a).total_cmp(&angle(b)));
        let n = arms.len();
        for k in 0..n {
            let (a, b) = (&arms[k], &arms[(k + 1) % n]);
            // The two arms of one way passing through: its own strip joins them.
            if a.way == b.way && a.s_node == b.s_node {
                continue;
            }
            // The gap from `a` round to `b`, 0 to a full turn.
            let mut theta = angle(b) - angle(a);
            if theta <= 0.0 {
                theta += std::f32::consts::TAU;
            }
            // Unit normals pointing out of each road into the gap.
            let na = V(-a.u.1, a.u.0);
            let nb = V(b.u.1, -b.u.0);
            // Each road's corner at the node on the side facing the other.
            let (ha, hb) = (facing(a, true), facing(b, false));
            let (pa0, pb0) = (a.node.add(na.mul(ha)), b.node.add(nb.mul(hb)));
            let dot = |p: V, q: V| p.0 * q.0 + p.1 * q.1;
            // Where the two edge lines meet (each road reaches a different
            // distance on the side facing the other), as distances along
            // each arm from its corner at the node. Only a corner in front
            // of both roads (or just at one's corner) is a real corner.
            let corner = (theta < std::f32::consts::PI - 0.2)
                .then(|| line_cross(pa0, pa0.add(a.u), pb0, pb0.add(b.u)))
                .flatten()
                .map(|p| (p, dot(p.sub(pa0), a.u), dot(p.sub(pb0), b.u)))
                .filter(|&(_, x, y)| x.is_finite() && y.is_finite() && x > -1.0 && y > -1.0);
            let Some((p, x, y)) = corner else {
                // No corner in front of both roads: the gap is open (wider
                // than a straight line) or one road's corner stands out past
                // the other's edge. How far each corner stands out:
                let out_a = dot(pa0.sub(b.node), nb) - hb;
                let out_b = dot(pb0.sub(a.node), na) - ha;
                let (fill, curb) = if out_a > 0.5 && out_a >= out_b {
                    // The narrower road `b` widens to meet `a`'s corner.
                    // From level with `a`'s corner, which may already be a
                    // way along `b`.
                    let level = dot(pa0.sub(pb0), b.u).max(0.0);
                    let t = (level + out_a * TAPER_PER_WIDTH).min(b.room).max(0.0);
                    let tb = pb0.add(b.u.mul(t));
                    cut_edge(&mut shapes.cuts, b, nb, t);
                    (vec![a.node, pa0, tb], vec![pa0, tb])
                } else if out_b > 0.5 {
                    let level = dot(pb0.sub(pa0), a.u).max(0.0);
                    let t = (level + out_b * TAPER_PER_WIDTH).min(a.room).max(0.0);
                    let ta = pa0.add(a.u.mul(t));
                    cut_edge(&mut shapes.cuts, a, na, t);
                    (vec![a.node, ta, pb0], vec![ta, pb0])
                } else {
                    // A bevel across the notch between the two square ends.
                    (vec![a.node, pa0, pb0], vec![pa0, pb0])
                };
                shapes.fills.push(fill);
                let l = curb[1].sub(curb[0]);
                if l.0.hypot(l.1) > 0.5 {
                    shapes.curbs.push(curb);
                }
                continue;
            };
            let (x, y) = (x.max(0.0), y.max(0.0));
            // Behind the roads' square ends, up to where their edges meet.
            shapes.fills.push(vec![a.node, pa0, p, pb0]);
            cut_edge(&mut shapes.cuts, a, na, x);
            cut_edge(&mut shapes.cuts, b, nb, y);
            if theta <= MIN_CORNER_ANGLE {
                continue;
            }
            let tan_half = (theta / 2.0).tan();
            let want = CORNER_RADIUS_M * px_per_m / tan_half;
            // Where the arms are nearly parallel (a ramp splitting off, two
            // carriageways diverging) the tangent points of a full-radius
            // curve are far out and it would fill the whole gap. Keep the
            // rounding near the tip, in proportion to the roads' width.
            let near_tip = MAX_TANGENT_PER_WIDTH * (ha + hb);
            let d = want.min(near_tip).min(a.room - x).min(b.room - y);
            if d < 2.0 {
                continue;
            }
            let rho = d * tan_half;
            let ta = pa0.add(a.u.mul(x + d));
            let tb = pb0.add(b.u.mul(y + d));
            let c = ta.add(na.mul(rho));
            let (a0, a1) = (
                (ta.1 - c.1).atan2(ta.0 - c.0),
                (tb.1 - c.1).atan2(tb.0 - c.0),
            );
            let mut sweep = a1 - a0;
            while sweep > std::f32::consts::PI {
                sweep -= 2.0 * std::f32::consts::PI;
            }
            while sweep < -std::f32::consts::PI {
                sweep += 2.0 * std::f32::consts::PI;
            }
            let arc: Vec<V> = (0..=10)
                .map(|i| {
                    let t = a0 + sweep * i as f32 / 10.0;
                    V(c.0 + rho * t.cos(), c.1 + rho * t.sin())
                })
                .collect();
            // The notch fill reaches well into both roads (half their
            // half-width, at least 1.5 px), so neither a seam along the
            // edges nor a road that is a little off its straight arm leaves
            // a sliver of gap.
            // It closes at the corner itself: pushed into the roads too, at
            // a sharp corner it would land far off and the outline would
            // cross itself (the gap's own fill covers up to the corner).
            let (ka, kb) = ((ha * 0.5).max(1.5), (hb * 0.5).max(1.5));
            let (ta_in, tb_in) = (ta.sub(na.mul(ka)), tb.sub(nb.mul(kb)));
            let mut poly = vec![ta_in];
            poly.extend(arc.iter().copied());
            poly.push(tb_in);
            poly.push(p);
            shapes.fillets.push(Fillet { poly, arc });
            // The straight edge from the node out to the tangent point goes.
            cut_edge(&mut shapes.cuts, a, na, x + d);
            cut_edge(&mut shapes.cuts, b, nb, y + d);
        }
    }
    shapes
}

/// How small (inscribed radius, in units of the widest road's half-width) an
/// enclosed space between roads may be before it is paved over.
const ISLAND_FILL: f32 = 1.5;

/// The spaces enclosed by three or four stretches of road between junctions
/// that are too small to be anything but road: where two carriageways merge
/// just past a crossing, say, the roads themselves nearly cover the space
/// between them, and what's left would be drawn as a sliver of ground with
/// tiny rounded corners. Each is the polygon of the roads' centre lines
/// around it.
fn islands(ways: &[LaneWay], half_px: &[f32]) -> Vec<Vec<V>> {
    let index = node_index(ways);
    let junction = |n: NodeId| index.get(&n).is_some_and(|e| e.len() > 1);
    // Stretches of road between consecutive junction nodes: (from, to,
    // centre line, half-width).
    let mut edges: Vec<(NodeId, NodeId, Vec<V>, f32)> = Vec::new();
    for (wi, w) in ways.iter().enumerate() {
        if w.nodes.len() != w.centre.len() {
            continue;
        }
        let stops: Vec<usize> = (0..w.nodes.len())
            .filter(|&i| w.nodes[i] != NO_NODE && junction(w.nodes[i]))
            .collect();
        for p in stops.windows(2) {
            let (i, j) = (p[0], p[1]);
            if w.nodes[i] != w.nodes[j] {
                edges.push((
                    w.nodes[i],
                    w.nodes[j],
                    w.centre[i..=j].to_vec(),
                    half_px[wi],
                ));
            }
        }
    }
    // Edge `k` walked from `n` to its other end.
    let walk = |k: usize, n: NodeId| -> Option<(NodeId, Vec<V>)> {
        let (a, b, line, _) = &edges[k];
        if *a == n {
            Some((*b, line.clone()))
        } else if *b == n {
            Some((*a, line.iter().rev().copied().collect()))
        } else {
            None
        }
    };
    // The stretches at each junction node.
    let mut at_node: HashMap<NodeId, Vec<usize>> = HashMap::new();
    for (k, e) in edges.iter().enumerate() {
        at_node.entry(e.0).or_default().push(k);
        at_node.entry(e.1).or_default().push(k);
    }
    let other_end = |k: usize, n: NodeId| {
        let e = &edges[k];
        if e.0 == n {
            Some(e.1)
        } else if e.1 == n {
            Some(e.0)
        } else {
            None
        }
    };
    // Cycles of three or four stretches, each found from its lowest edge
    // (every other edge in it numbered higher).
    let mut cycles: Vec<Vec<usize>> = Vec::new();
    for (k0, edge) in edges.iter().enumerate() {
        let (start, n1) = (edge.0, edge.1);
        let next = |at: NodeId, used: &[usize]| -> Vec<(usize, NodeId)> {
            at_node
                .get(&at)
                .into_iter()
                .flatten()
                .copied()
                .filter(|&k| k > k0 && !used.contains(&k))
                .filter_map(|k| other_end(k, at).map(|n| (k, n)))
                .collect()
        };
        for (k1, n2) in next(n1, &[k0]) {
            if n2 == start {
                continue;
            }
            for (k2, n3) in next(n2, &[k0, k1]) {
                if n3 == start {
                    cycles.push(vec![k0, k1, k2]);
                    continue;
                }
                for (k3, n4) in next(n3, &[k0, k1, k2]) {
                    if n4 == start {
                        cycles.push(vec![k0, k1, k2, k3]);
                    }
                }
            }
        }
    }
    let mut seen: Vec<Vec<usize>> = Vec::new();
    let mut out = Vec::new();
    for cycle in cycles {
        let mut key = cycle.clone();
        key.sort_unstable();
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        // The polygon, walking the cycle from the first edge's start.
        let mut poly: Vec<V> = Vec::new();
        let mut at = edges[cycle[0]].0;
        let mut ok = true;
        for &k in &cycle {
            let Some((next, line)) = walk(k, at) else {
                ok = false;
                break;
            };
            poly.extend(line.iter().skip(if poly.is_empty() { 0 } else { 1 }));
            at = next;
        }
        if !ok || poly.len() < 3 {
            continue;
        }
        let area = poly
            .iter()
            .zip(poly.iter().cycle().skip(1))
            .map(|(p, q)| p.0 * q.1 - q.0 * p.1)
            .sum::<f32>()
            .abs()
            / 2.0;
        let perimeter: f32 = poly
            .iter()
            .zip(poly.iter().cycle().skip(1))
            .map(|(p, q)| (q.0 - p.0).hypot(q.1 - p.1))
            .sum();
        let widest = cycle.iter().map(|&k| edges[k].3).fold(0.0f32, f32::max);
        if perimeter > 0.0 && 2.0 * area / perimeter < ISLAND_FILL * widest {
            out.push(poly);
        }
    }
    out
}

/// A circle of radius `r` around `c`, as a polygon.
fn disc(c: V, r: f32) -> Vec<V> {
    (0..24)
        .map(|i| {
            let t = i as f32 / 24.0 * std::f32::consts::TAU;
            V(c.0 + r * t.cos(), c.1 + r * t.sin())
        })
        .collect()
}

/// Turning circle discs: for each way, a polygon around each of its nodes
/// tagged `highway=turning_circle`.
fn turning_circles(ways: &[LaneWay], half_px: &[f32], px_per_m: f32) -> Vec<(usize, Vec<V>)> {
    let mut out = Vec::new();
    for (wi, w) in ways.iter().enumerate() {
        for &vi in &w.circles {
            let Some(&c) = w.centre.get(vi) else { continue };
            let r = (TURNING_CIRCLE_M * px_per_m).max(half_px[wi] + 3.0 * px_per_m);
            let poly = (0..32)
                .map(|i| {
                    let t = i as f32 / 32.0 * std::f32::consts::TAU;
                    V(c.0 + r * t.cos(), c.1 + r * t.sin())
                })
                .collect();
            out.push((wi, poly));
        }
    }
    out
}

/// Paint every road's lanes. All the asphalt goes down first, then all the
/// markings (trimmed where roads cross or join), so a crossing road's
/// markings no longer run over or under the intersection. `px_per_m` is
/// screen pixels per ground metre. Returns how many roads were drawn; none
/// when lanes would be too narrow to read, so the ordinary strokes stay.
pub fn paint_all(
    window: &mut Window,
    o: Point<Pixels>,
    ways: &[LaneWay],
    left_hand: bool,
    px_per_m: f32,
) -> usize {
    paint_all_on(
        &mut WindowCanvas {
            window,
            o,
            asphalt_alpha: 1.0,
        },
        ways,
        left_hand,
        px_per_m,
    )
}

/// [`paint_all`] on any [`Canvas`], with `ways` in canvas pixels.
pub fn paint_all_on(c: &mut dyn Canvas, ways: &[LaneWay], left_hand: bool, px_per_m: f32) -> usize {
    if LANE_WIDTH_M * px_per_m < MIN_LANE_PX {
        return 0;
    }
    let mut ways = merge_continuations(ways);
    let ways = &mut ways[..];
    let all_bands: Vec<Vec<Band>> = ways.iter().map(|w| bands(&w.cfg, left_hand)).collect();
    // How far each road reaches left and right of its centre line. (A
    // turn lane makes one side reach further.)
    let ext: Vec<Ext> = all_bands
        .iter()
        .map(|b| {
            let (l, r) = asphalt_edges(b);
            ((-l * px_per_m).max(0.0), (r * px_per_m).max(0.0))
        })
        .collect();
    let half_px: Vec<f32> = ext.iter().map(|e| e.0.max(e.1)).collect();
    smooth_bends(ways, &half_px);
    smooth_joints(ways, &half_px);
    let ways = &*ways;
    let drawable = |i: usize| ways[i].centre.len() >= 2 && !all_bands[i].is_empty();
    c.stage("asphalt");
    for (i, w) in ways.iter().enumerate().filter(|&(i, _)| drawable(i)) {
        paint_asphalt(c, &w.centre, &all_bands[i], px_per_m);
    }
    let mut tapers = tapers(ways, &ext, px_per_m);
    for t in &mut tapers {
        t.links = divider_links(&all_bands[t.way], &all_bands[t.other], t.same_dir);
    }
    c.stage("taper");
    for t in &tapers {
        c.fill(&t.poly, ASPHALT);
    }
    // Where two ways meet end to end at an angle (a smoothed joint between
    // different layouts), their square ends leave a hairline wedge on the
    // outside of the bend: fill it, and carry the curb across.
    c.stage("patch");
    let mut joint_curbs: Vec<Vec<V>> = Vec::new();
    for entries in node_index(ways).values() {
        let [(a, va), (b, vb)] = entries[..] else {
            continue;
        };
        let last = |w: usize| ways[w].centre.len() - 1;
        if a == b || !(va == 0 || va == last(a)) || !(vb == 0 || vb == last(b)) {
            continue;
        }
        if last(a) == 0 || last(b) == 0 {
            continue;
        }
        let unit = |p: V, q: V| {
            let d = q.sub(p);
            d.mul(1.0 / d.0.hypot(d.1).max(1e-6))
        };
        let (ca, cb) = (&ways[a].centre, &ways[b].centre);
        let node = ca[va];
        // Into the node along `a`, out of it along `b`.
        let ua = if va == 0 {
            unit(ca[1], ca[0])
        } else {
            unit(ca[va - 1], ca[va])
        };
        let ub = if vb == 0 {
            unit(cb[0], cb[1])
        } else {
            unit(cb[vb], cb[vb - 1])
        };
        let cross = ua.0 * ub.1 - ua.1 * ub.0;
        if cross.abs() < 1e-3 {
            continue;
        }
        // The outside of the bend: left of travel on a right turn.
        let side = if cross > 0.0 { -1.0f32 } else { 1.0 };
        // How far each way reaches on that side (its extents are left and
        // right of its own node order).
        let reach = |w: usize, along_order: bool| {
            let right = (side > 0.0) == along_order;
            if right {
                ext[w].1
            } else {
                ext[w].0
            }
        };
        let h = reach(a, va != 0).max(reach(b, vb == 0));
        let (pa, pb) = (
            node.add(V(-ua.1, ua.0).mul(side * h)),
            node.add(V(-ub.1, ub.0).mul(side * h)),
        );
        c.fill(&[node, pa, pb], ASPHALT);
        joint_curbs.push(vec![pa, pb]);
    }
    for entries in node_index(ways).values().filter(|e| e.len() > 1) {
        let r = entries
            .iter()
            .map(|&(w, _)| ext[w].0.min(ext[w].1))
            .fold(f32::MAX, f32::min)
            * 0.98;
        let (w0, v0) = entries[0];
        if r > 1.0 && r.is_finite() {
            c.fill(&disc(ways[w0].centre[v0], r), ASPHALT);
        }
    }
    let junctions = junction_shapes(ways, &ext, px_per_m);
    let edge_cuts = &junctions.cuts;
    c.stage("junction");
    for poly in &junctions.fills {
        c.fill(poly, ASPHALT);
    }
    c.stage("fillet");
    for f in &junctions.fillets {
        c.fill(&f.poly, ASPHALT);
    }
    // Spaces between roads too small to be anything but road are paved;
    // nothing inside them (edge lines, curbs, rounded corners) is drawn.
    let island_polys = islands(ways, &half_px);
    c.stage("island");
    for poly in &island_polys {
        c.fill(poly, ASPHALT);
    }
    let island_clips: Vec<ClipPoly> = island_polys
        .iter()
        .map(|p| ClipPoly::new(usize::MAX, p.clone()))
        .collect();
    let circles = turning_circles(ways, &half_px, px_per_m);
    c.stage("circle");
    for (_, poly) in &circles {
        c.fill(poly, ASPHALT);
    }
    let cuts = junction_cuts(ways, &half_px);
    // Coloured lanes, over the junction asphalt but stopping where the
    // markings and edge lines do, so they end square before a junction.
    c.stage("tints");
    for (i, w) in ways.iter().enumerate().filter(|&(i, _)| drawable(i)) {
        let own: Vec<&Taper> = tapers.iter().filter(|t| t.way == i).collect();
        paint_tints(
            c,
            &w.centre,
            &w.cfg,
            &all_bands[i],
            px_per_m,
            &own,
            &cuts[i],
            &edge_cuts[i],
        );
    }
    c.stage("markings");
    // Edge lines stop at the asphalt of other roads. A road continuing into
    // this one end to end is no obstacle.
    let mut partners: Vec<Vec<usize>> = vec![Vec::new(); ways.len()];
    for entries in node_index(ways).values() {
        if let [(a, va), (b, vb)] = entries[..] {
            let end = |w: usize, v: usize| v == 0 || v + 1 == ways[w].centre.len();
            if end(a, va) && end(b, vb) {
                partners[a].push(b);
                partners[b].push(a);
            }
        }
    }
    let clips: Vec<ClipPoly> = (0..ways.len())
        .filter(|&i| drawable(i) && half_px[i] > 2.0)
        .map(|i| {
            let (l, r) = (ext[i].0 - 1.0, ext[i].1 - 1.0);
            ClipPoly::new(i, strip(&ways[i].centre, -l, r))
        })
        .collect();
    // Turning circles hide the edge lines inside them.
    let disc_clips: Vec<ClipPoly> = circles
        .iter()
        .map(|(_, poly)| ClipPoly::new(usize::MAX, poly.clone()))
        .collect();
    let mut drawn = 0;
    for (i, w) in ways.iter().enumerate().filter(|&(i, _)| drawable(i)) {
        let mut others: Vec<&ClipPoly> = clips
            .iter()
            .filter(|c| c.way != i && !partners[i].contains(&c.way))
            .collect();
        others.extend(disc_clips.iter());
        others.extend(island_clips.iter());
        let own_tapers: Vec<&Taper> = tapers.iter().filter(|t| t.way == i).collect();
        paint_markings(
            c,
            &w.centre,
            &w.cfg,
            &all_bands[i],
            px_per_m,
            &cuts[i],
            &others,
            &own_tapers,
            &edge_cuts[i],
        );
        drawn += 1;
    }
    // Curbs: the arcs of rounded corners, the straight sides of junction
    // tapers and bevels, and the rim of each turning circle outside the
    // roads' own asphalt.
    let mut all: Vec<&ClipPoly> = clips.iter().collect();
    all.extend(island_clips.iter());
    for f in &junctions.fillets {
        // A corner rounded inside a paved-over space isn't there.
        let mid = f.arc[f.arc.len() / 2];
        if island_clips.iter().any(|c| c.contains(mid)) {
            continue;
        }
        c.stroke(&f.arc, 1.0, LANE_LINE);
    }
    for curb in junctions.curbs.iter().chain(&joint_curbs) {
        for p in outside(curb, &all) {
            c.stroke(&p, 1.0, LANE_LINE);
        }
    }
    for (_, poly) in &circles {
        let mut ring = poly.clone();
        ring.push(ring[0]);
        for p in outside(&ring, &all) {
            c.stroke(&p, 1.0, LANE_LINE);
        }
    }
    drawn
}

/// The way's asphalt, edge to edge.
fn paint_asphalt(cv: &mut dyn Canvas, centre: &[V], bands: &[Band], px_per_m: f32) {
    if bands.is_empty() {
        return;
    }
    let (left, right) = asphalt_edges(bands);
    let px = |m: f32| m * px_per_m;
    cv.fill(&strip(centre, px(left), px(right)), ASPHALT);
}

/// A band's fill, if it has one.
fn band_tint(c: &LaneConfig, b: &Band) -> Option<u32> {
    match b.kind {
        BandKind::Lane { .. } => c.group(b.group).and_then(|d| lane_tint(d, b.lane)),
        // An advisory lane is open to cars: no colour of its own.
        BandKind::Cycle(cs) => (!cs.advisory).then_some(BIKE_TINT),
        BandKind::Kerb => Some(KERB_STRIP),
        BandKind::Parking(_, place) => Some(match place {
            Place::Road => PARKING_TINT,
            Place::Bay => PARKING_BAY_TINT,
            Place::HalfKerb | Place::Kerb => PARKING_KERB_TINT,
        }),
    }
}

/// Coloured lanes, except within the `cut` arc-length ranges (junctions)
/// and, on each side, where that side's edge line is cut (`edge_cuts`, the
/// rounded corners). The side cycle lanes, tracks and kerb strips are
/// measured in from the edge lines, so that they move out with the edge
/// through a lane-count taper; the others keep to the centre line.
#[allow(clippy::too_many_arguments)]
fn paint_tints(
    cv: &mut dyn Canvas,
    centre: &[V],
    c: &LaneConfig,
    bands: &[Band],
    px_per_m: f32,
    tapers: &[&Taper],
    cut: &[(f32, f32)],
    edge_cuts: &[(f32, f32, f32)],
) {
    let (Some(first), Some(last)) = (bands.first(), bands.last()) else {
        return;
    };
    let px = |m: f32| m * px_per_m;
    let cum = cumulative(centre);
    let ranges = |sign: f32| -> Vec<(f32, f32)> {
        cut.iter()
            .copied()
            .chain(edge_cuts.iter().filter(|e| e.0 == sign).map(|e| (e.1, e.2)))
            .collect()
    };
    let outer = |b: &&Band| !matches!(b.kind, BandKind::Lane { .. });
    let left: Vec<&Band> = bands.iter().take_while(outer).collect();
    let right: Vec<&Band> = bands.iter().rev().take_while(outer).collect();
    for b in bands
        .iter()
        .filter(|b| matches!(b.kind, BandKind::Lane { .. }))
    {
        let Some(t) = band_tint(c, b) else { continue };
        let sign = if b.from + b.to < 0.0 { -1.0 } else { 1.0 };
        for piece in without(centre, &cum, &ranges(sign)) {
            cv.fill(&strip(&piece, px(b.from), px(b.to)), t);
        }
    }
    for (sign, stack) in [(-1.0f32, left), (1.0, right)] {
        if stack.is_empty() {
            continue;
        }
        let hw = px(if sign < 0.0 { -first.from } else { last.to });
        let (edge, along) = edge_line(centre, sign, hw.max(0.0), tapers);
        let pieces = without(&edge, &along, &ranges(sign));
        // Parking stops short of each junction.
        let setback = px(PARKING_SETBACK_M);
        let parking_cuts: Vec<(f32, f32)> = ranges(sign)
            .into_iter()
            .map(|(a, e)| (a - setback, e + setback))
            .collect();
        let parking_pieces = without(&edge, &along, &parking_cuts);
        let mut depth = 0.0;
        for b in stack {
            let w = px(b.to - b.from);
            if let Some(t) = band_tint(c, b) {
                let pieces = if b.kind.is_parking() {
                    &parking_pieces
                } else {
                    &pieces
                };
                for piece in pieces {
                    let mut poly = offset_polyline(piece, -sign * depth);
                    let mut inner = offset_polyline(piece, -sign * (depth + w));
                    inner.reverse();
                    poly.extend(inner);
                    cv.fill(&poly, t);
                }
            }
            depth += w;
        }
    }
}

/// Where a lane's bike glyph points: its travel direction along the way's
/// node order (`1.0`), against it (`-1.0`), or `None` for both ways.
fn bike_heading(b: &Band) -> Option<f32> {
    match b.kind {
        BandKind::Cycle(cs) => match cs.dir {
            CycleDir::Forward => Some(1.0),
            CycleDir::Backward => Some(-1.0),
            CycleDir::Both => None,
        },
        _ => Some(if b.group == Group::Backward {
            -1.0
        } else {
            1.0
        }),
    }
}

/// Dividers, edges and arrows, except within the `cut` arc-length ranges.
#[allow(clippy::too_many_arguments)]
fn paint_markings(
    cv: &mut dyn Canvas,
    centre: &[V],
    c: &LaneConfig,
    bands: &[Band],
    px_per_m: f32,
    cut: &[(f32, f32)],
    clips: &[&ClipPoly],
    tapers: &[&Taper],
    edge_cuts: &[(f32, f32, f32)],
) {
    if bands.is_empty() {
        return;
    }
    let px = |m: f32| m * px_per_m;
    let cum = cumulative(centre);
    // A marking line at `m` metres from the centre, as the pieces left after
    // trimming (offset lines share the centre's vertices, so its arc lengths
    // apply).
    let total = *cum.last().unwrap_or(&0.0);
    // A line moving across through a taper: from `from` metres off the centre
    // line where the taper starts to `to` at the shared node, easing in and
    // out, as a polyline `d` px further right.
    let moving = |t: &Taper, from: f32, to: f32, d: f32| -> Vec<V> {
        let (s0, s1) = if t.at_start {
            (0.0, t.len.min(total))
        } else {
            ((total - t.len).max(0.0), total)
        };
        let mut stops: Vec<f32> = cum.iter().copied().filter(|&s| s > s0 && s < s1).collect();
        // Enough points for the ease to read as a curve.
        stops.extend((0..=12).map(|k| s0 + (s1 - s0) * k as f32 / 12.0));
        stops.sort_by(f32::total_cmp);
        stops.dedup_by(|a, b| (*a - *b).abs() < 1e-3);
        let pts: Vec<V> = stops.iter().map(|&s| point_at(centre, &cum, s)).collect();
        let unit = offset_polyline(&pts, 1.0);
        pts.iter()
            .zip(&unit)
            .zip(&stops)
            .map(|((p, u), &s)| {
                let k = if t.at_start {
                    1.0 - s / t.len
                } else {
                    1.0 - (total - s) / t.len
                }
                .clamp(0.0, 1.0);
                let k = k * k * (3.0 - 2.0 * k);
                p.add(u.sub(*p).mul(px(from + (to - from) * k) + d))
            })
            .collect()
    };
    // Dividers: dashed within a direction, double yellow between them. One
    // that carries on into a differently laid out way moves across through
    // the taper to meet its counterpart there.
    for w in bands.windows(2) {
        let (m, kind) = (w[0].to, line_between(&w[0], &w[1]));
        let is_centre = kind == Line::Centre;
        let mut own_cut: Vec<(f32, f32)> = cut.to_vec();
        let mut moves: Vec<(&Taper, f32)> = Vec::new();
        for t in tapers {
            let to: Vec<f32> = t
                .links
                .iter()
                .filter(|l| l.2 == kind && (l.0 - m).abs() < 1e-3 && (l.1 - l.0).abs() > 0.05)
                .map(|l| l.1)
                .collect();
            if to.is_empty() {
                continue;
            }
            own_cut.push(if t.at_start {
                (-1.0, t.len)
            } else {
                (total - t.len, total + 1.0)
            });
            moves.extend(to.into_iter().map(|to| (*t, to)));
        }
        let offsets: &[f32] = if is_centre { &[-1.2, 1.2] } else { &[0.0] };
        for &d in offsets {
            let mut lines = without(&offset_polyline(centre, px(m) + d), &cum, &own_cut);
            lines.extend(moves.iter().map(|&(t, to)| moving(t, m, to, d)));
            for p in lines {
                match kind {
                    Line::Centre => cv.stroke(&p, 1.0, CENTRE_LINE),
                    Line::Solid => cv.stroke(&p, 1.0, LANE_LINE),
                    Line::Dashed => dashed(cv, &p, 1.0, LANE_LINE, px(DASH_M), px(DASH_GAP_M)),
                }
            }
        }
    }
    // Parking stalls: a tick between each pair, straight across for
    // perpendicular bays, slanted for diagonal ones and short at the kerb
    // for parallel ones. Not through junctions or tapers, where the bay's
    // edge moves.
    for b in bands {
        let BandKind::Parking(shape, _) = b.kind else {
            continue;
        };
        let taper_cut: Vec<(f32, f32)> = tapers
            .iter()
            .map(|t| {
                if t.at_start {
                    (-1.0, t.len)
                } else {
                    (total - t.len, total + 1.0)
                }
            })
            .collect();
        let kerb_side = if b.from + b.to < 0.0 { b.from } else { b.to };
        let inner_side = if b.from + b.to < 0.0 { b.to } else { b.from };
        let step = px(STALL_M);
        if step < MIN_STALL_PX {
            continue;
        }
        let setback = px(PARKING_SETBACK_M);
        let mut s = step / 2.0;
        while s < total - step / 4.0 {
            let blocked = cut
                .iter()
                .any(|&(a, e)| s >= a - 1.0 - setback && s <= e + 1.0 + setback)
                || taper_cut.iter().any(|&(a, e)| s >= a - 1.0 && s <= e + 1.0);
            if !blocked {
                let p = point_at(centre, &cum, s);
                let q = point_at(centre, &cum, (s + 2.0).min(total));
                let d = q.sub(point_at(centre, &cum, (s - 2.0).max(0.0)));
                let dir = d.mul(1.0 / d.0.hypot(d.1).max(1e-6));
                let n = V(-dir.1, dir.0);
                let at = |m: f32| p.add(n.mul(px(m)));
                let (outer, inner) = match shape {
                    ParkingShape::Parallel => {
                        (kerb_side, kerb_side + (inner_side - kerb_side) * 0.4)
                    }
                    _ => (kerb_side, inner_side),
                };
                let slant = match shape {
                    ParkingShape::Diagonal => dir.mul(px(b.to - b.from) * 0.9),
                    _ => V(0.0, 0.0),
                };
                cv.stroke(&[at(outer).add(slant), at(inner)], 1.0, LANE_LINE);
            }
            s += step;
        }
    }
    // Road edges follow any flare and stop at other roads' asphalt.
    for sign in [-1.0f32, 1.0] {
        // Distance of this edge from the centre line.
        let (left_edge, right_edge) = asphalt_edges(bands);
        let hw = if sign < 0.0 {
            -left_edge * px_per_m
        } else {
            right_edge * px_per_m
        };
        let (line, along) = edge_line(centre, sign, hw.max(0.0), tapers);
        let drop: Vec<(f32, f32)> = edge_cuts
            .iter()
            .filter(|c| c.0 == sign)
            .map(|c| (c.1, c.2))
            .collect();
        // Cut by position along the centre line, which is what the ranges
        // are measured in.
        for piece in without(&line, &along, &drop) {
            for p in outside(&piece, clips) {
                cv.stroke(&p, 1.0, LANE_LINE);
            }
        }
    }
    // turn:lanes arrows at the middle of the longest segment, unless that is
    // inside a junction, at their painted length.
    let len = px(TURN_ARROW_M);
    let site = arrow_site(centre, &cum, len * 2.0)
        .filter(|&(_, _, s)| !cut.iter().any(|&(a, b)| s > a - len && s < b + len));
    if let Some((mid, dir, _)) = site {
        let normal = V(-dir.1, dir.0);
        for b in bands {
            let at = mid.add(normal.mul(px((b.from + b.to) / 2.0)));
            let arrows: Option<&[Arrow]> = c
                .group(b.group)
                .filter(|_| matches!(b.kind, BandKind::Lane { .. }))
                .and_then(|d| d.arrows.as_ref())
                .and_then(|a| a.get(b.lane))
                .map(Vec::as_slice);
            // A cycle lane without turn arrows gets a bicycle, and an arrow
            // ahead of it when it runs one way.
            if b.kind.is_bike() && arrows.is_none() {
                let heading = bike_heading(b);
                paint_bike(
                    cv,
                    at,
                    dir.mul(heading.unwrap_or(1.0)),
                    px(b.to - b.from),
                    heading.is_some(),
                );
                continue;
            }
            let Some(arrows) = arrows else { continue };
            match b.group {
                Group::Forward | Group::Backward => {
                    let h = if b.group == Group::Forward {
                        dir
                    } else {
                        dir.mul(-1.0)
                    };
                    // Long and narrow like a painted arrow: squeezed across
                    // so a turn arm stays inside its lane, with a thin stem.
                    let reach = 0.5 * len; // a turn arm's sideways reach
                    let k = (0.4 * px(b.to - b.from) / reach).min(1.0);
                    let mut narrow = Squeezed {
                        inner: &mut *cv,
                        origin: at,
                        along: h,
                        k,
                    };
                    let stem = px(0.3).max(1.4);
                    lane_glyph_sized_on(
                        &mut narrow,
                        at.sub(h.mul(len / 2.0)),
                        h,
                        len,
                        stem,
                        arrows,
                    );
                }
                Group::BothWays => {}
            }
        }
        // `shared_lane`: a sharrow in the outermost traffic lane on that
        // side, ahead of any turn arrow there.
        let car = |b: &&Band| matches!(b.kind, BandKind::Lane { bike: false });
        let sides = [
            (c.cycle_left, bands.iter().find(car)),
            (c.cycle_right, bands.iter().rev().find(car)),
        ];
        for (side, lane) in sides {
            let (Some(cs), Some(b)) = (side, lane) else {
                continue;
            };
            if cs.kind != CycleKind::SharedLane {
                continue;
            }
            let h = dir.mul(if b.group == Group::Backward {
                -1.0
            } else {
                1.0
            });
            let at = mid
                .add(normal.mul(px((b.from + b.to) / 2.0)))
                .add(h.mul(len * 1.6));
            let w = px(CYCLE_LANE_M);
            paint_bike(cv, at, h, w, false);
            for k in [0.55f32, 0.8] {
                let tip = at.add(h.mul(w * k));
                let side = V(-h.1, h.0).mul(w * 0.3);
                let back = tip.sub(h.mul(w * 0.2));
                cv.stroke(
                    &[back.sub(side), tip, back.add(side)],
                    (w / 10.0).max(1.0),
                    ARROW,
                );
            }
        }
    }
}

/// A [`Canvas`] that squeezes what is drawn on it across the line through
/// `origin` along `along` (a unit vector) by `k`, leaving lengths along it
/// and stroke widths alone.
struct Squeezed<'a> {
    inner: &'a mut dyn Canvas,
    origin: V,
    along: V,
    k: f32,
}

impl Squeezed<'_> {
    fn map(&self, pts: &[V]) -> Vec<V> {
        let (a, n) = (self.along, V(-self.along.1, self.along.0));
        pts.iter()
            .map(|p| {
                let d = p.sub(self.origin);
                let (s, t) = (d.0 * a.0 + d.1 * a.1, d.0 * n.0 + d.1 * n.1);
                self.origin.add(a.mul(s)).add(n.mul(t * self.k))
            })
            .collect()
    }
}

impl Canvas for Squeezed<'_> {
    fn fill(&mut self, pts: &[V], colour: u32) {
        let pts = self.map(pts);
        self.inner.fill(&pts, colour);
    }
    fn stroke(&mut self, pts: &[V], width: f32, colour: u32) {
        let pts = self.map(pts);
        self.inner.stroke(&pts, width, colour);
    }
}

/// A painted bicycle `w` px wide centred on `at`, upright for a rider going
/// along `h`, and with `arrow` a direction arrow ahead of it. Too small to
/// read, it's left out.
fn paint_bike(cv: &mut dyn Canvas, at: V, h: V, w: f32, arrow: bool) {
    if w < 5.0 {
        return;
    }
    let s = w * 0.8;
    let back = if arrow { s * 0.4 } else { 0.0 };
    bike_glyph_on(cv, at.sub(h.mul(back)), h, s, ARROW);
    if arrow {
        let len = s * 0.8;
        lane_glyph_on(
            cv,
            at.sub(h.mul(back)).add(h.mul(s * 0.45)),
            h,
            len,
            &[Arrow::Through],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Symmetric extents from half-widths.
    fn sym(half: &[f32]) -> Vec<Ext> {
        half.iter().map(|&h| (h, h)).collect()
    }

    fn cfg(tags: &[(&str, &str)]) -> LaneConfig {
        let mut t = Tags::default();
        for (k, v) in tags {
            t.insert(*k, *v);
        }
        LaneConfig::read(&t)
    }

    #[test]
    fn two_way_road_centres_its_lanes_on_the_way() {
        let c = cfg(&[("highway", "primary"), ("lanes", "4")]);
        let b = bands(&c, false);
        assert_eq!(b.len(), 4);
        assert_eq!(b[0].from, -6.0);
        assert_eq!(b[3].to, 6.0);
        // Backward lanes on the left (looking along the way), forward right.
        assert!(b[..2].iter().all(|x| x.group == Group::Backward));
        assert!(b[2..].iter().all(|x| x.group == Group::Forward));
        // Backward's leftmost lane is the one at the way's right.
        assert_eq!(b[1].lane, 0);
    }

    #[test]
    fn lane_at_finds_the_lane_under_a_point() {
        // 4 lanes, 3 m each, heading east: backward lanes are the north half
        // (left of travel), forward the south half.
        let c = cfg(&[("highway", "primary"), ("lanes", "4")]);
        let line = [V(0.0, 0.0), V(100.0, 0.0)];
        let at = |y: f32| lane_at(&line, &c, false, 2.0, V(50.0, y));
        // 2 px per metre: forward lane 0 spans 0..3 m = 0..6 px south.
        assert_eq!(at(3.0), Some((Group::Forward, 0)));
        assert_eq!(at(9.0), Some((Group::Forward, 1)));
        // Backward lane 0 is the one against the centre line, to the north.
        assert_eq!(at(-3.0), Some((Group::Backward, 0)));
        assert_eq!(at(-9.0), Some((Group::Backward, 1)));
        // Off the road.
        assert_eq!(at(14.0), None);
        assert_eq!(at(-14.0), None);
    }

    #[test]
    fn lane_at_ignores_parking_and_cycle_bands() {
        let c = cfg(&[
            ("highway", "secondary"),
            ("lanes", "2"),
            ("parking:right", "lane"),
            ("cycleway:left", "lane"),
        ]);
        let line = [V(0.0, 0.0), V(100.0, 0.0)];
        let b = bands(&c, false);
        let park = b.iter().find(|b| b.kind.is_parking()).unwrap();
        let mid = (park.from + park.to) / 2.0 * 2.0;
        assert_eq!(lane_at(&line, &c, false, 2.0, V(50.0, mid)), None);
        let cyc = b
            .iter()
            .find(|b| matches!(b.kind, BandKind::Cycle(_)))
            .unwrap();
        let mid = (cyc.from + cyc.to) / 2.0 * 2.0;
        assert_eq!(lane_at(&line, &c, false, 2.0, V(50.0, mid)), None);
    }

    #[test]
    fn pick_at_finds_parking_and_cycle_bands_by_side() {
        let c = cfg(&[
            ("highway", "secondary"),
            ("lanes", "2"),
            ("parking:right", "lane"),
            ("cycleway:left", "lane"),
        ]);
        let line = [V(0.0, 0.0), V(100.0, 0.0)];
        let b = bands(&c, false);
        let mid_px = |b: &Band| (b.from + b.to) / 2.0 * 2.0;
        let pick = |y: f32| pick_at(&line, &c, false, 2.0, V(50.0, y));
        let park = b.iter().find(|b| b.kind.is_parking()).unwrap();
        assert_eq!(pick(mid_px(park)), Some(Pick::Parking(Side::Right)));
        let cyc = b
            .iter()
            .find(|b| matches!(b.kind, BandKind::Cycle(_)))
            .unwrap();
        assert_eq!(pick(mid_px(cyc)), Some(Pick::Cycle(Side::Left)));
        // A traffic lane is still a lane, and past the outer band is off the road.
        assert_eq!(pick(3.0), Some(Pick::Lane(Group::Forward, 0)));
        assert_eq!(pick(60.0), None);
    }

    #[test]
    fn pick_at_skips_the_kerb_before_a_cycle_track() {
        let c = cfg(&[
            ("highway", "secondary"),
            ("lanes", "2"),
            ("cycleway:right", "track"),
        ]);
        let line = [V(0.0, 0.0), V(100.0, 0.0)];
        let b = bands(&c, false);
        let kerb = b.iter().find(|b| b.kind == BandKind::Kerb).unwrap();
        let mid = (kerb.from + kerb.to) / 2.0 * 2.0;
        assert_eq!(pick_at(&line, &c, false, 2.0, V(50.0, mid)), None);
        let track = b
            .iter()
            .find(|b| matches!(b.kind, BandKind::Cycle(_)))
            .unwrap();
        let mid = (track.from + track.to) / 2.0 * 2.0;
        assert_eq!(
            pick_at(&line, &c, false, 2.0, V(50.0, mid)),
            Some(Pick::Cycle(Side::Right))
        );
    }

    #[test]
    fn pick_at_follows_the_way_direction_for_sides() {
        // Heading west, the way's right is north: a parking bay tagged on the
        // right is drawn north of the line.
        let c = cfg(&[
            ("highway", "secondary"),
            ("lanes", "2"),
            ("parking:right", "lane"),
        ]);
        let line = [V(100.0, 0.0), V(0.0, 0.0)];
        let park = bands(&c, false)
            .into_iter()
            .find(|b| b.kind.is_parking())
            .unwrap();
        let mid = (park.from + park.to) / 2.0 * 2.0;
        assert_eq!(
            pick_at(&line, &c, false, 2.0, V(50.0, -mid)),
            Some(Pick::Parking(Side::Right))
        );
        assert_eq!(pick_at(&line, &c, false, 2.0, V(50.0, mid)), None);
    }

    #[test]
    fn lane_at_follows_a_reversed_way() {
        // Heading west, right of travel is north: forward lanes flip sides.
        let c = cfg(&[("highway", "primary"), ("lanes", "2")]);
        let line = [V(100.0, 0.0), V(0.0, 0.0)];
        assert_eq!(
            lane_at(&line, &c, false, 2.0, V(50.0, -3.0)),
            Some((Group::Forward, 0))
        );
        assert_eq!(
            lane_at(&line, &c, false, 2.0, V(50.0, 3.0)),
            Some((Group::Backward, 0))
        );
    }

    #[test]
    fn dashes_are_their_painted_length() {
        let mut svg = crate::road_paint::SvgCanvas::default();
        // 4 px/m: 12 px dashes, 36 px gaps, along 100 px.
        dashed(
            &mut svg,
            &[V(0.0, 0.0), V(100.0, 0.0)],
            1.0,
            LANE_LINE,
            12.0,
            36.0,
        );
        let xs: Vec<f32> = svg.points.iter().map(|p| p.0).collect();
        assert_eq!(xs, [0.0, 12.0, 48.0, 60.0, 96.0, 100.0]);
    }

    #[test]
    fn squeezing_keeps_lengths_along_and_narrows_across() {
        let mut svg = crate::road_paint::SvgCanvas::default();
        let mut s = Squeezed {
            inner: &mut svg,
            origin: V(10.0, 10.0),
            along: V(1.0, 0.0),
            k: 0.5,
        };
        s.stroke(&[V(10.0, 10.0), V(30.0, 18.0)], 1.0, ARROW);
        assert_eq!(svg.points[1].0, 30.0);
        assert_eq!(svg.points[1].1, 14.0);
    }

    #[test]
    fn cycle_lanes_go_outside_the_traffic_lanes_without_moving_them() {
        let c = cfg(&[
            ("highway", "secondary"),
            ("lanes", "2"),
            ("cycleway:right", "lane"),
        ]);
        let b = bands(&c, false);
        assert_eq!(b.len(), 3);
        assert_eq!((b[0].from, b[1].to), (-3.0, 3.0));
        assert!(matches!(b[2].kind, BandKind::Cycle(_)));
        assert_eq!((b[2].from, b[2].to), (3.0, 3.0 + CYCLE_LANE_M));
        // Solid line beside the bike lane, double yellow in the middle.
        let lines: Vec<Line> = dividers(&b).into_iter().map(|d| d.1).collect();
        assert_eq!(lines, [Line::Centre, Line::Solid]);
    }

    #[test]
    fn parking_goes_outside_the_lanes_and_a_bike_lane() {
        let c = cfg(&[
            ("highway", "residential"),
            ("lanes", "2"),
            ("parking:both", "lane"),
            ("parking:right:orientation", "diagonal"),
            ("cycleway:right", "lane"),
        ]);
        let b = bands(&c, false);
        // parking, lane, lane, bike lane, parking
        assert_eq!(b.len(), 5);
        assert_eq!(
            b[0].kind,
            BandKind::Parking(ParkingShape::Parallel, Place::Road)
        );
        assert_eq!(b[0].to - b[0].from, PARKING_PARALLEL_M);
        assert!(matches!(b[3].kind, BandKind::Cycle(_)));
        assert_eq!(
            b[4].kind,
            BandKind::Parking(ParkingShape::Diagonal, Place::Road)
        );
        assert_eq!(b[4].to - b[4].from, PARKING_DIAGONAL_M);
        // The traffic lanes stay centred.
        assert_eq!((b[1].from, b[2].to), (-3.0, 3.0));
        assert_eq!(line_between(&b[0], &b[1]), Line::Solid);
    }

    #[test]
    fn parking_that_is_not_physical_is_not_drawn() {
        let c = cfg(&[
            ("highway", "residential"),
            ("lanes", "2"),
            ("parking:both", "no"),
        ]);
        assert_eq!(bands(&c, false).len(), 2);
    }

    #[test]
    fn parking_sits_between_the_lanes_and_a_tracks_kerb_strip() {
        let c = cfg(&[
            ("highway", "residential"),
            ("lanes", "2"),
            ("parking:left", "street_side"),
            ("cycleway:left", "track"),
        ]);
        let b = bands(&c, false);
        assert!(matches!(b[0].kind, BandKind::Cycle(_)));
        assert_eq!(b[1].kind, BandKind::Kerb);
        assert!(b[2].kind.is_parking());
    }

    fn parking_places(kind: &str) -> Place {
        let c = cfg(&[
            ("highway", "residential"),
            ("lanes", "2"),
            ("parking:right", kind),
        ]);
        match bands(&c, false).last().unwrap().kind {
            BandKind::Parking(_, place) => place,
            k => panic!("not parking: {k:?}"),
        }
    }

    #[test]
    fn parking_kinds_stand_in_different_places() {
        for (kind, place) in [
            ("lane", Place::Road),
            ("shoulder", Place::Road),
            ("yes", Place::Road),
            ("street_side", Place::Bay),
            ("half_on_kerb", Place::HalfKerb),
            ("on_kerb", Place::Kerb),
        ] {
            assert_eq!(parking_places(kind), place, "{kind}");
        }
    }

    #[test]
    fn the_asphalt_stops_where_pavement_parking_starts() {
        let edges = |kind: &str| {
            let c = cfg(&[
                ("highway", "residential"),
                ("lanes", "2"),
                ("parking:right", kind),
            ]);
            asphalt_edges(&bands(&c, false))
        };
        // Two lanes are 6 m wide; parallel parking is 2 m deep.
        assert_eq!(edges("lane"), (-3.0, 5.0));
        assert_eq!(edges("street_side"), (-3.0, 5.0));
        assert_eq!(edges("half_on_kerb"), (-3.0, 4.0));
        assert_eq!(edges("on_kerb"), (-3.0, 3.0));
        assert_eq!(edges("no"), (-3.0, 3.0));
    }

    /// Records every fill, to see where each colour went.
    #[derive(Default)]
    struct Fills(Vec<(u32, Vec<V>)>);

    impl Canvas for Fills {
        fn fill(&mut self, pts: &[V], colour: u32) {
            self.0.push((colour, pts.to_vec()));
        }
        fn stroke(&mut self, _: &[V], _: f32, _: u32) {}
    }

    #[test]
    fn parking_stops_short_of_a_junction() {
        let mut main = way(&[1, 2, 3], &[(0.0, 100.0), (100.0, 100.0), (200.0, 100.0)]);
        main.cfg = cfg(&[
            ("highway", "residential"),
            ("lanes", "2"),
            ("parking:both", "lane"),
        ]);
        let cross = way(&[4, 2, 5], &[(100.0, 0.0), (100.0, 100.0), (100.0, 200.0)]);
        let ppm = 4.0;
        let mut canvas = Fills::default();
        paint_all_on(&mut canvas, &[main, cross], false, ppm);
        let xs: Vec<f32> = canvas
            .0
            .iter()
            .filter(|(c, _)| *c == PARKING_TINT)
            .flat_map(|(_, pts)| pts.iter().map(|p| p.0))
            .collect();
        assert!(!xs.is_empty(), "parking is drawn");
        // The junction clears about 32 px each side of x=100 (the crossing
        // road's half-width and the corner), and parking stays another 5 m
        // (20 px) back from that. Without the setback it would reach 68.
        let clear = 32.0 + 5.0 * ppm;
        assert!(
            xs.iter()
                .all(|&x| x <= 100.0 - clear + 1.0 || x >= 100.0 + clear - 1.0),
            "parking reaches the junction: {xs:?}"
        );
    }

    #[test]
    fn ways_differing_only_in_parking_do_not_merge() {
        let a = cfg(&[("highway", "residential"), ("lanes", "2")]);
        let b = cfg(&[
            ("highway", "residential"),
            ("lanes", "2"),
            ("parking:right", "lane"),
        ]);
        assert!(!same_lanes(&a, &b));
        assert!(same_lanes(&a, &a));
    }

    #[test]
    fn a_track_sits_behind_a_kerb_strip() {
        let c = cfg(&[
            ("highway", "secondary"),
            ("lanes", "2"),
            ("cycleway:left", "track"),
        ]);
        let b = bands(&c, false);
        assert_eq!(b[0].kind, BandKind::Cycle(c.cycle_left.unwrap()));
        assert_eq!(b[1].kind, BandKind::Kerb);
        assert_eq!(b[0].from, -3.0 - KERB_STRIP_M - CYCLE_TRACK_M);
    }

    #[test]
    fn a_per_lane_bike_lane_is_narrow() {
        let c = cfg(&[
            ("highway", "secondary"),
            ("oneway", "yes"),
            ("lanes", "1"),
            ("vehicle:lanes", "yes|no"),
            ("bicycle:lanes", "yes|designated"),
        ]);
        let b = bands(&c, false);
        assert_eq!(b[1].kind, BandKind::Lane { bike: true });
        assert_eq!(b[1].to - b[1].from, CYCLE_LANE_M);
        assert_eq!(b[0].to - b[0].from, LANE_WIDTH_M);
    }

    #[test]
    fn bus_and_hov_lanes_are_tinted() {
        for tags in [
            &[
                ("highway", "primary"),
                ("oneway", "yes"),
                ("lanes", "2"),
                ("bus:lanes", "|designated"),
            ][..],
            &[
                ("highway", "primary"),
                ("oneway", "yes"),
                ("lanes", "2"),
                ("hov:lanes", "|designated"),
            ][..],
        ] {
            let c = cfg(tags);
            let f = c.forward.as_ref().unwrap();
            assert_eq!(lane_tint(f, 0), None);
            assert!(lane_tint(f, 1).is_some(), "{tags:?}");
        }
    }

    #[test]
    fn reversing_a_way_swaps_its_cycle_lanes_and_their_directions() {
        let c = cfg(&[
            ("highway", "secondary"),
            ("lanes", "2"),
            ("cycleway:right", "lane"),
        ]);
        let r = reversed_cfg(&c);
        assert_eq!(r.cycle_right, None);
        assert_eq!(r.cycle_left.map(|s| s.dir), Some(CycleDir::Backward));
    }

    #[test]
    fn a_left_turn_lane_on_a_oneway_is_added_to_the_left_of_the_through_lanes() {
        // Three lanes, the leftmost turning left only. The two through lanes
        // stay centred, as on the neighbouring two-lane ways.
        let c = cfg(&[
            ("highway", "secondary"),
            ("oneway", "yes"),
            ("lanes", "3"),
            ("turn:lanes", "left||"),
        ]);
        let b = bands(&c, false);
        assert_eq!(b.len(), 3);
        assert_eq!((b[0].from, b[0].to), (-6.0, -3.0));
        // The through lanes are where the two lanes of a plain oneway are.
        let plain = bands(
            &cfg(&[("highway", "secondary"), ("oneway", "yes"), ("lanes", "2")]),
            false,
        );
        assert_eq!((b[1].from, b[2].to), (plain[0].from, plain[1].to));
        assert_eq!((b[1].from, b[2].to), (-3.0, 3.0));
    }

    #[test]
    fn a_right_turn_lane_is_added_to_the_right() {
        let c = cfg(&[
            ("highway", "secondary"),
            ("oneway", "yes"),
            ("lanes", "3"),
            ("turn:lanes", "||right"),
        ]);
        let b = bands(&c, false);
        assert_eq!((b[0].from, b[1].to), (-3.0, 3.0));
        assert_eq!((b[2].from, b[2].to), (3.0, 6.0));
    }

    #[test]
    fn a_right_turn_bay_on_a_two_way_road_leaves_the_centre_line_in_place() {
        // One lane each way plus a right-turn lane northbound... eastbound:
        // the centre line stays on the way, as on a plain 1+1 road.
        let c = cfg(&[
            ("highway", "secondary"),
            ("lanes", "3"),
            ("lanes:forward", "2"),
            ("lanes:backward", "1"),
            ("turn:lanes:forward", "through|right"),
        ]);
        let b = bands(&c, false);
        assert_eq!(
            (b[0].group, b[0].from, b[0].to),
            (Group::Backward, -3.0, 0.0)
        );
        assert_eq!((b[1].from, b[1].to), (0.0, 3.0));
        assert_eq!((b[2].from, b[2].to), (3.0, 6.0));
    }

    #[test]
    fn lane_lines_carry_on_into_a_differently_laid_out_way() {
        let p11 = bands(&cfg(&[("highway", "primary"), ("lanes", "2")]), false);
        // A left-turn bay: the centre line moves 1.5 m left to meet the bay's;
        // the bay's own lane line starts at the node.
        let bay = bands(
            &cfg(&[
                ("highway", "primary"),
                ("lanes", "3"),
                ("lanes:forward", "2"),
                ("lanes:backward", "1"),
                ("turn:lanes:forward", "left|through"),
            ]),
            false,
        );
        assert_eq!(
            divider_links(&p11, &bay, true),
            vec![(0.0, -1.5, Line::Centre)]
        );
        // A centre turn lane: the centre line forks round it.
        let twltl = bands(
            &cfg(&[
                ("highway", "primary"),
                ("lanes", "3"),
                ("lanes:forward", "1"),
                ("lanes:backward", "1"),
                ("lanes:both_ways", "1"),
            ]),
            false,
        );
        let mut fork = divider_links(&p11, &twltl, true);
        fork.sort_by(|a, b| a.1.total_cmp(&b.1));
        assert_eq!(
            fork,
            vec![(0.0, -1.5, Line::Centre), (0.0, 1.5, Line::Centre)]
        );
        // A oneway gaining a left-turn lane: the existing line carries on
        // where it is, and the new one starts at the node.
        let ow2 = bands(
            &cfg(&[("highway", "primary"), ("oneway", "yes"), ("lanes", "2")]),
            false,
        );
        let ow3 = bands(
            &cfg(&[
                ("highway", "primary"),
                ("oneway", "yes"),
                ("lanes", "3"),
                ("turn:lanes", "left||"),
            ]),
            false,
        );
        assert_eq!(
            divider_links(&ow2, &ow3, true),
            vec![(0.0, 0.0, Line::Dashed)]
        );
        // Drawn the other way round, the other way's offsets flip.
        assert_eq!(
            divider_links(&p11, &bay, false),
            vec![(0.0, 1.5, Line::Centre)]
        );
    }

    #[test]
    fn a_space_between_roads_smaller_than_the_roads_is_paved() {
        // Three roads 12 px half-width enclosing a triangle with 40 px sides
        // (inscribed radius about 11.5 px): paved. Scaled up tenfold, a
        // city block: left alone.
        for (scale, want) in [(1.0f32, 1), (10.0, 0)] {
            let p = |x: f32, y: f32| (x * scale, y * scale);
            let ways = [
                way(&[1, 2], &[p(0.0, 0.0), p(40.0, 0.0)]),
                way(&[2, 3], &[p(40.0, 0.0), p(20.0, 34.6)]),
                way(&[3, 1], &[p(20.0, 34.6), p(0.0, 0.0)]),
                // Something else at each corner, so they are junctions.
                way(&[1, 7], &[p(0.0, 0.0), p(-50.0, 0.0)]),
                way(&[2, 8], &[p(40.0, 0.0), p(90.0, 0.0)]),
                way(&[3, 9], &[p(20.0, 34.6), p(20.0, 90.0)]),
            ];
            assert_eq!(islands(&ways, &[12.0; 6]).len(), want, "scale {scale}");
        }
    }

    #[test]
    fn a_turn_lane_that_is_one_of_the_roads_own_lanes_stays_centred() {
        // SE Oak St, Minneapolis (way 1528702963): 2+2, the forward lanes
        // `left;through|right`. The right-turn lane isn't a bay: the
        // directions have two lanes each, as on the way before.
        let c = cfg(&[
            ("highway", "tertiary"),
            ("lanes", "4"),
            ("lanes:forward", "2"),
            ("lanes:backward", "2"),
            ("turn:lanes:forward", "left;through|right"),
        ]);
        let b = bands(&c, false);
        assert_eq!((b[0].from, b[3].to), (-6.0, 6.0));
        assert_eq!(b[1].to, 0.0, "centre line moved");
    }

    #[test]
    fn a_left_turn_lane_in_the_middle_of_a_two_way_road_stays_centred() {
        let c = cfg(&[
            ("highway", "secondary"),
            ("lanes", "3"),
            ("lanes:forward", "2"),
            ("lanes:backward", "1"),
            ("turn:lanes:forward", "left|through"),
        ]);
        let b = bands(&c, false);
        assert_eq!((b[0].from, b[2].to), (-4.5, 4.5));
    }

    #[test]
    fn a_lane_that_also_goes_through_is_not_a_turn_lane() {
        // `left;through` is still a through lane: three lanes stay centred.
        let c = cfg(&[
            ("highway", "secondary"),
            ("oneway", "yes"),
            ("lanes", "3"),
            ("turn:lanes", "left;through||"),
        ]);
        let b = bands(&c, false);
        assert_eq!((b[0].from, b[2].to), (-4.5, 4.5));
    }

    #[test]
    fn left_hand_traffic_swaps_the_sides() {
        let c = cfg(&[("highway", "primary"), ("lanes", "2")]);
        let b = bands(&c, true);
        assert_eq!(b[0].group, Group::Forward);
        assert_eq!(b[1].group, Group::Backward);
    }

    #[test]
    fn oneway_has_only_its_own_lanes() {
        let c = cfg(&[("highway", "primary"), ("oneway", "yes"), ("lanes", "3")]);
        let b = bands(&c, false);
        assert_eq!(b.len(), 3);
        assert!(b.iter().all(|x| x.group == Group::Forward));
        assert_eq!(b[0].from, -4.5);
    }

    #[test]
    fn roads_without_lane_tags_are_left_alone() {
        let mut t = Tags::default();
        t.insert("highway", "residential");
        assert!(!has_lane_tags(&t));
        t.insert("lanes", "2");
        assert!(has_lane_tags(&t));
        let mut f = Tags::default();
        f.insert("waterway", "river");
        f.insert("lanes", "2");
        assert!(!has_lane_tags(&f));
    }

    fn way(ids: &[i64], pts: &[(f32, f32)]) -> LaneWay {
        LaneWay {
            nodes: ids.iter().map(|&i| NodeId(i)).collect(),
            centre: pts.iter().map(|&(x, y)| V(x, y)).collect(),
            cfg: cfg(&[("highway", "primary"), ("lanes", "2")]),
            circles: Vec::new(),
        }
    }

    #[test]
    fn a_crossing_road_cuts_the_markings_of_both_roads() {
        // Two roads crossing at node 2 (interior of both).
        let ways = [
            way(&[1, 2, 3], &[(0.0, 50.0), (50.0, 50.0), (100.0, 50.0)]),
            way(&[4, 2, 5], &[(50.0, 0.0), (50.0, 50.0), (50.0, 100.0)]),
        ];
        let half = [10.0, 10.0];
        let cuts = junction_cuts(&ways, &half);
        for c in &cuts {
            assert_eq!(c.len(), 1);
            // Perpendicular: radius = half width, centred on s = 50.
            assert!((c[0].0 - 39.0).abs() < 1e-3 && (c[0].1 - 61.0).abs() < 1e-3);
        }
    }

    #[test]
    fn a_through_road_split_at_the_junction_is_cut_like_one_way() {
        // A main road along y=0 with a side road south from node 2, the main
        // road first as one way, then as two ways ending at the node.
        let side = way(&[2, 9], &[(100.0, 0.0), (100.0, 200.0)]);
        let one = [
            way(&[1, 2, 3], &[(0.0, 0.0), (100.0, 0.0), (200.0, 0.0)]),
            side.clone(),
        ];
        let split = [
            way(&[1, 2], &[(0.0, 0.0), (100.0, 0.0)]),
            way(&[2, 3], &[(100.0, 0.0), (200.0, 0.0)]),
            side,
        ];
        let (one, split) = (
            junction_cuts(&one, &[20.0, 10.0]),
            junction_cuts(&split, &[20.0, 10.0, 10.0]),
        );
        // One way: the side road's half-width (plus a pixel) either side.
        assert_eq!(one[0], vec![(89.0, 111.0)]);
        // Split: the same, each piece on its own side of the node (the west
        // piece ends at s=100, the east one starts there at s=0).
        assert_eq!(split[0], vec![(89.0, 101.0)]);
        assert_eq!(split[1], vec![(-1.0, 11.0)]);
    }

    #[test]
    fn a_narrower_ramp_leaves_the_main_roads_markings_alone() {
        // A motorway along y=0 and a narrower ramp leaving node 2 at 15°.
        let (s, c) = 15f32.to_radians().sin_cos();
        let ways = [
            way(&[1, 2, 3], &[(0.0, 0.0), (500.0, 0.0), (1000.0, 0.0)]),
            way(&[2, 9], &[(500.0, 0.0), (500.0 + 400.0 * c, 400.0 * s)]),
        ];
        let cuts = junction_cuts(&ways, &[18.0, 6.0]);
        assert!(cuts[0].is_empty(), "motorway cut: {:?}", cuts[0]);
        // The ramp is cut until it is clear of the motorway.
        let (a, b) = cuts[1][0];
        assert!(b - a > (18.0 + 6.0) / s * 0.8, "ramp cut only {a}..{b}");
    }

    #[test]
    fn a_narrower_road_crossing_at_a_shallow_angle_still_cuts_the_markings() {
        // The same narrower road at 15°, but carrying on across node 2.
        let (s, c) = 15f32.to_radians().sin_cos();
        let ways = [
            way(&[1, 2, 3], &[(0.0, 0.0), (500.0, 0.0), (1000.0, 0.0)]),
            way(
                &[8, 2, 9],
                &[
                    (500.0 - 400.0 * c, -400.0 * s),
                    (500.0, 0.0),
                    (500.0 + 400.0 * c, 400.0 * s),
                ],
            ),
        ];
        let cuts = junction_cuts(&ways, &[18.0, 6.0]);
        assert!(!cuts[0].is_empty());
    }

    #[test]
    fn roads_continuing_end_to_end_are_not_a_junction() {
        let ways = [
            way(&[1, 2], &[(0.0, 0.0), (50.0, 0.0)]),
            way(&[2, 3], &[(50.0, 0.0), (100.0, 0.0)]),
        ];
        let cuts = junction_cuts(&ways, &[10.0, 10.0]);
        assert!(cuts.iter().all(Vec::is_empty));
    }

    #[test]
    fn a_shallow_join_cuts_a_longer_stretch() {
        // A side road meeting at about 20 degrees.
        let ways = [
            way(&[1, 2, 3], &[(0.0, 0.0), (50.0, 0.0), (100.0, 0.0)]),
            way(&[4, 2], &[(100.0, 18.2), (50.0, 0.0)]),
        ];
        let cuts = junction_cuts(&ways, &[10.0, 10.0]);
        assert!(cuts[0][0].1 - cuts[0][0].0 > 40.0);
    }

    #[test]
    fn a_lane_count_change_tapers_from_the_wider_width() {
        let mut wide = way(&[1, 2], &[(0.0, 0.0), (100.0, 0.0)]);
        wide.cfg = cfg(&[("highway", "primary"), ("lanes", "4")]);
        let narrow = way(&[2, 3], &[(100.0, 0.0), (200.0, 0.0)]);
        let ways = [wide, narrow];
        let half = [12.0, 6.0];
        let t = tapers(&ways, &sym(&half), 2.0);
        assert_eq!(t.len(), 1);
        // Starts at the wide width at the shared node, ends at the narrow one.
        let ys: Vec<f32> = t[0].poly.iter().map(|p| p.1.abs()).collect();
        assert!((ys.iter().cloned().fold(0.0, f32::max) - 12.0).abs() < 1e-3);
        assert!((ys.iter().cloned().fold(f32::MAX, f32::min) - 6.0).abs() < 1e-3);
        // Same layout on both sides: nothing to ease.
        assert!(tapers(&ways, &sym(&[6.0, 6.0]), 2.0).is_empty());
    }

    #[test]
    fn a_turn_lane_flares_on_one_side_only() {
        // A two-lane way (3 m each side) continues into one with a left turn
        // lane: 6 m on the left, 3 m on the right.
        let ways = [
            way(&[1, 2], &[(0.0, 0.0), (100.0, 0.0)]),
            way(&[2, 3], &[(100.0, 0.0), (300.0, 0.0)]),
        ];
        let ext = [(6.0, 6.0), (12.0, 6.0)];
        let t = tapers(&ways, &ext, 2.0);
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].way, 0);
        // The narrow way flares left (north, on screen travelling east) only
        // where the wide one reaches further, and not on the right.
        assert_eq!(t[0].own, (6.0, 6.0));
        assert_eq!(t[0].wide, (12.0, 6.0));
        let ys: Vec<f32> = t[0].poly.iter().map(|p| p.1).collect();
        // Right of travel is +y: the right edge stays at 6, the left reaches 12.
        assert!((ys.iter().cloned().fold(f32::MAX, f32::min) + 12.0).abs() < 1e-3);
        assert!((ys.iter().cloned().fold(f32::MIN, f32::max) - 6.0).abs() < 1e-3);
    }

    #[test]
    fn the_edge_line_follows_the_flare() {
        let mut wide = way(&[1, 2], &[(0.0, 0.0), (100.0, 0.0)]);
        wide.cfg = cfg(&[("highway", "primary"), ("lanes", "4")]);
        let narrow = way(&[2, 3], &[(100.0, 0.0), (200.0, 0.0)]);
        let ways = [wide, narrow];
        let t = tapers(&ways, &sym(&[12.0, 6.0]), 2.0);
        let own: Vec<&Taper> = t.iter().collect();
        let (edge, _) = edge_line(&ways[1].centre, 1.0, 6.0, &own);
        // Wide at the shared node, back to the narrow width past the taper.
        assert!((edge[0].1 - 12.0).abs() < 1e-3);
        assert!((edge.last().unwrap().1 - 6.0).abs() < 1e-3);
        assert!(edge.windows(2).all(|w| w[1].1 <= w[0].1 + 1e-3));
    }

    #[test]
    fn edge_cuts_are_measured_along_the_centre_line_even_on_a_curve() {
        // A quarter turn of radius 120 then a straight run; the outer edge
        // (half-width 40) is much longer than the centre line round the bend.
        let mut centre: Vec<V> = (0..=12)
            .map(|k| {
                let t = k as f32 / 12.0 * std::f32::consts::FRAC_PI_2;
                V(120.0 * t.sin(), 120.0 - 120.0 * t.cos())
            })
            .collect();
        centre.push(V(120.0, 400.0));
        let cum = cumulative(&centre);
        // Turning left on screen: the outside is the right of travel here.
        let (edge, along) = edge_line(&centre, -1.0, 40.0, &[]);
        let (inside, _) = edge_line(&centre, 1.0, 40.0, &[]);
        let outer = if cumulative(&edge).last() > cumulative(&inside).last() {
            edge
        } else {
            inside
        };
        let outer_along = along;
        // Cut everything from the end of the bend to the end of the road.
        let s_bend_end = cum[12];
        let total = *cum.last().unwrap();
        let pieces = without(&outer, &outer_along, &[(s_bend_end, total + 1.0)]);
        assert_eq!(pieces.len(), 1);
        // The kept piece ends exactly at the edge vertex opposite the bend's
        // end, not somewhere along it as the edge's own length would say.
        let end = pieces[0].last().unwrap();
        let want = outer[12];
        assert!(
            (end.0 - want.0).hypot(end.1 - want.1) < 1.0,
            "ended at {:?}, wanted {:?}",
            (end.0, end.1),
            (want.0, want.1)
        );
    }

    #[test]
    fn edge_lines_stop_at_other_asphalt() {
        // A side road ending in the middle of a main road's asphalt.
        let main = ClipPoly::new(
            0,
            vec![V(0.0, -10.0), V(100.0, -10.0), V(100.0, 10.0), V(0.0, 10.0)],
        );
        let edge = [V(50.0, 60.0), V(50.0, 0.0)];
        let pieces = outside(&edge, &[&main]);
        assert_eq!(pieces.len(), 1);
        let end = pieces[0].last().unwrap();
        assert!((end.1 - 10.0).abs() < 3.1, "stopped at {}", end.1);
        // Nothing to clip against: untouched.
        assert_eq!(outside(&edge, &[]).len(), 1);
    }

    fn fillets(ways: &[LaneWay], ext: &[Ext], px_per_m: f32) -> (Vec<Fillet>, EdgeCuts) {
        let s = junction_shapes(ways, ext, px_per_m);
        (s.fillets, s.cuts)
    }

    /// Whether `p` is inside (or on) the polygon `poly`.
    fn covers(poly: &[V], p: V) -> bool {
        ClipPoly::new(0, poly.to_vec()).contains(p)
    }

    #[test]
    fn a_wide_roads_corner_beside_a_narrower_straight_on_road_tapers() {
        // A T: a 20 px half-width road from the west and a 10 px one to the
        // east, each ending at node 2, and a side road north.
        let ways = [
            way(&[1, 2], &[(-300.0, 0.0), (0.0, 0.0)]),
            way(&[2, 3], &[(0.0, 0.0), (300.0, 0.0)]),
            way(&[2, 4], &[(0.0, 0.0), (0.0, -300.0)]),
        ];
        let s = junction_shapes(&ways, &sym(&[20.0, 10.0, 10.0]), 2.0);
        // South of the node, the wide road's square corner at (0, 20) is
        // joined to the narrow road's edge further east, not left as a step.
        let taper = s
            .curbs
            .iter()
            .find(|c| {
                c.iter()
                    .any(|p| (p.0).abs() < 0.1 && (p.1 - 20.0).abs() < 0.1)
            })
            .expect("a curb from the wide road's corner");
        let end = taper.iter().find(|p| p.0 > 1.0).unwrap();
        assert!(
            (end.1 - 10.0).abs() < 0.1,
            "ends at {end:?}, off the narrow edge"
        );
        assert!(end.0 >= 4.0 * 10.0 - 0.1, "too steep: ends at x={}", end.0);
        // And the triangle under it is asphalt.
        assert!(s.fills.iter().any(|f| covers(f, V(5.0, 15.0))));
        // The narrow road's south edge is dropped where the taper replaces it.
        assert!(s.cuts[1].iter().any(|&(_, a, b)| a <= 0.0 && b >= 39.9));
    }

    #[test]
    fn every_gap_at_a_junction_is_filled_behind_the_square_ends() {
        // Four roads of mixed widths ending at one node at uneven angles.
        let arm = |deg: f32, id: i64| {
            let (s, c) = deg.to_radians().sin_cos();
            way(&[0, id], &[(0.0, 0.0), (300.0 * c, 300.0 * s)])
        };
        let ways = [arm(0.0, 1), arm(150.0, 2), arm(180.0, 3), arm(330.0, 4)];
        let half = [20.0, 10.0, 20.0, 10.0];
        let s = junction_shapes(&ways, &sym(&half), 2.0);
        assert_eq!(s.fills.len(), 4);
        // Asphalt: the roads themselves and the junction fills.
        let mut asphalt: Vec<Vec<V>> = s.fills.clone();
        asphalt.extend(ways.iter().zip(half).map(|(w, h)| strip(&w.centre, -h, h)));
        // Every road's two corners at the node are covered, so no square
        // end shows.
        for (w, h) in ways.iter().zip(half) {
            let d = w.centre[1].sub(w.centre[0]).mul(1.0 / 300.0);
            for side in [-1.0f32, 1.0] {
                // Just behind the road's square end, by its corner (the road's
                // own strip covers everything in front).
                let corner = V(-d.1, d.0).mul(side * (h - 0.5)).sub(d.mul(0.5));
                assert!(
                    asphalt.iter().any(|f| covers(f, corner)),
                    "corner {corner:?} of the road toward {:?} is bare",
                    w.centre[1]
                );
            }
        }
    }

    #[test]
    fn a_t_junction_gets_two_rounded_corners_tangent_to_the_edges() {
        // Main road along y=100 through node 2, side road coming up from 5.
        let ways = [
            way(&[1, 2, 3], &[(0.0, 100.0), (150.0, 100.0), (300.0, 100.0)]),
            way(&[5, 2], &[(150.0, 400.0), (150.0, 100.0)]),
        ];
        let half = [10.0, 10.0];
        let (f, cuts) = fillets(&ways, &sym(&half), 2.0);
        assert_eq!(f.len(), 2);
        for fl in &f {
            // The arc ends sit on the edge lines: 10 px from each road's axis.
            let (a, b) = (fl.arc[0], *fl.arc.last().unwrap());
            let on_main = |p: V| (p.1 - 100.0).abs() - 10.0;
            let on_side = |p: V| (p.0 - 150.0).abs() - 10.0;
            assert!(
                (on_main(a).abs() < 1e-2 && on_side(b).abs() < 1e-2)
                    || (on_side(a).abs() < 1e-2 && on_main(b).abs() < 1e-2)
            );
        }
        // The edge stretches replaced by the arcs are cut on each way.
        assert!(!cuts[0].is_empty() && !cuts[1].is_empty());
    }

    #[test]
    fn closely_spaced_vertices_do_not_stop_a_corner_being_rounded() {
        // The main road has a vertex every 3 px around the junction, and the
        // side road a short stub to the next junction.
        let main_pts: Vec<(f32, f32)> = (0..=100).map(|i| (i as f32 * 3.0, 100.0)).collect();
        let main_ids: Vec<i64> = (0..=100).map(|i| 100 + i).collect();
        let ways = [
            way(&main_ids, &main_pts),
            way(&[100 + 50, 7], &[(150.0, 100.0), (150.0, 160.0)]),
        ];
        let (f, _) = fillets(&ways, &sym(&[10.0, 10.0]), 2.0);
        // One corner on each side of the side road; the straight-through gap
        // on the far side is not a corner.
        assert_eq!(f.len(), 2);
    }

    #[test]
    fn two_arms_of_one_way_that_diverge_from_a_node_get_a_corner() {
        // A loop of one-way road (two carriageways merged) that leaves node 9
        // on two diverging arms, and a cross road through the same node.
        let looped = way(
            &[9, 20, 21, 22, 9],
            &[
                (0.0, 0.0),
                (200.0, -120.0),
                (400.0, 0.0),
                (200.0, 120.0),
                (0.0, 0.0),
            ],
        );
        let cross = way(&[30, 9, 31], &[(-200.0, 0.0), (0.0, 0.0), (-200.0, 150.0)]);
        let (f, _) = fillets(&[looped, cross], &sym(&[10.0, 10.0]), 2.0);
        // The gap between the loop's own two arms is rounded too (it faces
        // away from the cross road, so only the loop's arms bound it).
        assert!(f.len() >= 2);
    }

    #[test]
    fn a_shallow_split_is_rounded_at_its_tip_not_filled_across() {
        // A ramp leaving a road at about 13 degrees, both 10 px half-width.
        let main = way(&[1, 2, 3], &[(-2000.0, 0.0), (0.0, 0.0), (2000.0, 0.0)]);
        let ramp = way(&[2, 9], &[(0.0, 0.0), (1950.0, 450.0)]);
        let (f, _) = fillets(&[main, ramp], &sym(&[10.0, 10.0]), 2.0);
        assert!(!f.is_empty());
        for fl in &f {
            // The rounded notch stays within a few road-widths of the node
            // along the road, and so never closes up the gap between the two
            // roads further out.
            let far = fl.poly.iter().map(|p| p.0).fold(f32::MIN, f32::max);
            assert!(far < 4.0 * 20.0 + 400.0, "fillet reaches {far} px out");
        }
    }

    #[test]
    fn a_corner_does_not_reach_past_a_bend_in_its_arm() {
        // A side road leaves the main road northwards for 60 px, then turns
        // sharply east. A 75 px radius corner must not put its tangent point
        // north of that bend, out in the open.
        let main = way(&[1, 2, 3], &[(-400.0, 0.0), (0.0, 0.0), (400.0, 0.0)]);
        let side = way(&[2, 8, 9], &[(0.0, 0.0), (0.0, -60.0), (400.0, -70.0)]);
        let (f, _) = fillets(&[main, side], &sym(&[10.0, 10.0]), 15.0);
        assert!(!f.is_empty());
        for fl in &f {
            let top = fl.poly.iter().map(|p| p.1).fold(f32::MAX, f32::min);
            assert!(top >= -61.0, "fillet reaches y={top}, past the bend at -60");
        }
    }

    #[test]
    fn two_roads_meeting_end_to_end_get_no_corner() {
        let ways = [
            way(&[1, 2], &[(0.0, 0.0), (50.0, 0.0)]),
            way(&[2, 3], &[(50.0, 0.0), (100.0, 50.0)]),
        ];
        assert!(fillets(&ways, &sym(&[10.0, 10.0]), 2.0).0.is_empty());
    }

    #[test]
    fn a_turning_circle_is_a_disc_at_the_tagged_node() {
        let mut w = way(&[1, 2], &[(0.0, 0.0), (100.0, 0.0)]);
        w.circles = vec![1];
        let c = turning_circles(&[w], &[6.0], 2.0);
        assert_eq!(c.len(), 1);
        let (min, max) = c[0].1.iter().fold((f32::MAX, f32::MIN), |(lo, hi), p| {
            (lo.min(p.0), hi.max(p.0))
        });
        assert!(((min + max) / 2.0 - 100.0).abs() < 0.5);
        // At least TURNING_CIRCLE_M across from the centre.
        assert!((max - min) / 2.0 >= TURNING_CIRCLE_M * 2.0 - 0.5);
    }

    #[test]
    fn a_bend_between_two_ways_with_the_same_lanes_becomes_one_way() {
        let ways = [
            way(&[1, 2], &[(0.0, 0.0), (50.0, 0.0)]),
            way(&[2, 3], &[(50.0, 0.0), (50.0, 50.0)]),
        ];
        let m = merge_continuations(&ways);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].nodes, [NodeId(1), NodeId(2), NodeId(3)]);
        assert_eq!(m[0].centre.len(), 3);
        // A different lane count keeps them apart (that is a taper).
        let mut other = way(&[2, 3], &[(50.0, 0.0), (50.0, 50.0)]);
        other.cfg = cfg(&[("highway", "primary"), ("lanes", "4")]);
        assert_eq!(merge_continuations(&[ways[0].clone(), other]).len(), 2);
        // Parking is drawn, so a bay starting or ending keeps them apart.
        let mut parked = ways[1].clone();
        parked.cfg = cfg(&[
            ("highway", "primary"),
            ("lanes", "2"),
            ("parking:left", "lane"),
        ]);
        assert_eq!(merge_continuations(&[ways[0].clone(), parked]).len(), 2);
        // Parking that isn't drawn (`no`) does not.
        let mut none = ways[1].clone();
        none.cfg = cfg(&[
            ("highway", "primary"),
            ("lanes", "2"),
            ("parking:left", "no"),
        ]);
        assert_eq!(merge_continuations(&[ways[0].clone(), none]).len(), 1);
    }

    #[test]
    fn ways_meeting_head_on_with_the_same_lanes_reversed_are_merged() {
        // Both end at node 2. The second has 1 lane forward and 2 backward,
        // which is the first's 2 forward and 1 backward seen from its far end.
        let mut a = way(&[1, 2], &[(0.0, 0.0), (50.0, 0.0)]);
        a.cfg = cfg(&[
            ("highway", "primary"),
            ("lanes", "3"),
            ("lanes:forward", "2"),
            ("lanes:backward", "1"),
        ]);
        let mut b = way(&[3, 2], &[(50.0, 50.0), (50.0, 0.0)]);
        b.cfg = cfg(&[
            ("highway", "primary"),
            ("lanes", "3"),
            ("lanes:forward", "1"),
            ("lanes:backward", "2"),
        ]);
        let merged = merge_continuations(&[a.clone(), b.clone()]);
        assert_eq!(merged.len(), 1);
        let m = &merged[0];
        assert_eq!(m.nodes, vec![NodeId(1), NodeId(2), NodeId(3)]);
        assert_eq!(m.cfg.forward.as_ref().unwrap().count, 2);
        // The same lanes both ways round is not a match.
        b.cfg = a.cfg.clone();
        assert_eq!(merge_continuations(&[a, b]).len(), 2);
    }

    #[test]
    fn a_sharp_bend_is_replaced_by_a_curve_through_the_node() {
        let mut ways = [way(&[1, 2, 3], &[(0.0, 0.0), (100.0, 0.0), (100.0, 100.0)])];
        smooth_bends(&mut ways, &[10.0]);
        let w = &ways[0];
        assert!(w.centre.len() > 3);
        assert_eq!(w.centre.len(), w.nodes.len());
        // Starts and ends where it did, and no point sticks out past the
        // original corner.
        assert_eq!(w.centre[0].0, 0.0);
        assert!(w.centre.iter().all(|p| p.0 <= 100.0 + 1e-3 && p.1 >= -1e-3));
        // The corner itself is cut off.
        assert!(w.centre.iter().all(|p| (p.0 - 100.0).hypot(p.1) > 1.0));
    }

    #[test]
    fn a_hairpin_stays_within_reach_of_its_node() {
        // 135° turn at node 2, half-width 10: the curve may pull the road a
        // little past the node (no tighter than the road is wide, so its
        // inside edge doesn't fold), but no more than about a half-width.
        let (s, c) = 135f32.to_radians().sin_cos();
        let mut ways = [way(
            &[1, 2, 3],
            &[(0.0, 0.0), (300.0, 0.0), (300.0 + 300.0 * c, 300.0 * s)],
        )];
        smooth_bends(&mut ways, &[10.0]);
        let w = &ways[0];
        let mid = w.nodes.iter().position(|&n| n == NodeId(2)).unwrap();
        let d = w.centre[mid].sub(V(300.0, 0.0));
        assert!(d.0.hypot(d.1) <= 1.5 * 10.0, "node moved {d:?}");
    }

    #[test]
    fn a_loops_closing_node_is_rounded_like_its_others() {
        // A 12-sided loop that starts and ends at node 0, on its own.
        let n = 12;
        let pts: Vec<(f32, f32)> = (0..=n)
            .map(|k| {
                let t = k as f32 / n as f32 * std::f32::consts::TAU;
                (100.0 * t.cos(), 100.0 * t.sin())
            })
            .collect();
        let ids: Vec<i64> = (0..=n).map(|k| (k % n) as i64).collect();
        let mut ways = [way(&ids, &pts)];
        smooth_bends(&mut ways, &[10.0]);
        let w = &ways[0];
        // Still closed, and no vertex left where the loop turns sharply.
        assert_eq!(
            w.centre.first().map(|p| (p.0, p.1)),
            w.centre.last().map(|p| (p.0, p.1))
        );
        let mut ring = w.centre.clone();
        ring.push(w.centre[1]);
        for k in 1..ring.len() - 1 {
            let (a, b) = (ring[k].sub(ring[k - 1]), ring[k + 1].sub(ring[k]));
            let (la, lb) = (a.0.hypot(a.1), b.0.hypot(b.1));
            if la < 1e-3 || lb < 1e-3 {
                continue;
            }
            let turn = ((a.0 * b.1 - a.1 * b.0) / (la * lb)).asin().abs();
            assert!(turn < 0.12, "vertex {k} turns {turn}");
        }
    }

    #[test]
    fn junction_nodes_keep_their_sharp_corners() {
        let mut ways = [
            way(&[1, 2, 3], &[(0.0, 0.0), (100.0, 0.0), (100.0, 100.0)]),
            way(&[2, 4], &[(100.0, 0.0), (200.0, 0.0)]),
        ];
        smooth_bends(&mut ways, &[10.0, 10.0]);
        assert_eq!(ways[0].centre.len(), 3);
    }

    #[test]
    fn the_inside_of_a_tight_bend_does_not_fold_back() {
        // A quarter turn of radius 8 with a road half-width of 14 around it.
        let arc: Vec<V> = (0..=8)
            .map(|k| {
                let t = k as f32 / 8.0 * std::f32::consts::FRAC_PI_2;
                V(100.0 + 8.0 * t.sin(), 100.0 - 8.0 * t.cos())
            })
            .collect();
        let mut line = vec![V(40.0, 92.0)];
        line.extend(arc);
        line.push(V(108.0, 160.0));
        for off in [14.0f32, -14.0] {
            let o = offset_polyline(&line, off);
            assert_eq!(o.len(), line.len());
            for j in 0..line.len() - 1 {
                let (d, e) = (line[j + 1].sub(line[j]), o[j + 1].sub(o[j]));
                assert!(
                    d.0 * e.0 + d.1 * e.1 >= -1e-3,
                    "segment {j} reversed at offset {off}"
                );
            }
        }
    }

    #[test]
    fn without_drops_only_the_cut_range() {
        let line = [V(0.0, 0.0), V(100.0, 0.0)];
        let cum = cumulative(&line);
        let pieces = without(&line, &cum, &[(40.0, 60.0)]);
        assert_eq!(pieces.len(), 2);
        assert!((pieces[0].last().unwrap().0 - 40.0).abs() < 1e-3);
        assert!((pieces[1][0].0 - 60.0).abs() < 1e-3);
    }

    #[test]
    fn offset_goes_to_the_right_of_travel() {
        // Heading east on a y-down screen, right is +y.
        let line = [V(0.0, 0.0), V(10.0, 0.0)];
        let o = offset_polyline(&line, 2.0);
        assert!((o[0].1 - 2.0).abs() < 1e-4 && (o[1].1 - 2.0).abs() < 1e-4);
        assert!((o[1].0 - 10.0).abs() < 1e-4);
    }

    #[test]
    fn offset_mitres_a_corner_without_spiking() {
        let line = [V(0.0, 0.0), V(10.0, 0.0), V(10.0, 10.0)];
        let o = offset_polyline(&line, 2.0);
        // The corner moves diagonally by offset / cos(45deg).
        assert!((o[1].0 - 8.0).abs() < 1e-3 && (o[1].1 - 2.0).abs() < 1e-3);
        let hairpin = [V(0.0, 0.0), V(10.0, 0.0), V(0.0, 0.1)];
        let h = offset_polyline(&hairpin, 2.0);
        assert!(h[1].0.is_finite() && (h[1].1 - 2.0).abs() < 3.0);
    }
}
