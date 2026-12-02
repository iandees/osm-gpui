//! Which way a node faces, read from its tags, and the wedge ("viewfield")
//! drawn to show it: a stop sign, a camera, a viewpoint, a street lamp.
//!
//! The tags are read the way iD reads them. A `*:direction` key
//! (`camera:direction`, `traffic_signals:direction`, ...) wins over a plain
//! `direction`. Its value is a `;`-separated list of compass bearings in
//! degrees (`45`, `270;90`), compass points (`N`, `nne`, `southwest`), a
//! range (`0-90`, drawn at its middle), or `forward` / `backward` / `both`,
//! which face along the node's ways. An all-way stop (`highway=stop` +
//! `stop=all`) faces every approach.

use crate::tags::Tags;

/// One direction a node faces.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Facing {
    /// A compass bearing in degrees clockwise from north, in `[0, 360)`.
    Bearing(f32),
    /// Facing traffic that travels along a way's direction: towards the
    /// previous node of each way the node is on.
    Forward,
    /// Facing traffic against a way's direction: towards the next node.
    Backward,
}

/// Radius of the wedge, in pixels from the node's centre, where nodes get
/// their full marker.
pub const WEDGE_RADIUS: f32 = 20.0;
/// Radius of the wedge below that zoom, beside the small square markers.
pub const WEDGE_RADIUS_SMALL: f32 = 11.0;

/// The wedge radius at `zoom`: smaller where node markers are small, so a
/// street of signs doesn't turn into a row of fans.
pub fn wedge_radius(zoom: f64) -> f32 {
    if zoom >= crate::layers::node_markers::FULL_MIN_ZOOM {
        WEDGE_RADIUS
    } else {
        WEDGE_RADIUS_SMALL
    }
}
/// Half the wedge's opening angle, in degrees.
pub const WEDGE_HALF_ANGLE: f32 = 30.0;
/// Width of the light outline around the wedge, in pixels.
pub const WEDGE_HALO: f32 = 1.5;
/// Fill of the wedge: the marker outline colour, partly transparent so the
/// imagery underneath still shows.
pub const WEDGE_RGBA: u32 = 0x1C1C1EB3;
/// The wedge's light outline, so it reads on dark imagery too.
pub const WEDGE_HALO_RGBA: u32 = 0xFFFFFFCC;
/// How many straight pieces the wedge's curved edge is made of.
const WEDGE_ARC_STEPS: usize = 6;

/// The directions `tags` say a node faces, or an empty list if it faces
/// none. `Forward` and `Backward` are only resolved later, against the ways
/// the node is on.
pub fn facings(tags: &Tags) -> Vec<Facing> {
    let mut out = Vec::new();
    let mut add = |f: Facing| {
        if !out.contains(&f) {
            out.push(f);
        }
    };
    if tags.get("traffic_sign:forward").is_some() {
        add(Facing::Forward);
    }
    if tags.get("traffic_sign:backward").is_some() {
        add(Facing::Backward);
    }
    // A key ending in `:direction`, the first by name so the choice is
    // stable; otherwise a plain `direction`.
    let value = tags
        .iter()
        .filter(|(k, _)| k.len() > ":direction".len() && k.ends_with(":direction"))
        .min_by(|a, b| a.0.cmp(b.0))
        .map(|(_, v)| v.as_str())
        .or_else(|| tags.get("direction"));
    let value = match value {
        Some(v) => v.to_ascii_lowercase(),
        None if tags.is("highway", "stop") && tags.is("stop", "all") => "all".to_string(),
        None => return out,
    };
    for part in value.split(';').map(str::trim).filter(|p| !p.is_empty()) {
        match part {
            "forward" => add(Facing::Forward),
            "backward" => add(Facing::Backward),
            "both" | "all" => {
                add(Facing::Forward);
                add(Facing::Backward);
            }
            _ => {
                if let Some(b) = parse_bearing(part) {
                    add(Facing::Bearing(b));
                }
            }
        }
    }
    out
}

