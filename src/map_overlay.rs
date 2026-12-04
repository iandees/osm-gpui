//! Map overlays, after StreetComplete's: a lens that asks one question of
//! every feature it applies to (is this street lit? does this road have
//! sidewalks?), colours each feature by its answer, with features that have
//! no answer yet loudest, and lets the answer be set from a small popup at
//! the click.
//!
//! An overlay is data:
//! - `applies`: MapCSS selectors for the features it asks about. Others are
//!   drawn faintly and are not selectable while it is on;
//! - `classes`: tag tests (appended to every `applies` selector) and the
//!   colour of features that pass, in drawing order, so later classes win.
//!   A feature that passes none is drawn in the "missing" colour;
//! - `editor`: what the popup offers, either a list of choices, each a set
//!   of tag writes, or a left/right pair (sidewalks).
//!
//! Drawing is a generated MapCSS stylesheet ([`stylesheet_source`]): the
//! faint `overlay_base.mapcss` with the overlay's rules appended. While an
//! overlay is on, [`crate::style::custom::active_stylesheet`] returns it.

use crate::style::mapcss::{FeatureMatcher, Stylesheet};
use crate::tags::Tags;
use std::sync::{Arc, OnceLock, RwLock};

const BASE: &str = include_str!("../assets/overlay_base.mapcss");

/// A group of answers drawn in one colour: the legend's rows.
#[derive(Debug)]
pub struct Class {
    /// Locale key of the legend label.
    pub label: &'static str,
    /// MapCSS tag tests (`[lit=yes]`); a feature passing any of them is in
    /// the class.
    pub tests: &'static [&'static str],
    pub color: u32,
}

/// One answer the popup offers: the tags it writes (`None` removes a key).
#[derive(Debug)]
pub struct Choice {
    pub label: &'static str,
    pub tags: &'static [(&'static str, Option<&'static str>)],
    pub color: u32,
}

impl Choice {
    /// Whether `tags` already hold this answer.
    pub fn is_current(&self, tags: &Tags) -> bool {
        self.tags.iter().all(|(k, v)| tags.get(k) == *v)
    }
}

