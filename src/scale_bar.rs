//! Map scale bar: picks a round ground distance whose bar fits a target pixel
//! width, in metric and imperial. Pure arithmetic; drawing lives in the binary.

use crate::geometry::LatLon;

/// The bar is never longer than this many pixels.
pub const MAX_BAR_PX: f64 = 110.0;

const METERS_PER_FOOT: f64 = 0.3048;
const FEET_PER_MILE: f64 = 5280.0;

/// Ground metres covered by one screen pixel at `lat`, given the Web Mercator
/// pixels-per-metre of the view (which is stretched by 1/cos(lat)).
pub fn ground_meters_per_pixel(pixels_per_mercator_meter: f64, lat: f64) -> f64 {
    if !(pixels_per_mercator_meter.is_finite() && pixels_per_mercator_meter > 0.0) {
        return 0.0;
    }
    lat.to_radians().cos().abs() / pixels_per_mercator_meter
}

/// Convenience for a view centre.
pub fn ground_meters_per_pixel_at(pixels_per_mercator_meter: f64, center: LatLon) -> f64 {
    ground_meters_per_pixel(pixels_per_mercator_meter, center.lat)
}

/// A scale bar: its length in pixels and the label for the distance it spans.
#[derive(Debug, Clone, PartialEq)]
pub struct Bar {
    pub width_px: f32,
    pub label: String,
}

/// Largest 1/2/5 × 10^n not exceeding `max`; `None` when `max` is not
/// a positive finite number.
fn nice_floor(max: f64) -> Option<f64> {
    if !(max.is_finite() && max > 0.0) {
        return None;
    }
    let pow = 10f64.powf(max.log10().floor());
    [5.0, 2.0, 1.0]
        .iter()
        .map(|m| m * pow)
        .find(|v| *v <= max * (1.0 + 1e-9))
}

/// Metric bar, in m below 1 km and km above.
pub fn metric_bar(meters_per_pixel: f64) -> Option<Bar> {
    if !(meters_per_pixel.is_finite() && meters_per_pixel > 0.0) {
        return None;
    }
    let meters = nice_floor(MAX_BAR_PX * meters_per_pixel)?;
    let label = if meters >= 1000.0 {
        format!("{} km", trim(meters / 1000.0))
    } else if meters >= 1.0 {
        format!("{} m", trim(meters))
    } else {
        format!("{} cm", trim(meters * 100.0))
    };
    Some(Bar {
        width_px: (meters / meters_per_pixel) as f32,
        label,
    })
}

/// Imperial bar, in ft below a mile and mi above.
pub fn imperial_bar(meters_per_pixel: f64) -> Option<Bar> {
    if !(meters_per_pixel.is_finite() && meters_per_pixel > 0.0) {
        return None;
    }
    let max_feet = MAX_BAR_PX * meters_per_pixel / METERS_PER_FOOT;
    let (value, label) = if max_feet >= FEET_PER_MILE {
        let miles = nice_floor(max_feet / FEET_PER_MILE)?;
        (miles * FEET_PER_MILE, format!("{} mi", trim(miles)))
    } else {
        let feet = nice_floor(max_feet)?;
        (feet, format!("{} ft", trim(feet)))
    };
    Some(Bar {
        width_px: (value * METERS_PER_FOOT / meters_per_pixel) as f32,
        label,
    })
}

/// Formats without a trailing ".0" and without float noise.
fn trim(v: f64) -> String {
    let s = format!("{v:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metric_picks_round_lengths_that_fit() {
        let b = metric_bar(1.0).unwrap();
        assert_eq!(b.label, "100 m");
        assert!((b.width_px - 100.0).abs() < 1e-3);
        let b = metric_bar(10.0).unwrap();
        assert_eq!(b.label, "1 km");
        let b = metric_bar(3.0).unwrap(); // max 330 m -> 200 m
        assert_eq!(b.label, "200 m");
        assert!(b.width_px as f64 <= MAX_BAR_PX);
    }

    #[test]
    fn metric_goes_sub_metre_when_zoomed_far_in() {
        let b = metric_bar(0.01).unwrap(); // max 1.1 m
        assert_eq!(b.label, "1 m");
        let b = metric_bar(0.001).unwrap(); // max 11 cm
        assert_eq!(b.label, "10 cm");
    }

    #[test]
    fn imperial_switches_to_miles() {
        let b = imperial_bar(1.0).unwrap(); // max ~361 ft
        assert_eq!(b.label, "200 ft");
        let b = imperial_bar(100.0).unwrap(); // max 11 km ~ 6.8 mi
        assert_eq!(b.label, "5 mi");
        assert!(b.width_px as f64 <= MAX_BAR_PX);
    }

    #[test]
    fn bars_never_exceed_the_cap() {
        for i in 0..400 {
            let mpp = 0.001 * 1.05f64.powi(i);
            assert!(metric_bar(mpp).unwrap().width_px as f64 <= MAX_BAR_PX + 1e-3);
            assert!(imperial_bar(mpp).unwrap().width_px as f64 <= MAX_BAR_PX + 1e-3);
        }
    }

    #[test]
    fn degenerate_input_gives_no_bar() {
        assert!(metric_bar(0.0).is_none());
        assert!(imperial_bar(f64::NAN).is_none());
        assert_eq!(ground_meters_per_pixel(0.0, 10.0), 0.0);
    }

    #[test]
    fn ground_scale_shrinks_with_latitude() {
        let eq = ground_meters_per_pixel(1.0, 0.0);
        let hi = ground_meters_per_pixel(1.0, 60.0);
        assert!((eq - 1.0).abs() < 1e-9);
        assert!((hi - 0.5).abs() < 1e-9);
    }
}
