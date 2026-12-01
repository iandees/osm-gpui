//! Colour values for the Fields section's colour fields (`colour`,
//! `building:colour`, `ref:colour`, `colour:back`, …).
//!
//! OSM writes a colour either as a hex triplet (`#rrggbb`, or the short
//! `#rgb`) or as a CSS colour name (`red`, `darkgreen`). [`parse_colour`]
//! reads both so a swatch can show what a field holds, and [`format_hex`]
//! writes the lowercase `#rrggbb` form the colour picker produces.

/// CSS colour names mappers commonly use, as `(name, 0xRRGGBB)`.
const NAMED: &[(&str, u32)] = &[
    ("black", 0x000000),
    ("silver", 0xc0c0c0),
    ("gray", 0x808080),
    ("grey", 0x808080),
    ("white", 0xffffff),
    ("maroon", 0x800000),
    ("red", 0xff0000),
    ("purple", 0x800080),
    ("fuchsia", 0xff00ff),
    ("magenta", 0xff00ff),
    ("green", 0x008000),
    ("lime", 0x00ff00),
    ("olive", 0x808000),
    ("yellow", 0xffff00),
    ("navy", 0x000080),
    ("blue", 0x0000ff),
    ("teal", 0x008080),
    ("aqua", 0x00ffff),
    ("cyan", 0x00ffff),
    ("orange", 0xffa500),
    ("brown", 0xa52a2a),
    ("pink", 0xffc0cb),
    ("gold", 0xffd700),
    ("beige", 0xf5f5dc),
    ("ivory", 0xfffff0),
    ("tan", 0xd2b48c),
    ("khaki", 0xf0e68c),
    ("salmon", 0xfa8072),
    ("violet", 0xee82ee),
    ("indigo", 0x4b0082),
    ("turquoise", 0x40e0d0),
    ("darkgreen", 0x006400),
    ("darkblue", 0x00008b),
    ("darkred", 0x8b0000),
    ("darkgray", 0xa9a9a9),
    ("darkgrey", 0xa9a9a9),
    ("lightgray", 0xd3d3d3),
    ("lightgrey", 0xd3d3d3),
    ("lightblue", 0xadd8e6),
    ("lightgreen", 0x90ee90),
];

/// Whether `key` holds a colour: `colour`/`color` as a whole key or as any
/// `:`-separated part (`building:colour`, `ref:colour`, `colour:back`,
/// `roof:colour`).
pub fn is_colour_key(key: &str) -> bool {
    key.split(':')
        .any(|part| part == "colour" || part == "color")
}

/// Read `value` as a colour: `#rgb`, `#rrggbb` or a CSS colour name, ignoring
/// case and surrounding space. Returns `None` for anything else (including
/// values the picker cannot represent, like `red;blue`).
pub fn parse_colour(value: &str) -> Option<[u8; 3]> {
    let value = value.trim().to_ascii_lowercase();
    if let Some(hex) = value.strip_prefix('#') {
        if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        return match hex.len() {
            3 => {
                let digit = |i: usize| u8::from_str_radix(&hex[i..=i], 16).ok().map(|d| d * 17);
                Some([digit(0)?, digit(1)?, digit(2)?])
            }
            6 => {
                let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
                Some([byte(0)?, byte(2)?, byte(4)?])
            }
            _ => None,
        };
    }
    NAMED
        .iter()
        .find(|(name, _)| *name == value)
        .map(|&(_, rgb)| [(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8])
}

/// The `#rrggbb` form of a colour, lowercase.
pub fn format_hex(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_colour_keys() {
        for key in [
            "colour",
            "color",
            "building:colour",
            "ref:colour",
            "colour:back",
            "roof:colour",
        ] {
            assert!(is_colour_key(key), "{key}");
        }
        for key in ["name", "colourful", "colours", "ref", "surface:colourless"] {
            assert!(!is_colour_key(key), "{key}");
        }
    }

    #[test]
    fn parses_hex_and_names() {
        assert_eq!(parse_colour("#ff8000"), Some([255, 128, 0]));
        assert_eq!(parse_colour(" #FF8000 "), Some([255, 128, 0]));
        assert_eq!(parse_colour("#f80"), Some([255, 136, 0]));
        assert_eq!(parse_colour("Red"), Some([255, 0, 0]));
        assert_eq!(parse_colour("darkgreen"), Some([0, 100, 0]));
    }

    #[test]
    fn rejects_non_colours() {
        for value in [
            "",
            "#",
            "#ff",
            "#ff80",
            "#gggggg",
            "#ff80000",
            "red;blue",
            "rgb(1,2,3)",
        ] {
            assert_eq!(parse_colour(value), None, "{value}");
        }
    }

    #[test]
    fn formats_lowercase_hex() {
        assert_eq!(format_hex([255, 128, 0]), "#ff8000");
        assert_eq!(format_hex([0, 0, 10]), "#00000a");
    }
}