#[derive(Debug)]
pub enum Editor {
    /// Pick one; keys 1–9 in order.
    Choices(&'static [Choice]),
    /// A value for each side of the way (`<key>:left` / `<key>:right`,
    /// written in the shortest form); keys 1–4 for the left, 5–8 for the right.
    Sides { key: &'static str },
}

#[derive(Debug)]
pub struct Overlay {
    /// Stable id: the `SetOverlay` action's argument and the locale infix.
    pub id: &'static str,
    /// Locale key of the overlay's name.
    pub name: &'static str,
    pub applies: Vec<String>,
    /// Legend label and colour of features with no answer.
    pub missing: (&'static str, u32),
    pub classes: &'static [Class],
    pub editor: Editor,
}

/// Roads and paths people walk, cycle or drive along.
const WAYS_TO_TRAVEL: &[&str] = &[
    "primary",
    "primary_link",
    "secondary",
    "secondary_link",
    "tertiary",
    "tertiary_link",
    "unclassified",
    "residential",
    "living_street",
    "service",
    "pedestrian",
    "footway",
    "path",
    "cycleway",
    "steps",
    "bridleway",
    "track",
];

/// Roads a sidewalk can run beside.
const ROADS_WITH_SIDEWALKS: &[&str] = &[
    "trunk",
    "trunk_link",
    "primary",
    "primary_link",
    "secondary",
    "secondary_link",
    "tertiary",
    "tertiary_link",
    "unclassified",
    "residential",
    "living_street",
];

const MISSING: u32 = 0xff3b30;
const OTHER: u32 = 0x8e8e93;

static LIT_CLASSES: &[Class] = &[
    Class {
        label: "overlay.class.other_value",
        tests: &["[lit]"],
        color: OTHER,
    },
    Class {
        label: "overlay.lit.class.lit",
        tests: &[
            "[lit=yes]",
            "[lit=24/7]",
            "[lit=automatic]",
            "[lit=sunset-sunrise]",
            "[lit=dusk-dawn]",
        ],
        color: 0xffd60a,
    },
    Class {
        label: "overlay.lit.class.unlit",
        tests: &["[lit=no]", "[lit=disused]"],
        color: 0x5e7ce2,
    },
];

static LIT_CHOICES: &[Choice] = &[
    Choice {
        label: "overlay.lit.choice.yes",
        tags: &[("lit", Some("yes"))],
        color: 0xffd60a,
    },
    Choice {
        label: "overlay.lit.choice.no",
        tags: &[("lit", Some("no"))],
        color: 0x5e7ce2,
    },
    Choice {
        label: "overlay.lit.choice.automatic",
        tags: &[("lit", Some("automatic"))],
        color: 0xffd60a,
    },
    Choice {
        label: "overlay.choice.unknown",
        tags: &[("lit", None)],
        color: MISSING,
    },
];

const PAVED: u32 = 0x64d2ff;
const UNPAVED: u32 = 0xc69c6d;

static SURFACE_CLASSES: &[Class] = &[
    Class {
        label: "overlay.class.other_value",
        tests: &["[surface]"],
        color: OTHER,
    },
    Class {
        label: "overlay.surface.class.paved",
        tests: &[
            "[surface=paved]",
            "[surface=asphalt]",
            "[surface=chipseal]",
            "[surface=concrete]",
            "[surface=concrete:plates]",
            "[surface=concrete:lanes]",
            "[surface=paving_stones]",
            "[surface=sett]",
            "[surface=unhewn_cobblestone]",
            "[surface=cobblestone]",
            "[surface=bricks]",
            "[surface=metal]",
            "[surface=wood]",
        ],
        color: PAVED,
    },
    Class {
        label: "overlay.surface.class.unpaved",
        tests: &[
            "[surface=unpaved]",
            "[surface=compacted]",
            "[surface=fine_gravel]",
            "[surface=gravel]",
            "[surface=pebblestone]",
            "[surface=rock]",
            "[surface=ground]",
            "[surface=dirt]",
            "[surface=earth]",
            "[surface=grass]",
            "[surface=mud]",
            "[surface=sand]",
            "[surface=woodchips]",
        ],
        color: UNPAVED,
    },
];

static SURFACE_CHOICES: &[Choice] = &[
    Choice {
        label: "overlay.surface.choice.asphalt",
        tags: &[("surface", Some("asphalt"))],
        color: PAVED,
    },
    Choice {
        label: "overlay.surface.choice.concrete",
        tags: &[("surface", Some("concrete"))],
        color: PAVED,
    },
    Choice {
        label: "overlay.surface.choice.paving_stones",
        tags: &[("surface", Some("paving_stones"))],
        color: PAVED,
    },
    Choice {
        label: "overlay.surface.choice.compacted",
        tags: &[("surface", Some("compacted"))],
        color: UNPAVED,
    },
    Choice {
        label: "overlay.surface.choice.gravel",
        tags: &[("surface", Some("gravel"))],
        color: UNPAVED,
    },
    Choice {
        label: "overlay.surface.choice.ground",
        tags: &[("surface", Some("ground"))],
        color: UNPAVED,
    },
    Choice {
        label: "overlay.surface.choice.grass",
        tags: &[("surface", Some("grass"))],
        color: UNPAVED,
    },
    Choice {
        label: "overlay.choice.unknown",
        tags: &[("surface", None)],
        color: MISSING,
    },
];

const SIDE_YES: u32 = 0x30d158;
const SIDE_NO: u32 = 0x8e8e93;
const SIDE_SEPARATE: u32 = 0xbf5af2;
const SIDE_MIXED: u32 = 0xff9f0a;

static SIDEWALK_CLASSES: &[Class] = &[
    Class {
        label: "overlay.sidewalk.class.mixed",
        tests: &[
            "[sidewalk=left]",
            "[sidewalk=right]",
            "[sidewalk:left]",
            "[sidewalk:right]",
        ],
        color: SIDE_MIXED,
    },
    Class {
        label: "overlay.sidewalk.class.none",
        tests: &["[sidewalk=no]", "[sidewalk=none]", "[sidewalk:both=no]"],
        color: SIDE_NO,
    },
    Class {
        label: "overlay.sidewalk.class.separate",
        tests: &["[sidewalk=separate]", "[sidewalk:both=separate]"],
        color: SIDE_SEPARATE,
    },
    Class {
        label: "overlay.sidewalk.class.both",
        tests: &["[sidewalk=both]", "[sidewalk=yes]", "[sidewalk:both=yes]"],
        color: SIDE_YES,
    },
];

/// `way[highway=X]` for each value. Service roads leave out driveways,
/// parking aisles and drive-throughs: many, short, and rarely surveyed.
fn highway_selectors(values: &[&str]) -> Vec<String> {
    values
        .iter()
        .map(|v| match *v {
            "service" => "way[highway=service][service!=driveway]\
                          [service!=parking_aisle][service!=drive-through]"
                .to_string(),
            v => format!("way[highway={v}]"),
        })
        .collect()
}

/// Every overlay, in menu order.
pub fn all() -> &'static [Overlay] {
    static ALL: OnceLock<Vec<Overlay>> = OnceLock::new();
    ALL.get_or_init(|| {
        vec![
            Overlay {
                id: "lit",
                name: "overlay.lit.name",
                applies: highway_selectors(WAYS_TO_TRAVEL),
                missing: ("overlay.class.missing", MISSING),
                classes: LIT_CLASSES,
                editor: Editor::Choices(LIT_CHOICES),
            },
            Overlay {
                id: "sidewalks",
                name: "overlay.sidewalk.name",
                applies: highway_selectors(ROADS_WITH_SIDEWALKS),
                missing: ("overlay.class.missing", MISSING),
                classes: SIDEWALK_CLASSES,
                editor: Editor::Sides { key: "sidewalk" },
            },
            Overlay {
                id: "surface",
                name: "overlay.surface.name",
                applies: highway_selectors(WAYS_TO_TRAVEL),
                missing: ("overlay.class.missing", MISSING),
                classes: SURFACE_CLASSES,
                editor: Editor::Choices(SURFACE_CHOICES),
            },
        ]
    })
}

pub fn by_id(id: &str) -> Option<&'static Overlay> {
    all().iter().find(|o| o.id == id)
}

impl Overlay {
    fn matcher(&self) -> &FeatureMatcher {
        // One matcher per overlay, built on first use.
        static MATCHERS: OnceLock<Vec<FeatureMatcher>> = OnceLock::new();
        let matchers = MATCHERS.get_or_init(|| {
            all()
                .iter()
                .map(|o| {
                    FeatureMatcher::parse(&o.applies.join(", "))
                        .expect("built-in overlay selectors parse")
                })
                .collect()
        });
        let idx = all()
            .iter()
            .position(|o| std::ptr::eq(o, self))
            .expect("an overlay from all()");
        &matchers[idx]
    }

