//! Reading a typed or pasted position, for the command palette's "Go to".
//!
//! [`parse`] accepts:
//!
//! * decimal degrees: `40.4462, -79.9822`, `40.4462 -79.9822`, `40.4462;-79.9822`
//! * hemisphere letters before or after: `40.4462N 79.9822W`, `N 40.4462, W 79.9822`
//!   (with letters the halves may come in either order: `79.98W 40.45N`)
//! * degrees, minutes and seconds: `40°26'46"N 79°58'56"W`,
//!   `40° 26.767' N, 79° 58.933' W`, `40 26 46 N 79 58 56 W`
//! * map links: `…/#map=17/40.4462/-79.9822` (openstreetmap.org, iD),
//!   `?mlat=40.4&mlon=-79.9`, `geo:40.4,-79.9?z=17`, Google's `@40.4,-79.9,17z`,
//!   and `lat=…&lon=…` (with `zoom=` / `z=` when given)
//!
//! Anything else (stray words, out-of-range values) is `None`, so a query
//! like `highway 12` never reads as a position.

/// A position read from text, with the zoom a map link carried.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParsedPosition {
    pub lat: f64,
    pub lon: f64,
    pub zoom: Option<f64>,
}

/// Read `text` as a position, or `None` if it is not one.
pub fn parse(text: &str) -> Option<ParsedPosition> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    parse_link(text).or_else(|| parse_plain(text))
}

fn in_range(lat: f64, lon: f64) -> bool {
    lat.is_finite()
        && lon.is_finite()
        && (-90.0..=90.0).contains(&lat)
        && (-180.0..=180.0).contains(&lon)
}

fn position(lat: f64, lon: f64, zoom: Option<f64>) -> Option<ParsedPosition> {
    in_range(lat, lon).then_some(ParsedPosition {
        lat,
        lon,
        zoom: zoom.filter(|z| z.is_finite() && (0.0..=24.0).contains(z)),
    })
}

/// The map-link forms. Only tried when the text holds a `=`, `geo:` or `@`.
fn parse_link(text: &str) -> Option<ParsedPosition> {
    // geo:LAT,LON[,ALT][;crs=…][?z=Z]
    if let Some(rest) = text
        .get(..4)
        .filter(|p| p.eq_ignore_ascii_case("geo:"))
        .map(|_| &text[4..])
    {
        let (coords, query) = rest.split_once('?').unwrap_or((rest, ""));
        let coords = coords.split(';').next().unwrap_or("");
        let mut parts = coords.split(',');
        let lat = parts.next()?.trim().parse().ok()?;
        let lon = parts.next()?.trim().parse().ok()?;
        let zoom = params(query)
            .find(|(k, _)| *k == "z")
            .and_then(|(_, v)| v.parse().ok());
        return position(lat, lon, zoom);
    }

    let params: Vec<(&str, &str)> = params(text).collect();
    let get = |key: &str| {
        params
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .and_then(|(_, v)| v.parse::<f64>().ok())
    };

    // map=Z/LAT/LON
    if let Some((_, value)) = params.iter().find(|(k, _)| *k == "map") {
        let mut parts = value.split('/');
        let zoom = parts.next()?.parse().ok();
        let lat = parts.next()?.parse().ok()?;
        let lon = parts.next()?.parse().ok()?;
        return position(lat, lon, zoom);
    }
    let zoom = get("zoom").or_else(|| get("z"));
    if let (Some(lat), Some(lon)) = (get("mlat"), get("mlon")) {
        return position(lat, lon, zoom);
    }
    if let (Some(lat), Some(lon)) = (get("lat"), get("lon").or_else(|| get("lng"))) {
        return position(lat, lon, zoom);
    }

    // Google Maps: …/@LAT,LON,17z/…
    if text.contains("://") {
        let at = text.find('@')?;
        let rest = &text[at + 1..];
        let rest = rest.split(['/', '?']).next().unwrap_or(rest);
        let mut parts = rest.split(',');
        let lat = parts.next()?.parse().ok()?;
        let lon = parts.next()?.parse().ok()?;
        let zoom = parts
            .next()
            .and_then(|z| z.strip_suffix('z'))
            .and_then(|z| z.parse().ok());
        return position(lat, lon, zoom);
    }
    None
}

