//! Editing building heights on the tilted map, as the `building-3d`
//! extension does: drag a roof up or down to change `height`, Shift-drag it
//! to lift the whole part, or drag the underside of a raised part to change
//! `min_height`. Pure: heights in, tags out.

use crate::tags::Tags;

/// The thinnest a part may be squeezed to (metres).
pub const MIN_THICKNESS_M: f64 = 0.5;
/// Storey height assumed when a part's tags don't imply one.
pub const LEVEL_HEIGHT_M: f64 = 3.0;

/// Which height a vertical drag changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerticalEdit {
    /// The top (roof): `height`.
    Top,
    /// The underside of a raised part: `min_height`.
    Bottom,
    /// The whole part, keeping its thickness (Shift-drag of the roof).
    Lift,
}

/// A part's bottom and top, in metres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Heights {
    pub min: f64,
    pub top: f64,
}

/// The height a drag of `edit` started from (what the pointer moves).
pub fn grabbed(h: Heights, edit: VerticalEdit) -> f64 {
    match edit {
        VerticalEdit::Top => h.top,
        VerticalEdit::Bottom | VerticalEdit::Lift => h.min,
    }
}

/// `h` with the edited height moved to `value` (metres), kept physically
/// sensible: the bottom never below ground nor above the top.
pub fn apply_vertical(h: Heights, edit: VerticalEdit, value: f64) -> Heights {
    match edit {
        VerticalEdit::Top => Heights {
            min: h.min,
            top: value.max(h.min + MIN_THICKNESS_M),
        },
        VerticalEdit::Bottom => Heights {
            min: value.clamp(0.0, (h.top - MIN_THICKNESS_M).max(0.0)),
            top: h.top,
        },
        VerticalEdit::Lift => {
            let thickness = h.top - h.min;
            let min = value.max(0.0);
            Heights {
                min,
                top: min + thickness,
            }
        }
    }
}

/// Round a dragged height to 0.1 m, or pull it onto the nearest of
/// `candidates` (other buildings' tops and bottoms) within `tolerance`.
pub fn snap_height(raw: f64, candidates: &[f64], tolerance: f64) -> f64 {
    candidates
        .iter()
        .copied()
        .filter(|c| (c - raw).abs() <= tolerance)
        .min_by(|a, b| (a - raw).abs().total_cmp(&(b - raw).abs()))
        .unwrap_or((raw * 10.0).round() / 10.0)
}

/// A height as a tag value: metres, at most two decimals, no trailing zeros.
pub fn format_height(m: f64) -> String {
    let rounded = (m * 100.0).round() / 100.0;
    let s = format!("{rounded:.2}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" {
        "0".to_string()
    } else {
        s.to_string()
    }
}

/// The storey height `tags` imply: the wall height over `building:levels`,
/// else the default.
fn level_height(tags: &Tags, old: Heights) -> f64 {
    tags.get("building:levels")
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|l| *l >= 1.0)
        .map(|l| (old.top - old.min).max(0.0) / l)
        .filter(|lh| (1.5..=10.0).contains(lh))
        .unwrap_or(LEVEL_HEIGHT_M)
}

/// The tags of a part whose heights went from `old` to `new`: `height` and
/// `min_height` in metres, and, when the part counts storeys,
/// `building:levels` / `building:min_level` rescaled by the storey height
/// they implied, so both descriptions keep agreeing.
pub fn retag_heights(tags_in: &Tags, old: Heights, new: Heights) -> Tags {
    let mut t = tags_in.clone();
    t.insert("height", format_height(new.top));
    if new.min > 0.005 {
        t.insert("min_height", format_height(new.min));
    } else {
        t.remove("min_height");
    }
    let lh = level_height(tags_in, old);
    if t.contains_key("building:levels") {
        let levels = ((new.top - new.min) / lh).round().max(1.0);
        t.insert("building:levels", format!("{levels}"));
    }
    if t.contains_key("building:min_level")
        || (new.min > 0.005 && t.contains_key("building:levels"))
    {
        let min_level = (new.min / lh).round();
        if min_level > 0.0 {
            t.insert("building:min_level", format!("{min_level}"));
        } else {
            t.remove("building:min_level");
        }
    }
    t
}

/// Height (Mercator meters) where the ray `origin + t·dir` crosses the
/// upright plane through `anchor` that faces the ray's horizontal
/// direction: how far up or down a vertical drag that grabbed `anchor` has
/// gone. `None` when the ray runs along the plane.
pub fn drag_height(origin: [f64; 3], dir: [f64; 3], anchor: [f64; 3]) -> Option<f64> {
    let n = [dir[0], dir[1]];
    let den = n[0] * dir[0] + n[1] * dir[1];
    if den.abs() < 1e-12 {
        return None;
    }
    let t = (n[0] * (anchor[0] - origin[0]) + n[1] * (anchor[1] - origin[1])) / den;
    let z = origin[2] + dir[2] * t;
    (t > 0.0 && z.is_finite()).then_some(z)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(kv: &[(&str, &str)]) -> Tags {
        let mut t = Tags::new();
        for (k, v) in kv {
            t.insert(*k, *v);
        }
        t
    }

    #[test]
    fn vertical_edits_stay_physical() {
        let h = Heights {
            min: 3.0,
            top: 12.0,
        };
        assert_eq!(apply_vertical(h, VerticalEdit::Top, 20.0).top, 20.0);
        assert_eq!(apply_vertical(h, VerticalEdit::Top, 1.0).top, 3.5);
        assert_eq!(apply_vertical(h, VerticalEdit::Bottom, -4.0).min, 0.0);
        assert_eq!(apply_vertical(h, VerticalEdit::Bottom, 30.0).min, 11.5);
        let lifted = apply_vertical(h, VerticalEdit::Lift, 6.0);
        assert_eq!((lifted.min, lifted.top), (6.0, 15.0));
    }

    #[test]
    fn retagging_keeps_levels_in_step_with_the_height() {
        let t = tags(&[("building", "yes"), ("building:levels", "4")]);
        let old = Heights {
            min: 0.0,
            top: 12.0,
        };
        let new = Heights {
            min: 0.0,
            top: 18.0,
        };
        let out = retag_heights(&t, old, new);
        assert_eq!(out.get("height"), Some("18"));
        assert_eq!(out.get("building:levels"), Some("6"));
        assert_eq!(out.get("min_height"), None);
        let raised = retag_heights(
            &t,
            old,
            Heights {
                min: 6.0,
                top: 18.0,
            },
        );
        assert_eq!(raised.get("min_height"), Some("6"));
        assert_eq!(raised.get("building:min_level"), Some("2"));
        assert_eq!(raised.get("building:levels"), Some("4"));
    }

    #[test]
    fn a_drag_reads_heights_on_the_plane_through_the_grabbed_point() {
        // Eye 100 m up, 100 m north, looking south; anchor at the origin,
        // 10 m up. Straight at the anchor reads its own height.
        let origin = [0.0, 100.0, 100.0];
        let anchor = [0.0, 0.0, 10.0];
        let dir = [0.0, -100.0, -90.0];
        assert!((drag_height(origin, dir, anchor).unwrap() - 10.0).abs() < 1e-9);
        // Aimed higher, it reads higher.
        let up = [0.0, -100.0, -70.0];
        assert!((drag_height(origin, up, anchor).unwrap() - 30.0).abs() < 1e-9);
        assert_eq!(snap_height(12.04, &[], 0.5), 12.0);
        assert_eq!(snap_height(12.3, &[12.5], 0.5), 12.5);
        assert_eq!(format_height(12.50), "12.5");
    }
}