    /// Whether the overlay asks about a way with `tags`.
    pub fn applies_to_way(&self, tags: &Tags, closed: bool) -> bool {
        self.matcher().matches_way(tags, closed)
    }

    /// Whether the overlay asks about a node with `tags`.
    pub fn applies_to_node(&self, tags: &Tags) -> bool {
        self.matcher().matches_node(tags)
    }

    /// The legend: the missing colour first, then each class.
    pub fn legend(&self) -> Vec<(&'static str, u32)> {
        std::iter::once(self.missing)
            .chain(self.classes.iter().map(|c| (c.label, c.color)))
            .collect()
    }
}

/// `way[highway=residential]` with `[lit=yes]` appended, for each pair.
fn cross(applies: &[String], tests: &[&str]) -> String {
    applies
        .iter()
        .flat_map(|a| tests.iter().map(move |t| format!("{a}{t}")))
        .collect::<Vec<_>>()
        .join(",\n")
}

/// The overlay's applies selectors with a zoom range added to the type.
fn zoomed(applies: &[String], zoom: &str) -> Vec<String> {
    applies
        .iter()
        .map(|a| match a.strip_prefix("way") {
            Some(rest) => format!("way|{zoom}{rest}"),
            None => a.clone(),
        })
        .collect()
}

/// The MapCSS drawing `overlay`: the faint base, then every relevant feature
/// thick in the missing colour, then each class's colour over it.
pub fn stylesheet_source(overlay: &Overlay) -> String {
    let mut src = String::from(BASE);
    let all = overlay.applies.join(",\n");
    src.push_str(&format!(
        "\n/* {} */\n{all}\n  {{ color: #{:06x}; width: 3; z-index: 20; \
         casing-width: 1; casing-color: #000000; }}\n",
        overlay.id, overlay.missing.1
    ));
    src.push_str(&format!(
        "{}\n  {{ width: 4; }}\n",
        zoomed(&overlay.applies, "z17-").join(",\n")
    ));
    for class in overlay.classes {
        src.push_str(&format!(
            "{}\n  {{ color: #{:06x}; }}\n",
            cross(&overlay.applies, class.tests),
            class.color
        ));
    }
    src
}

static ACTIVE: RwLock<Option<(&'static Overlay, Arc<Stylesheet>)>> = RwLock::new(None);

/// The overlay that is on, if any.
pub fn active() -> Option<&'static Overlay> {
    ACTIVE
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|(o, _)| *o)
}

