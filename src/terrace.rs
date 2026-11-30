//! Terrace's geometry: cutting a four-cornered area into equal strips, as for
//! a row of terraced houses.
//!
//! The cuts run across the area's narrow direction, so each part is a strip
//! as long as the area is wide: they connect points spaced evenly along the
//! two longer, opposite edges.

use crate::coordinates::LatLon;

/// The most parts one area can be cut into.
pub const MAX_PARTS: usize = 50;

/// What a valid part count is, given as text from the dialog.
pub fn parse_parts(text: &str) -> Option<usize> {
    let n: usize = text.trim().parse().ok()?;
    (2..=MAX_PARTS).contains(&n).then_some(n)
}

/// How an area's corners are cut into parts.
#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    /// How far the corners are rotated before cutting: with `q` the corners
    /// rotated left by this many places, the cuts connect points along
    /// `q0 -> q1` with the matching points along `q3 -> q2`.
    pub rotation: usize,
    /// The points along `q0 -> q1`, both corners included (`parts + 1`).
    pub a: Vec<LatLon>,
    /// The points along `q3 -> q2`, both corners included (`parts + 1`).
    pub b: Vec<LatLon>,
}

fn lerp(from: LatLon, to: LatLon, t: f64) -> LatLon {
    LatLon::new(
        from.lat + (to.lat - from.lat) * t,
        from.lon + (to.lon - from.lon) * t,
    )
}

/// How long the edge `a..b` is, in degrees of latitude (a longitude degree is
/// shrunk by the latitude, so the comparison is fair away from the equator).
fn length(a: LatLon, b: LatLon, cos_lat: f64) -> f64 {
    ((b.lon - a.lon) * cos_lat).hypot(b.lat - a.lat)
}

/// How to cut the quadrilateral `corners` (in ring order) into `parts` equal
/// strips. `None` if `parts` is outside `2..=MAX_PARTS`.
pub fn layout(corners: [LatLon; 4], parts: usize) -> Option<Layout> {
    if !(2..=MAX_PARTS).contains(&parts) {
        return None;
    }
    let cos_lat = corners[0].lat.to_radians().cos();
    let len = |i: usize| length(corners[i], corners[(i + 1) % 4], cos_lat);
    // Edges 0 and 2 face each other, as do 1 and 3. Cut along the pair that
    // is longer, so the parts are strips across the short direction.
    let rotation = usize::from(len(1) + len(3) > len(0) + len(2));
    let q = |i: usize| corners[(i + rotation) % 4];
    let step = |from: LatLon, to: LatLon| -> Vec<LatLon> {
        (0..=parts)
            .map(|k| lerp(from, to, k as f64 / parts as f64))
            .collect()
    };
    Some(Layout {
        rotation,
        a: step(q(0), q(1)),
        b: step(q(3), q(2)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(lat: f64, lon: f64) -> LatLon {
        LatLon::new(lat, lon)
    }

    #[test]
    fn a_wide_building_is_cut_across_its_short_side() {
        // 0.0002 deg tall, 0.0010 wide: the long edges are the top and bottom.
        let corners = [p(0.0, 0.0), p(0.0, 0.001), p(0.0002, 0.001), p(0.0002, 0.0)];
        let l = layout(corners, 5).unwrap();
        assert_eq!(l.rotation, 0);
        assert_eq!((l.a.len(), l.b.len()), (6, 6));
        // Cut lines are vertical (same lon at both ends) and evenly spaced.
        for k in 0..=5 {
            assert!((l.a[k].lon - l.b[k].lon).abs() < 1e-12);
            assert!((l.a[k].lon - 0.0002 * k as f64).abs() < 1e-12);
        }
        assert_eq!(l.a[0], corners[0]);
        assert_eq!(l.b[5], corners[2]);
    }

    #[test]
    fn a_tall_building_is_cut_the_other_way() {
        let corners = [p(0.0, 0.0), p(0.0, 0.0002), p(0.001, 0.0002), p(0.001, 0.0)];
        let l = layout(corners, 4).unwrap();
        assert_eq!(l.rotation, 1);
        // Rotated: q0 = (0, 0.0002), q1 = (0.001, 0.0002).
        assert_eq!(l.a[0], corners[1]);
        assert_eq!(l.a[4], corners[2]);
        assert_eq!(l.b[0], corners[0]);
        assert_eq!(l.b[4], corners[3]);
        assert!((l.a[2].lat - 0.0005).abs() < 1e-12);
    }

    #[test]
    fn the_part_count_must_be_in_range() {
        let corners = [p(0.0, 0.0), p(0.0, 1.0), p(1.0, 1.0), p(1.0, 0.0)];
        assert!(layout(corners, 1).is_none());
        assert!(layout(corners, MAX_PARTS + 1).is_none());
        assert!(layout(corners, MAX_PARTS).is_some());
        assert_eq!(parse_parts(" 6 "), Some(6));
        for bad in ["", "1", "0", "-3", "51", "2.5", "x"] {
            assert_eq!(parse_parts(bad), None, "{bad}");
        }
    }
}
