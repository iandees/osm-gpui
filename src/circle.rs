//! Circle mode's geometry: a regular polygon inscribed in a circle, with its
//! first vertex at the clicked angle.
//!
//! Pure functions over a planar frame. Callers work in screen pixels (which
//! are isotropic, unlike raw lat/lon) and convert the result back to geo
//! coordinates, the way Arc mode does.

use std::f64::consts::TAU;

/// Vertex count of a new circle.
pub const DEFAULT_SIDES: usize = 24;
/// The fewest vertices a circle can have (a triangle).
pub const MIN_SIDES: usize = 3;
/// The most vertices a circle can have; well under the server's way limit.
pub const MAX_SIDES: usize = 360;
/// A radius (in pixels) below this is a mis-click, not a circle.
pub const MIN_RADIUS_PX: f64 = 3.0;

/// `sides` plus `delta`, kept within [`MIN_SIDES`]..=[`MAX_SIDES`].
pub fn step_sides(sides: usize, delta: i32) -> usize {
    (sides as i64 + i64::from(delta)).clamp(MIN_SIDES as i64, MAX_SIDES as i64) as usize
}

/// The distance from `center` to `edge`: the circle's radius.
pub fn radius(center: (f64, f64), edge: (f64, f64)) -> f64 {
    (edge.0 - center.0).hypot(edge.1 - center.1)
}

/// The vertices of the circle around `center` through `edge`, as `sides`
/// points in order. The first vertex is `edge` itself, so the polygon is
/// aligned to where the user clicked. `None` if the radius is below
/// [`MIN_RADIUS_PX`] or `sides` is below [`MIN_SIDES`].
pub fn circle_points(
    center: (f64, f64),
    edge: (f64, f64),
    sides: usize,
) -> Option<Vec<(f64, f64)>> {
    let r = radius(center, edge);
    if r < MIN_RADIUS_PX || sides < MIN_SIDES {
        return None;
    }
    let theta0 = (edge.1 - center.1).atan2(edge.0 - center.0);
    Some(
        (0..sides)
            .map(|i| {
                let theta = theta0 + TAU * (i as f64 / sides as f64);
                (center.0 + r * theta.cos(), center.1 + r * theta.sin())
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertices_lie_on_the_circle_and_start_at_the_edge_point() {
        let center = (100.0, 50.0);
        let edge = (130.0, 90.0);
        let pts = circle_points(center, edge, 12).unwrap();
        assert_eq!(pts.len(), 12);
        assert!((pts[0].0 - edge.0).abs() < 1e-9 && (pts[0].1 - edge.1).abs() < 1e-9);
        let r = radius(center, edge);
        for p in &pts {
            assert!((radius(center, *p) - r).abs() < 1e-9);
        }
    }

    #[test]
    fn vertices_are_evenly_spaced() {
        let pts = circle_points((0.0, 0.0), (10.0, 0.0), 8).unwrap();
        let chord = |a: (f64, f64), b: (f64, f64)| radius(a, b);
        let first = chord(pts[0], pts[1]);
        for i in 0..pts.len() {
            let next = pts[(i + 1) % pts.len()];
            assert!((chord(pts[i], next) - first).abs() < 1e-9);
        }
    }

    #[test]
    fn a_tiny_radius_or_too_few_sides_make_no_circle() {
        assert!(circle_points((0.0, 0.0), (1.0, 0.0), 24).is_none());
        assert!(circle_points((0.0, 0.0), (0.0, 0.0), 24).is_none());
        assert!(circle_points((0.0, 0.0), (10.0, 0.0), 2).is_none());
    }

    #[test]
    fn step_sides_stays_in_range() {
        assert_eq!(step_sides(24, 1), 25);
        assert_eq!(step_sides(24, -1), 23);
        assert_eq!(step_sides(MIN_SIDES, -1), MIN_SIDES);
        assert_eq!(step_sides(MAX_SIDES, 5), MAX_SIDES);
    }
}