/// The stylesheet the map is drawn with while an overlay is on.
pub fn active_stylesheet() -> Option<Arc<Stylesheet>> {
    ACTIVE
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|(_, s)| s.clone())
}

/// Turn the overlay `id` on (`None`, or an unknown id: off). Layers are not
/// restyled here: the app does that next (`apply_map_style`).
pub fn set_active(id: Option<&str>) {
    let next = id.and_then(by_id).map(|o| {
        let sheet =
            Stylesheet::parse(&stylesheet_source(o)).expect("built-in overlay stylesheets parse");
        (o, Arc::new(sheet))
    });
    *ACTIVE.write().unwrap_or_else(|e| e.into_inner()) = next;
}

/// One side's answer in a [`Editor::Sides`] overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Yes,
    No,
    Separate,
    Unknown,
}

impl Side {
    /// The order the popup lists them (and their number keys).
    pub const ALL: [Side; 4] = [Side::Yes, Side::No, Side::Separate, Side::Unknown];

    fn from_value(v: &str) -> Side {
        match v {
            "yes" => Side::Yes,
            "no" | "none" => Side::No,
            "separate" => Side::Separate,
            _ => Side::Unknown,
        }
    }

    fn value(self) -> Option<&'static str> {
        match self {
            Side::Yes => Some("yes"),
            Side::No => Some("no"),
            Side::Separate => Some("separate"),
            Side::Unknown => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Side::Yes => "overlay.side.yes",
            Side::No => "overlay.side.no",
            Side::Separate => "overlay.side.separate",
            Side::Unknown => "overlay.side.unknown",
        }
    }

    pub fn color(self) -> u32 {
        match self {
            Side::Yes => SIDE_YES,
            Side::No => SIDE_NO,
            Side::Separate => SIDE_SEPARATE,
            Side::Unknown => MISSING,
        }
    }
}

/// The left and right answers (relative to the way's direction).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sides {
    pub left: Side,
    pub right: Side,
}

/// Read `<key>=*`, then `<key>:both`, `<key>:left` and `<key>:right`, the
/// more specific ones overriding.
pub fn read_sides(tags: &Tags, key: &str) -> Sides {
    let mut sides = match tags.get(key) {
        Some("both" | "yes") => (Side::Yes, Side::Yes),
        Some("left") => (Side::Yes, Side::No),
        Some("right") => (Side::No, Side::Yes),
        Some("no" | "none") => (Side::No, Side::No),
        Some("separate") => (Side::Separate, Side::Separate),
        _ => (Side::Unknown, Side::Unknown),
    };
    if let Some(v) = tags.get(&format!("{key}:both")) {
        let s = Side::from_value(v);
        sides = (s, s);
    }
    if let Some(v) = tags.get(&format!("{key}:left")) {
        sides.0 = Side::from_value(v);
    }
    if let Some(v) = tags.get(&format!("{key}:right")) {
        sides.1 = Side::from_value(v);
    }
    Sides {
        left: sides.0,
        right: sides.1,
    }
}

