//! Drawing a road's lanes on the map itself, at metric widths, from the lane
//! tags (`lanes`, `lanes:forward/backward`, `turn:lanes*`, `*:lanes`).
//!
//! The layout comes from [`LaneConfig`], the same model the side panel's
//! Lanes section edits, and the glyphs and colours from [`crate::road_paint`],
//! so the panel and the map match. Geometry here is pure (screen-space
//! polylines in, polygons out) so it is unit-tested; [`paint_way`] is the only
//! part that touches the window.

use gpui::{Pixels, Point, Window};

use crate::lanes::{Arrow, Category, DirLanes, Group, LaneConfig};
use crate::road_paint::{fill, lane_glyph, stroke, ASPHALT, CENTRE_LINE, LANE_LINE, V};
use crate::tags::Tags;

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
/// as (point, unit direction, segment length), if it is long enough.
fn arrow_site(line: &[V], need: f32) -> Option<(V, V)> {
    let (mut best, mut best_len) = (None, 0.0);
    for w in line.windows(2) {
        let d = w[1].sub(w[0]);
        let l = d.0.hypot(d.1);
        if l > best_len {
            best_len = l;
            best = Some((w[0].add(d.mul(0.5)), d.mul(1.0 / l)));
        }
    }
    best.filter(|_| best_len >= need)
}

/// Paint `c` along `centre` (screen px relative to `o`). `px_per_m` is screen
/// pixels per ground metre. Returns false (painting nothing) when the lanes
/// would be too narrow to read, so the caller keeps the ordinary stroke.
pub fn paint_way(
    window: &mut Window,
    o: Point<Pixels>,
    centre: &[V],
    c: &LaneConfig,
    left_hand: bool,
    px_per_m: f32,
) -> bool {
    if centre.len() < 2 || LANE_WIDTH_M * px_per_m < MIN_LANE_PX {
        return false;
    }
    let bands = bands(c, left_hand);
    let (Some(first), Some(last)) = (bands.first(), bands.last()) else {
        return false;
    };
    let px = |m: f32| m * px_per_m;
    // Asphalt, then tinted lanes on top.
    fill(
        window,
        o,
        &strip(centre, px(first.from), px(last.to)),
        ASPHALT,
    );
    for b in &bands {
        if let Some(t) = c.group(b.group).and_then(|d| lane_tint(d, b.lane)) {
            fill(window, o, &strip(centre, px(b.from), px(b.to)), t);
        }
    }
    // Dividers: dashed within a direction, double yellow between them.
    for w in bands.windows(2) {
        let edge = offset_polyline(centre, px(w[0].to));
        if w[0].group == w[1].group {
            dashed(window, o, &edge, 1.0, LANE_LINE);
        } else {
            let gap = 1.2;
            for d in [-gap, gap] {
                stroke(window, o, &offset_polyline(&edge, d), 1.0, CENTRE_LINE);
            }
        }
    }
    for m in [first.from, last.to] {
        stroke(window, o, &offset_polyline(centre, px(m)), 1.0, LANE_LINE);
    }
    // turn:lanes arrows at the middle of the longest segment.
    let len = (LANE_WIDTH_M * px_per_m * 1.3).min(30.0);
    if let Some((mid, dir)) = arrow_site(centre, len * 2.0) {
        let normal = V(-dir.1, dir.0);
        for b in &bands {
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
    true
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