/// A bearing in degrees in `[0, 360)` from a number, a compass point or a
/// `from-to` range (clockwise from `from`, drawn at its middle).
fn parse_bearing(s: &str) -> Option<f32> {
    if let Some(b) = compass_point(s) {
        return Some(b);
    }
    if let Some(b) = parse_degrees(s) {
        return Some(b);
    }
    // A range; skip the first character so a leading minus isn't a split.
    let split = s.char_indices().skip(1).find(|&(_, c)| c == '-')?.0;
    let from = parse_degrees(&s[..split]).or_else(|| compass_point(&s[..split]))?;
    let to = parse_degrees(&s[split + 1..]).or_else(|| compass_point(&s[split + 1..]))?;
    let span = (to - from).rem_euclid(360.0);
    Some((from + span / 2.0).rem_euclid(360.0))
}

fn parse_degrees(s: &str) -> Option<f32> {
    let v: f32 = s.trim().parse().ok()?;
    v.is_finite().then(|| v.rem_euclid(360.0))
}

fn compass_point(s: &str) -> Option<f32> {
    const POINTS: [(&str, &str); 16] = [
        ("n", "north"),
        ("nne", "northnortheast"),
        ("ne", "northeast"),
        ("ene", "eastnortheast"),
        ("e", "east"),
        ("ese", "eastsoutheast"),
        ("se", "southeast"),
        ("sse", "southsoutheast"),
        ("s", "south"),
        ("ssw", "southsouthwest"),
        ("sw", "southwest"),
        ("wsw", "westsouthwest"),
        ("w", "west"),
        ("wnw", "westnorthwest"),
        ("nw", "northwest"),
        ("nnw", "northnorthwest"),
    ];
    let s = s.trim().to_ascii_lowercase();
    POINTS
        .iter()
        .position(|&(short, long)| s == short || s == long)
        .map(|i| i as f32 * 22.5)
}

/// The unit screen vector (y down) of compass `bearing` degrees.
pub fn bearing_to_screen(bearing: f32) -> (f32, f32) {
    let r = bearing.to_radians();
    (r.sin(), -r.cos())
}

/// The outline of a wedge with its point at `apex`, opening towards the
/// unit vector `dir`: the apex, then the curved edge from one side to the
/// other. Fan triangles from the apex fill it.
pub fn wedge_outline(
    apex: (f32, f32),
    dir: (f32, f32),
    radius: f32,
    half_angle_deg: f32,
) -> [(f32, f32); WEDGE_ARC_STEPS + 2] {
    let centre = dir.1.atan2(dir.0);
    let half = half_angle_deg.to_radians();
    let mut pts = [apex; WEDGE_ARC_STEPS + 2];
    for (i, p) in pts.iter_mut().skip(1).enumerate() {
        let a = centre - half + 2.0 * half * i as f32 / WEDGE_ARC_STEPS as f32;
        *p = (apex.0 + radius * a.cos(), apex.1 + radius * a.sin());
    }
    pts
}