/// `key=value` pairs anywhere in a URL (query string or fragment).
fn params(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.split(['?', '&', '#', ';'])
        .filter_map(|part| part.split_once('='))
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Unit {
    None,
    Deg,
    Min,
    Sec,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Token {
    Num(f64, Unit),
    Hemi(char),
    Sep,
}

fn tokenize(text: &str) -> Option<Vec<Token>> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == ',' || c == ';' {
            out.push(Token::Sep);
            i += 1;
            continue;
        }
        let signed = matches!(c, '-' | '+' | '−')
            && chars
                .get(i + 1)
                .is_some_and(|n| n.is_ascii_digit() || *n == '.');
        if signed || c.is_ascii_digit() || c == '.' {
            let start = i;
            i += 1;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                i += 1;
            }
            let raw: String = chars[start..i]
                .iter()
                .map(|&c| if c == '−' { '-' } else { c })
                .collect();
            let value: f64 = raw.parse().ok()?;
            // A unit mark may follow after spaces: `40 °`.
            let mut j = i;
            while j < chars.len() && chars[j] == ' ' {
                j += 1;
            }
            let unit = match chars.get(j) {
                Some('°' | 'º' | '˚') => Unit::Deg,
                Some('\'' | '′' | '’' | '‘') => {
                    if matches!(chars.get(j + 1), Some('\'' | '′' | '’')) {
                        j += 1;
                        Unit::Sec
                    } else {
                        Unit::Min
                    }
                }
                Some('"' | '″' | '”' | '“') => Unit::Sec,
                _ => Unit::None,
            };
            if unit != Unit::None {
                i = j + 1;
            }
            out.push(Token::Num(value, unit));
            continue;
        }
        let upper = c.to_ascii_uppercase();
        if matches!(upper, 'N' | 'S' | 'E' | 'W') {
            // A lone letter only: "NEW" or "Edit" is not a hemisphere.
            let before = i > 0 && chars[i - 1].is_alphabetic();
            let after = chars.get(i + 1).is_some_and(|n| n.is_alphabetic());
            if before || after {
                return None;
            }
            out.push(Token::Hemi(upper));
            i += 1;
            continue;
        }
        return None;
    }
    Some(out)
}

#[derive(Default, Debug)]
struct Group {
    hemi: Option<char>,
    nums: Vec<(f64, Unit)>,
}

/// Split tokens into the two halves of a position.
fn group(tokens: &[Token]) -> Option<Vec<Group>> {
    let mut groups: Vec<Group> = Vec::new();
    let mut current = Group::default();
    let close = |current: &mut Group, groups: &mut Vec<Group>| {
        if current.hemi.is_some() || !current.nums.is_empty() {
            groups.push(std::mem::take(current));
        }
    };
    for &token in tokens {
        match token {
            Token::Sep => close(&mut current, &mut groups),
            Token::Hemi(h) => {
                if current.nums.is_empty() {
                    if current.hemi.is_some() {
                        return None;
                    }
                    current.hemi = Some(h);
                } else if current.hemi.is_none() {
                    current.hemi = Some(h);
                    close(&mut current, &mut groups);
                } else {
                    close(&mut current, &mut groups);
                    current.hemi = Some(h);
                }
            }
            Token::Num(v, unit) => {
                // A degrees mark, or a sign, starts the next half.
                let starts_new =
                    !current.nums.is_empty() && (unit == Unit::Deg || v.is_sign_negative());
                if starts_new {
                    close(&mut current, &mut groups);
                }
                current.nums.push((v, unit));
            }
        }
    }
    close(&mut current, &mut groups);

    // `40 26 46 79 58 56` or `40.1 -79.2` written as one run: halve it.
    if groups.len() == 1 && groups[0].hemi.is_none() {
        let nums = std::mem::take(&mut groups[0].nums);
        if !nums.len().is_multiple_of(2) || nums.len() > 6 {
            return None;
        }
        let (a, b) = nums.split_at(nums.len() / 2);
        groups = vec![
            Group {
                hemi: None,
                nums: a.to_vec(),
            },
            Group {
                hemi: None,
                nums: b.to_vec(),
            },
        ];
    }
    (groups.len() == 2).then_some(groups)
}

/// One half's value in degrees.
fn value(group: &Group) -> Option<f64> {
    let nums = &group.nums;
    if nums.is_empty() || nums.len() > 3 {
        return None;
    }
    // Units, where given, must run degrees, minutes, seconds in order.
    let expected = [Unit::Deg, Unit::Min, Unit::Sec];
    for (k, (_, unit)) in nums.iter().enumerate() {
        if *unit != Unit::None && *unit != expected[k] {
            return None;
        }
    }
    let negative = nums[0].0.is_sign_negative();
    let mut total = nums[0].0.abs();
    for (k, (v, _)) in nums.iter().enumerate().skip(1) {
        // Only the last part may have a fraction, and later parts are
        // unsigned and under 60.
        if nums[k - 1].0.fract() != 0.0 || v.is_sign_negative() || *v >= 60.0 {
            return None;
        }
        total += v / 60f64.powi(k as i32);
    }
    let south_or_west = matches!(group.hemi, Some('S' | 'W'));
    if negative && south_or_west {
        return None;
    }
    Some(if negative || south_or_west {
        -total
    } else {
        total
    })
}

