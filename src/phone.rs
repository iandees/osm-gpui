//! Phone number formatting for the Fields section's telephone fields.
//!
//! A number is written in international form (`+1 650-253-0000`) as soon as it
//! is a valid number for the country the feature is in. The country comes from
//! a rough offline lookup over `assets/country_regions.json`, which is the
//! country-coder border data (ISC licence, rapideditor/country-coder v6.0.0)
//! reduced to each region's ISO 3166-1 code and its outline at 0.01° precision.
//! Text that is not (yet) a valid number is left exactly as typed.

use std::sync::OnceLock;

use serde::Deserialize;

const REGIONS_JSON: &str = include_str!("../assets/country_regions.json");

#[derive(Deserialize)]
struct RawRegion {
    r: String,
    /// Polygons, each a list of rings (outer ring first, then holes) of
    /// `[lon, lat]` points.
    p: Vec<Vec<Vec<[f64; 2]>>>,
}

struct Region {
    id: String,
    polygons: Vec<Vec<Vec<[f64; 2]>>>,
    /// `(min_lon, min_lat, max_lon, max_lat)`.
    bbox: (f64, f64, f64, f64),
}

impl Region {
    fn bbox_area(&self) -> f64 {
        (self.bbox.2 - self.bbox.0) * (self.bbox.3 - self.bbox.1)
    }

    fn contains(&self, lon: f64, lat: f64) -> bool {
        let (x0, y0, x1, y1) = self.bbox;
        if lon < x0 || lon > x1 || lat < y0 || lat > y1 {
            return false;
        }
        self.polygons.iter().any(|rings| {
            // Even-odd over all rings, so holes are excluded.
            rings
                .iter()
                .filter(|ring| ring_contains(ring, lon, lat))
                .count()
                % 2
                == 1
        })
    }
}

fn ring_contains(ring: &[[f64; 2]], lon: f64, lat: f64) -> bool {
    let mut inside = false;
    let mut j = ring.len() - 1;
    for i in 0..ring.len() {
        let (xi, yi) = (ring[i][0], ring[i][1]);
        let (xj, yj) = (ring[j][0], ring[j][1]);
        if (yi > lat) != (yj > lat) && lon < (xj - xi) * (lat - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn regions() -> &'static [Region] {
    static REGIONS: OnceLock<Vec<Region>> = OnceLock::new();
    REGIONS.get_or_init(|| {
        let raw: Vec<RawRegion> = serde_json::from_str(REGIONS_JSON).unwrap_or_default();
        raw.into_iter()
            .map(|r| {
                let mut bbox = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
                for [x, y] in r.p.iter().flatten().flatten() {
                    bbox = (
                        bbox.0.min(*x),
                        bbox.1.min(*y),
                        bbox.2.max(*x),
                        bbox.3.max(*y),
                    );
                }
                Region {
                    id: r.r,
                    polygons: r.p,
                    bbox,
                }
            })
            .collect()
    })
}

/// The ISO 3166-1 alpha-2 code of the country (or territory) at a location,
/// roughly. Where regions overlap, the smallest one wins.
pub fn region_at(lat: f64, lon: f64) -> Option<&'static str> {
    regions()
        .iter()
        .filter(|r| r.contains(lon, lat))
        .min_by(|a, b| a.bbox_area().total_cmp(&b.bbox_area()))
        .map(|r| r.id.as_str())
}

/// Format each `;`-separated number in `value` internationally when it is a
/// valid number (numbers without a leading `+` are read as belonging to
/// `region`); anything else is returned unchanged.
pub fn format_phone(value: &str, region: Option<&str>) -> String {
    let region = region.and_then(|r| r.parse::<phonenumber::country::Id>().ok());
    value
        .split(';')
        .map(|part| format_one(part, region))
        .collect::<Vec<_>>()
        .join(";")
}

fn format_one(part: &str, region: Option<phonenumber::country::Id>) -> String {
    let core = part.trim();
    if core.is_empty() {
        return part.to_string();
    }
    let lead = &part[..part.len() - part.trim_start().len()];
    let trail = &part[part.trim_end().len()..];
    match phonenumber::parse(region, core) {
        Ok(number) if phonenumber::is_valid(&number) => {
            let formatted = number
                .format()
                .mode(phonenumber::Mode::International)
                .to_string();
            format!("{lead}{formatted}{trail}")
        }
        _ => part.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_country_of_a_location() {
        assert_eq!(region_at(52.52, 13.40), Some("DE"));
        assert_eq!(region_at(37.77, -122.42), Some("US"));
        assert_eq!(region_at(21.31, -157.86), Some("US"));
        assert_eq!(region_at(51.50, -0.12), Some("GB"));
        assert_eq!(region_at(35.0, -40.0), None);
    }

    #[test]
    fn formats_valid_numbers_internationally() {
        assert_eq!(format_phone("6502530000", Some("US")), "+1 650-253-0000");
        assert_eq!(
            format_phone("(650) 253-0000", Some("US")),
            "+1 650-253-0000"
        );
        assert_eq!(format_phone("+16502530000", None), "+1 650-253-0000");
        assert_eq!(format_phone("+49 30 901820", None), "+49 30 901820");
    }

    #[test]
    fn leaves_unfinished_or_unknown_text_alone() {
        assert_eq!(format_phone("650253", Some("US")), "650253");
        assert_eq!(format_phone("6502530000", None), "6502530000");
        assert_eq!(format_phone("call me", Some("US")), "call me");
        assert_eq!(format_phone("", Some("US")), "");
    }

    #[test]
    fn formats_each_number_of_a_list() {
        assert_eq!(
            format_phone("6502530000; 12", Some("US")),
            "+1 650-253-0000; 12"
        );
    }
}