/// Whether two screen directions are close enough to draw as one wedge.
pub fn same_direction(a: (f32, f32), b: (f32, f32)) -> bool {
    a.0 * b.0 + a.1 * b.1 > 0.9998 // within about a degree
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(pairs: &[(&str, &str)]) -> Tags {
        Tags::from_pairs(pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())))
    }

    #[test]
    fn untagged_and_undirected_nodes_face_nothing() {
        assert!(facings(&Tags::new()).is_empty());
        assert!(facings(&tags(&[("highway", "stop")])).is_empty());
        assert!(facings(&tags(&[("direction", "clockwise")])).is_empty());
    }

    #[test]
    fn numeric_and_compass_directions() {
        assert_eq!(
            facings(&tags(&[("direction", "90")])),
            vec![Facing::Bearing(90.0)]
        );
        assert_eq!(
            facings(&tags(&[("direction", "-90")])),
            vec![Facing::Bearing(270.0)]
        );
        assert_eq!(
            facings(&tags(&[("direction", "NE")])),
            vec![Facing::Bearing(45.0)]
        );
        assert_eq!(
            facings(&tags(&[("direction", "southwest")])),
            vec![Facing::Bearing(225.0)]
        );
        assert_eq!(
            facings(&tags(&[("direction", "720.5")])),
            vec![Facing::Bearing(0.5)]
        );
    }

    #[test]
    fn several_directions_are_split_and_deduplicated() {
        assert_eq!(
            facings(&tags(&[("direction", "0; 180;0;W")])),
            vec![
                Facing::Bearing(0.0),
                Facing::Bearing(180.0),
                Facing::Bearing(270.0)
            ]
        );
    }

    #[test]
    fn a_range_is_drawn_at_its_middle_clockwise() {
        assert_eq!(
            facings(&tags(&[("direction", "0-90")])),
            vec![Facing::Bearing(45.0)]
        );
        assert_eq!(
            facings(&tags(&[("direction", "270-90")])),
            vec![Facing::Bearing(0.0)]
        );
        assert_eq!(
            facings(&tags(&[("direction", "N-E")])),
            vec![Facing::Bearing(45.0)]
        );
    }

    #[test]
    fn a_suffixed_direction_key_wins_over_plain_direction() {
        let t = tags(&[
            ("direction", "90"),
            ("camera:direction", "180"),
            ("man_made", "surveillance"),
        ]);
        assert_eq!(facings(&t), vec![Facing::Bearing(180.0)]);
        // `:direction` alone is not a suffixed key.
        assert_eq!(
            facings(&tags(&[(":direction", "10"), ("direction", "20")])),
            vec![Facing::Bearing(20.0)]
        );
    }

    #[test]
    fn way_relative_directions() {
        assert_eq!(
            facings(&tags(&[("direction", "forward")])),
            vec![Facing::Forward]
        );
        assert_eq!(
            facings(&tags(&[("traffic_signals:direction", "backward")])),
            vec![Facing::Backward]
        );
        assert_eq!(
            facings(&tags(&[("direction", "both")])),
            vec![Facing::Forward, Facing::Backward]
        );
        assert_eq!(
            facings(&tags(&[("traffic_sign:forward", "stop")])),
            vec![Facing::Forward]
        );
    }

    #[test]
    fn an_all_way_stop_faces_every_approach_unless_told_otherwise() {
        assert_eq!(
            facings(&tags(&[("highway", "stop"), ("stop", "all")])),
            vec![Facing::Forward, Facing::Backward]
        );
        assert_eq!(
            facings(&tags(&[
                ("highway", "stop"),
                ("stop", "all"),
                ("direction", "forward")
            ])),
            vec![Facing::Forward]
        );
    }

    #[test]
    fn bearings_map_to_screen_with_north_up() {
        let close =
            |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 1e-5 && (a.1 - b.1).abs() < 1e-5;
        assert!(close(bearing_to_screen(0.0), (0.0, -1.0)));
        assert!(close(bearing_to_screen(90.0), (1.0, 0.0)));
        assert!(close(bearing_to_screen(180.0), (0.0, 1.0)));
        assert!(close(bearing_to_screen(270.0), (-1.0, 0.0)));
    }

    #[test]
    fn the_wedge_opens_towards_its_direction() {
        let pts = wedge_outline((10.0, 10.0), (1.0, 0.0), 20.0, 30.0);
        assert_eq!(pts[0], (10.0, 10.0));
        for &(x, y) in &pts[1..] {
            let d = ((x - 10.0).powi(2) + (y - 10.0).powi(2)).sqrt();
            assert!((d - 20.0).abs() < 1e-3);
            assert!(x > 10.0 + 20.0 * 30f32.to_radians().cos() - 1e-3);
        }
        // The middle of the arc is straight ahead.
        let mid = pts[1 + WEDGE_ARC_STEPS / 2];
        assert!((mid.0 - 30.0).abs() < 1e-3 && (mid.1 - 10.0).abs() < 1e-3);
    }

    #[test]
    fn nearly_equal_directions_merge() {
        assert!(same_direction((1.0, 0.0), (1.0, 0.0)));
        let a = 0.5f32.to_radians();
        assert!(same_direction((1.0, 0.0), (a.cos(), a.sin())));
        let b = 3f32.to_radians();
        assert!(!same_direction((1.0, 0.0), (b.cos(), b.sin())));
    }
}