/// The tag writes that record `sides` in the shortest usual form
/// (`sidewalk=both|no|separate|left|right`, else `sidewalk:left` and
/// `sidewalk:right`), removing the other spellings. `None` removes a key.
pub fn sides_tag_values(key: &str, sides: Sides) -> Vec<(String, Option<String>)> {
    let main = match (sides.left, sides.right) {
        (Side::Yes, Side::Yes) => Some("both"),
        (Side::No, Side::No) => Some("no"),
        (Side::Separate, Side::Separate) => Some("separate"),
        (Side::Yes, Side::No) => Some("left"),
        (Side::No, Side::Yes) => Some("right"),
        _ => None,
    };
    let (left, right) = if main.is_some() {
        (None, None)
    } else {
        (sides.left.value(), sides.right.value())
    };
    vec![
        (key.to_string(), main.map(str::to_string)),
        (format!("{key}:both"), None),
        (format!("{key}:left"), left.map(str::to_string)),
        (format!("{key}:right"), right.map(str::to_string)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(pairs: &[(&str, &str)]) -> Tags {
        pairs.iter().copied().collect()
    }

    #[test]
    fn every_overlay_stylesheet_parses() {
        for o in all() {
            Stylesheet::parse(&stylesheet_source(o)).unwrap_or_else(|e| panic!("{}: {e:?}", o.id));
        }
    }

    #[test]
    fn overlays_apply_only_to_their_features() {
        let lit = by_id("lit").unwrap();
        assert!(lit.applies_to_way(&tags(&[("highway", "residential")]), false));
        assert!(lit.applies_to_way(&tags(&[("highway", "footway")]), false));
        assert!(!lit.applies_to_way(&tags(&[("building", "yes")]), true));
        assert!(lit.applies_to_way(&tags(&[("highway", "service")]), false));
        assert!(!lit.applies_to_way(
            &tags(&[("highway", "service"), ("service", "parking_aisle")]),
            false
        ));
        let sidewalks = by_id("sidewalks").unwrap();
        assert!(sidewalks.applies_to_way(&tags(&[("highway", "residential")]), false));
        assert!(!sidewalks.applies_to_way(&tags(&[("highway", "footway")]), false));
    }

    #[test]
    fn the_overlay_colours_a_way_by_its_answer() {
        let sheet = Stylesheet::parse(&stylesheet_source(by_id("lit").unwrap())).unwrap();
        let colour = |t: &[(&str, &str)]| sheet.way_style(&tags(t), false, 18.0).color;
        let missing = colour(&[("highway", "residential")]);
        let lit = colour(&[("highway", "residential"), ("lit", "yes")]);
        let unlit = colour(&[("highway", "residential"), ("lit", "no")]);
        let odd = colour(&[("highway", "residential"), ("lit", "sometimes")]);
        assert_ne!(missing, lit);
        assert_ne!(lit, unlit);
        assert_ne!(odd, missing);
        assert_ne!(odd, lit);
        // Not asked about: drawn faint, not in an overlay colour.
        let building = colour(&[("building", "yes")]);
        assert_ne!(building, missing);
    }

    #[test]
    fn sides_read_every_spelling() {
        let read = |t: &[(&str, &str)]| read_sides(&tags(t), "sidewalk");
        let s = |left, right| Sides { left, right };
        assert_eq!(read(&[]), s(Side::Unknown, Side::Unknown));
        assert_eq!(read(&[("sidewalk", "both")]), s(Side::Yes, Side::Yes));
        assert_eq!(read(&[("sidewalk", "left")]), s(Side::Yes, Side::No));
        assert_eq!(read(&[("sidewalk", "none")]), s(Side::No, Side::No));
        assert_eq!(
            read(&[("sidewalk:both", "separate")]),
            s(Side::Separate, Side::Separate)
        );
        assert_eq!(
            read(&[("sidewalk", "both"), ("sidewalk:right", "no")]),
            s(Side::Yes, Side::No)
        );
        assert_eq!(
            read(&[("sidewalk:left", "yes")]),
            s(Side::Yes, Side::Unknown)
        );
    }

    #[test]
    fn sides_are_written_in_the_shortest_form() {
        let write = |left, right| {
            let mut t = tags(&[("sidewalk:both", "no"), ("highway", "residential")]);
            for (k, v) in sides_tag_values("sidewalk", Sides { left, right }) {
                match v {
                    Some(v) => {
                        t.insert(k, v);
                    }
                    None => {
                        t.remove(&k);
                    }
                }
            }
            t.remove("highway");
            t.into_sorted_vec()
        };
        let pairs = |p: &[(&str, &str)]| -> Vec<(String, String)> {
            p.iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        assert_eq!(write(Side::Yes, Side::Yes), pairs(&[("sidewalk", "both")]));
        assert_eq!(write(Side::No, Side::Yes), pairs(&[("sidewalk", "right")]));
        assert_eq!(
            write(Side::Separate, Side::No),
            pairs(&[("sidewalk:left", "separate"), ("sidewalk:right", "no")])
        );
        assert_eq!(
            write(Side::Yes, Side::Unknown),
            pairs(&[("sidewalk:left", "yes")])
        );
        assert_eq!(write(Side::Unknown, Side::Unknown), pairs(&[]));
    }

    #[test]
    fn written_sides_read_back_the_same() {
        for left in Side::ALL {
            for right in Side::ALL {
                let mut t = Tags::new();
                for (k, v) in sides_tag_values("sidewalk", Sides { left, right }) {
                    if let Some(v) = v {
                        t.insert(k, v);
                    }
                }
                assert_eq!(read_sides(&t, "sidewalk"), Sides { left, right });
            }
        }
    }

    #[test]
    fn a_choice_is_current_when_its_tags_are_there() {
        let yes = &LIT_CHOICES[0];
        let unknown = &LIT_CHOICES[3];
        assert!(yes.is_current(&tags(&[("lit", "yes")])));
        assert!(!yes.is_current(&tags(&[("lit", "no")])));
        assert!(unknown.is_current(&tags(&[("highway", "residential")])));
    }
}