fn parse_plain(text: &str) -> Option<ParsedPosition> {
    let tokens = tokenize(text)?;
    let groups = group(&tokens)?;
    let a = value(&groups[0])?;
    let b = value(&groups[1])?;
    let is_lat = |g: &Group| matches!(g.hemi, Some('N' | 'S'));
    let is_lon = |g: &Group| matches!(g.hemi, Some('E' | 'W'));
    let (lat, lon) = if is_lon(&groups[0]) || is_lat(&groups[1]) {
        if is_lat(&groups[0]) || is_lon(&groups[1]) {
            return None;
        }
        (b, a)
    } else {
        if is_lon(&groups[0]) || is_lat(&groups[1]) {
            return None;
        }
        (a, b)
    };
    position(lat, lon, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(text: &str, lat: f64, lon: f64) {
        let got = parse(text).unwrap_or_else(|| panic!("{text:?} did not parse"));
        assert!(
            (got.lat - lat).abs() < 1e-4 && (got.lon - lon).abs() < 1e-4,
            "{text:?} gave {got:?}, wanted {lat}, {lon}"
        );
    }

    #[test]
    fn decimal_pairs() {
        near("40.4462, -79.9822", 40.4462, -79.9822);
        near("40.4462 -79.9822", 40.4462, -79.9822);
        near("  40.4462;-79.9822 ", 40.4462, -79.9822);
        near("-33.8688,151.2093", -33.8688, 151.2093);
        near("51 0", 51.0, 0.0);
        near("+40.5, −79.5", 40.5, -79.5);
    }

    #[test]
    fn hemisphere_letters() {
        near("40.4462N 79.9822W", 40.4462, -79.9822);
        near("N 40.4462, W 79.9822", 40.4462, -79.9822);
        near("40.4462 n, 79.9822 w", 40.4462, -79.9822);
        near("33.87S 151.21E", -33.87, 151.21);
        // Either order once letters say which is which.
        near("79.9822W 40.4462N", 40.4462, -79.9822);
    }

    #[test]
    fn degrees_minutes_seconds() {
        near("40°26'46\"N 79°58'56\"W", 40.446111, -79.982222);
        near("40° 26′ 46″ N, 79° 58′ 56″ W", 40.446111, -79.982222);
        near("40°26.767'N 79°58.933'W", 40.446117, -79.982217);
        near("40 26 46 N 79 58 56 W", 40.446111, -79.982222);
        near("40°26'46''N 79°58'56''W", 40.446111, -79.982222);
        near("40 26 46 79 58 56", 40.446111, 79.982222);
    }

    #[test]
    fn map_links() {
        let osm = parse("https://www.openstreetmap.org/#map=17/40.44620/-79.98220").unwrap();
        assert_eq!(
            (osm.lat, osm.lon, osm.zoom),
            (40.4462, -79.9822, Some(17.0))
        );
        let id = parse("https://www.openstreetmap.org/edit?editor=id#map=19.5/40.4/-79.9").unwrap();
        assert_eq!(id.zoom, Some(19.5));
        let marker =
            parse("https://www.openstreetmap.org/?mlat=40.4&mlon=-79.9#map=15/40.4/-79.9").unwrap();
        assert_eq!((marker.lat, marker.lon), (40.4, -79.9));
        let geo = parse("geo:40.4,-79.9?z=16").unwrap();
        assert_eq!((geo.lat, geo.lon, geo.zoom), (40.4, -79.9, Some(16.0)));
        let geo_alt = parse("GEO:40.4,-79.9,250;u=10").unwrap();
        assert_eq!(
            (geo_alt.lat, geo_alt.lon, geo_alt.zoom),
            (40.4, -79.9, None)
        );
        let google = parse("https://www.google.com/maps/@40.4462,-79.9822,17z/data=!3m1").unwrap();
        assert_eq!(
            (google.lat, google.lon, google.zoom),
            (40.4462, -79.9822, Some(17.0))
        );
        let plain = parse("lat=40.4&lon=-79.9&zoom=12").unwrap();
        assert_eq!(
            (plain.lat, plain.lon, plain.zoom),
            (40.4, -79.9, Some(12.0))
        );
    }

    #[test]
    fn rejects_non_positions() {
        for text in [
            "",
            "highway=residential",
            "highway 12",
            "add",
            "40.4",
            "1 2 3",
            "91, 10",
            "10, 181",
            "40°70'N 79°W",
            "N 40 N 79",
            "40N 79N",
            "-40S 79E",
            "NEW 40 79",
            "40.4.4 79",
            "geo:abc",
        ] {
            assert_eq!(parse(text), None, "{text:?} should not parse");
        }
    }
}
