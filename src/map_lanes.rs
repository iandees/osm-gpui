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
use crate::lanes::{Arrow, Category, DirLanes, Group, LaneConfig};
use crate::road_paint::{fill, lane_glyph, stroke, ASPHALT, CENTRE_LINE, LANE_LINE, V};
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

/// One drawn lane, left to right across the way (looking along its node
/// order): `from`/`to` are metres to the *right* of the centre line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Band {
    pub group: Group,
    /// Index within its group, as the driver sees it (leftmost first).
    pub lane: usize,
    pub from: f32,
    pub to: f32,
}

/// The lanes of `c` left to right across the way, centred on its centre line.
pub fn bands(c: &LaneConfig, left_hand: bool) -> Vec<Band> {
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
    let left = -(rows.len() as f32) * LANE_WIDTH_M / 2.0;
    rows.into_iter()
        .enumerate()
        .map(|(i, (group, lane))| Band {
            group,
            lane,
            from: left + i as f32 * LANE_WIDTH_M,
            to: left + (i + 1) as f32 * LANE_WIDTH_M,
        })
        .collect()
}

/// A lane's fill when its access tags give it a purpose (the panel's tints).
pub fn lane_tint(d: &DirLanes, lane: usize) -> Option<u32> {
    let a = |cat| d.attr(cat, lane);
    let no_cars = a(Category::Vehicle) == "no";
    if matches!(a(Category::Cycleway), "lane" | "track")
        || (no_cars && a(Category::Bicycle) == "designated")
    {
        Some(0x4E9B63)
    } else if a(Category::Bus) == "designated" {
        Some(0xB5604F)
    } else if matches!(a(Category::Vehicle), "hov" | "designated") {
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

/// A dashed stroke along a polyline.
fn dashed(window: &mut Window, o: Point<Pixels>, line: &[V], width: f32, colour: u32) {
    let (dash, gap) = (6.0f32, 6.0f32);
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
                    stroke(window, o, &cur, width, colour);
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
        stroke(window, o, &cur, width, colour);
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
pub struct LaneWay {
    pub nodes: Vec<NodeId>,
    pub centre: Vec<V>,
    pub cfg: LaneConfig,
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

/// Unit direction of `line` at vertex `i`.
fn tangent(line: &[V], i: usize) -> V {
    let a = line[i.saturating_sub(1)];
    let b = line[(i + 1).min(line.len() - 1)];
    let d = b.sub(a);
    let l = d.0.hypot(d.1).max(1e-6);
    d.mul(1.0 / l)
}

/// Which (way, vertex) pairs sit at each node.
fn node_index(ways: &[LaneWay]) -> HashMap<NodeId, Vec<(usize, usize)>> {
    let mut at_node: HashMap<NodeId, Vec<(usize, usize)>> = HashMap::new();
    for (wi, w) in ways.iter().enumerate() {
        if w.centre.len() != w.nodes.len() {
            continue;
        }
        for (vi, &n) in w.nodes.iter().enumerate() {
            at_node.entry(n).or_default().push((wi, vi));
        }
    }
    at_node
}

/// Length of the flare where the lane layout changes, in pixels: long enough
/// to look like a taper (about 4 m of road per metre of width change).
const TAPER_PER_WIDTH: f32 = 4.0;

/// Asphalt polygons that ease a change of lane layout where two ways meet
/// end to end: the narrower road flares out to the wider one's width at the
/// shared node and narrows back to its own over a taper length.
fn tapers(ways: &[LaneWay], half_px: &[f32], px_per_m: f32) -> Vec<Vec<V>> {
    let mut out = Vec::new();
    let is_end = |wi: usize, vi: usize| vi == 0 || vi + 1 == ways[wi].centre.len();
    for entries in node_index(ways).values() {
        let [(a, va), (b, vb)] = entries[..] else {
            continue;
        };
        if !(is_end(a, va) && is_end(b, vb)) || (half_px[a] - half_px[b]).abs() < 0.5 {
            continue;
        }
        let (n, vn) = if half_px[a] < half_px[b] {
            (a, va)
        } else {
            (b, vb)
        };
        let (hw_narrow, hw_wide) = (
            half_px[n].min(half_px[a].max(half_px[b])),
            half_px[a].max(half_px[b]),
        );
        let line = &ways[n].centre;
        // The narrow way's centre line leading away from the shared node.
        let mut away: Vec<V> = line.clone();
        if vn != 0 {
            away.reverse();
        }
        let cum = cumulative(&away);
        let total = *cum.last().unwrap();
        let len = (TAPER_PER_WIDTH * (hw_wide - hw_narrow) * 2.0)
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
        let hw_at = |s: f32| hw_wide + (hw_narrow - hw_wide) * (s / len).clamp(0.0, 1.0);
        let side = |sign: f32| -> Vec<V> {
            piece
                .iter()
                .zip(&unit)
                .zip(&pc)
                .map(|((p, u), &s)| p.add(u.sub(*p).mul(sign * hw_at(s))))
                .collect()
        };
        let mut poly = side(-1.0);
        let mut back = side(1.0);
        back.reverse();
        poly.extend(back);
        out.push(poly);
    }
    out
}

/// Arc-length ranges of each road's centre line to leave unmarked, where
/// another road crosses or joins it. A road that just continues into another
/// at its end (a change of lane count) is not a junction.
fn junction_cuts(ways: &[LaneWay], half_px: &[f32]) -> Vec<Vec<(f32, f32)>> {
    let cums: Vec<Vec<f32>> = ways.iter().map(|w| cumulative(&w.centre)).collect();
    let at_node = node_index(ways);
    let is_end = |wi: usize, vi: usize| vi == 0 || vi + 1 == ways[wi].centre.len();
    let mut cuts = vec![Vec::new(); ways.len()];
    for entries in at_node.values().filter(|e| e.len() > 1) {
        if entries.len() == 2 && entries.iter().all(|&(w, v)| is_end(w, v)) {
            continue;
        }
        for &(wi, vi) in entries {
            let t = tangent(&ways[wi].centre, vi);
            let mut r = 0.0f32;
            for &(wj, vj) in entries {
                if wj == wi {
                    continue;
                }
                let u = tangent(&ways[wj].centre, vj);
                let sin = (t.0 * u.1 - t.1 * u.0).abs().max(0.35);
                r = r.max(half_px[wj] / sin);
            }
            if r > 0.0 {
                let s = cums[wi][vi];
                cuts[wi].push((s - r - 1.0, s + r + 1.0));
            }
        }
    }
    cuts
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
    if LANE_WIDTH_M * px_per_m < MIN_LANE_PX {
        return 0;
    }
    let all_bands: Vec<Vec<Band>> = ways.iter().map(|w| bands(&w.cfg, left_hand)).collect();
    let half_px: Vec<f32> = all_bands
        .iter()
        .map(|b| match (b.first(), b.last()) {
            (Some(f), Some(l)) => (l.to - f.from) * px_per_m / 2.0,
            _ => 0.0,
        })
        .collect();
    let drawable = |i: usize| ways[i].centre.len() >= 2 && !all_bands[i].is_empty();
    for (i, w) in ways.iter().enumerate().filter(|&(i, _)| drawable(i)) {
        paint_asphalt(window, o, &w.centre, &w.cfg, &all_bands[i], px_per_m);
    }
    for poly in tapers(ways, &half_px, px_per_m) {
        fill(window, o, &poly, ASPHALT);
    }
    let cuts = junction_cuts(ways, &half_px);
    let mut drawn = 0;
    for (i, w) in ways.iter().enumerate().filter(|&(i, _)| drawable(i)) {
        paint_markings(
            window,
            o,
            &w.centre,
            &w.cfg,
            &all_bands[i],
            px_per_m,
            &cuts[i],
        );
        drawn += 1;
    }
    drawn
}

/// Asphalt, then tinted lanes on top.
fn paint_asphalt(
    window: &mut Window,
    o: Point<Pixels>,
    centre: &[V],
    c: &LaneConfig,
    bands: &[Band],
    px_per_m: f32,
) {
    let (Some(first), Some(last)) = (bands.first(), bands.last()) else {
        return;
    };
    let px = |m: f32| m * px_per_m;
    fill(
        window,
        o,
        &strip(centre, px(first.from), px(last.to)),
        ASPHALT,
    );
    for b in bands {
        if let Some(t) = c.group(b.group).and_then(|d| lane_tint(d, b.lane)) {
            fill(window, o, &strip(centre, px(b.from), px(b.to)), t);
        }
    }
}

/// Dividers, edges and arrows, except within the `cut` arc-length ranges.
fn paint_markings(
    window: &mut Window,
    o: Point<Pixels>,
    centre: &[V],
    c: &LaneConfig,
    bands: &[Band],
    px_per_m: f32,
    cut: &[(f32, f32)],
) {
    let (Some(first), Some(last)) = (bands.first(), bands.last()) else {
        return;
    };
    let px = |m: f32| m * px_per_m;
    let cum = cumulative(centre);
    // A marking line at `m` metres from the centre, as the pieces left after
    // trimming (offset lines share the centre's vertices, so its arc lengths
    // apply).
    let pieces = |m: f32| without(&offset_polyline(centre, px(m)), &cum, cut);
    // Dividers: dashed within a direction, double yellow between them.
    for w in bands.windows(2) {
        if w[0].group == w[1].group {
            for p in pieces(w[0].to) {
                dashed(window, o, &p, 1.0, LANE_LINE);
            }
        } else {
            for d in [-1.2f32, 1.2] {
                for p in pieces(w[0].to + d / px_per_m) {
                    stroke(window, o, &p, 1.0, CENTRE_LINE);
                }
            }
        }
    }
    for m in [first.from, last.to] {
        for p in pieces(m) {
            stroke(window, o, &p, 1.0, LANE_LINE);
        }
    }
    // turn:lanes arrows at the middle of the longest segment, unless that is
    // inside a junction.
    let len = (LANE_WIDTH_M * px_per_m * 1.3).min(30.0);
    let site = arrow_site(centre, &cum, len * 2.0)
        .filter(|&(_, _, s)| !cut.iter().any(|&(a, b)| s > a - len && s < b + len));
    if let Some((mid, dir, _)) = site {
        let normal = V(-dir.1, dir.0);
        for b in bands {
            let arrows: Option<&[Arrow]> = c
                .group(b.group)
                .and_then(|d| d.arrows.as_ref())
                .and_then(|a| a.get(b.lane))
                .map(Vec::as_slice);
            let Some(arrows) = arrows else { continue };
            let at = mid.add(normal.mul(px((b.from + b.to) / 2.0)));
            match b.group {
                Group::Forward | Group::Backward => {
                    let h = if b.group == Group::Forward {
                        dir
                    } else {
                        dir.mul(-1.0)
                    };
                    lane_glyph(window, o, at.sub(h.mul(len / 2.0)), h, len, arrows);
                }
                Group::BothWays => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let t = tapers(&ways, &half, 2.0);
        assert_eq!(t.len(), 1);
        // Starts at the wide width at the shared node, ends at the narrow one.
        let ys: Vec<f32> = t[0].iter().map(|p| p.1.abs()).collect();
        assert!((ys.iter().cloned().fold(0.0, f32::max) - 12.0).abs() < 1e-3);
        assert!((ys.iter().cloned().fold(f32::MAX, f32::min) - 6.0).abs() < 1e-3);
        // Same layout on both sides: nothing to ease.
        assert!(tapers(&ways, &[6.0, 6.0], 2.0).is_empty());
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
