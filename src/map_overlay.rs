//! Map overlays, after StreetComplete's: a lens that asks one question of
//! every feature it applies to (is this street lit? does this road have
//! sidewalks?), colours each feature by its answer, with features that have
//! no answer yet loudest, and lets the answer be set from a small popup at
//! the click.
//!
//! An overlay is data:
//! - `applies`: MapCSS selectors for the features it asks about. Others are
//!   drawn faintly and are not selectable while it is on;
//! - its colouring: either named classes (tag tests and a colour each, later
//!   classes winning) or one key whose values are coloured automatically,
//!   from a hash of the value (as in StreetComplete Expert Edition's custom
//!   overlays); either way a feature with no answer is drawn in the
//!   "missing" colour;
//! - its editor: what the popup offers. A list of choices, each a set of tag
//!   writes (written out, or taken from an iD field's options), a left/right
//!   pair (sidewalks), or the feature's tags with a button into the tag
//!   editor.
//!
//! The built-in overlays are defined here; more are loaded from TOML files
//! (see [`custom_dir`] and [`parse_custom`]).
//!
//! Drawing is a generated MapCSS stylesheet ([`stylesheet_source`]): the
//! faint `overlay_base.mapcss` with the overlay's rules appended. While an
//! overlay is on, [`crate::style::custom::active_stylesheet`] returns it. A
//! key-coloured overlay needs the values in the data to write its rules: the
//! app hands them over with [`set_active_values`].

use crate::style::mapcss::{FeatureMatcher, Stylesheet};
use crate::tags::Tags;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

const BASE: &str = include_str!("../assets/overlay_base.mapcss");

/// A label: a locale key (built-in overlays) or the text itself (overlays
/// from files).
#[derive(Debug, Clone, PartialEq)]
pub enum Text {
    Key(&'static str),
    Plain(String),
}

impl Text {
    pub fn get(&self) -> String {
        match self {
            Text::Key(k) => crate::tr!(k).to_string(),
            Text::Plain(s) => s.clone(),
        }
    }
}

/// A group of answers drawn in one colour: one of the legend's rows.
#[derive(Debug)]
pub struct Class {
    pub label: Text,
    /// MapCSS tag tests (`[lit=yes]`); a feature passing any of them is in
    /// the class.
    pub tests: Vec<String>,
    pub color: u32,
    matcher: FeatureMatcher,
}

impl Class {
    fn new(label: Text, tests: Vec<String>, color: u32) -> Result<Self, String> {
        let selectors = tests
            .iter()
            .flat_map(|t| [format!("node{t}"), format!("way{t}")])
            .collect::<Vec<_>>()
            .join(", ");
        let matcher = FeatureMatcher::parse(&selectors)
            .map_err(|e| format!("{}: {}", tests.join(", "), e.message))?;
        Ok(Self {
            label,
            tests,
            color,
            matcher,
        })
    }

    fn matches(&self, tags: &Tags) -> bool {
        self.matcher.matches_node(tags) || self.matcher.matches_way(tags, false)
    }
}

/// How an overlay colours the features it applies to.
#[derive(Debug)]
pub enum Coloring {
    /// Named classes; a feature in none is drawn in `missing` (or faintly,
    /// with `None`).
    Classes {
        missing: Option<(Text, u32)>,
        classes: Vec<Class>,
    },
    /// Every value of `key` gets its own colour, from a hash of the value;
    /// a feature without the key is drawn red when `highlight_missing`.
    ByKey {
        key: String,
        highlight_missing: bool,
    },
}

/// One answer the popup offers: the tags it writes (`None` removes a key).
#[derive(Debug, Clone)]
pub struct Choice {
    pub label: Text,
    pub tags: Vec<(String, Option<String>)>,
    pub color: u32,
}

impl Choice {
    /// Whether `tags` already hold this answer.
    pub fn is_current(&self, tags: &Tags) -> bool {
        self.tags.iter().all(|(k, v)| tags.get(k) == v.as_deref())
    }
}

#[derive(Debug)]
pub enum Editor {
    /// Pick one; keys 1–9 in order.
    Choices(Vec<Choice>),
    /// A value for each side of the way (`<key>:left` / `<key>:right`,
    /// written in the shortest form); keys 1–4 for the left, 5–8 for the right.
    Sides { key: String },
    /// Show the feature's tags (those of `key`, when set) and offer the tag
    /// editor, opened on `key`.
    Tags { key: Option<String> },
}

#[derive(Debug)]
pub struct Overlay {
    /// Stable id: the `SetOverlay` action's argument. Overlays from files
    /// are `file:<file stem>`.
    pub id: String,
    pub name: Text,
    pub applies: Vec<String>,
    pub coloring: Coloring,
    pub editor: Editor,
    /// The file it was loaded from (`None` for a built-in overlay).
    pub source: Option<PathBuf>,
    matcher: FeatureMatcher,
}

impl Overlay {
    fn new(
        id: String,
        name: Text,
        applies: Vec<String>,
        coloring: Coloring,
        editor: Editor,
        source: Option<PathBuf>,
    ) -> Result<Self, String> {
        let matcher = FeatureMatcher::parse(&applies.join(", ")).map_err(|e| e.message)?;
        Ok(Self {
            id,
            name,
            applies,
            coloring,
            editor,
            source,
            matcher,
        })
    }

    /// Whether the overlay asks about a way with `tags`.
    pub fn applies_to_way(&self, tags: &Tags, closed: bool) -> bool {
        self.matcher.matches_way(tags, closed)
    }

    /// Whether the overlay asks about a node with `tags`.
    pub fn applies_to_node(&self, tags: &Tags) -> bool {
        self.matcher.matches_node(tags)
    }

    /// The colour a feature with `tags` is drawn in, as far as the overlay
    /// decides it (`None`: drawn faintly).
    pub fn color_of(&self, tags: &Tags) -> Option<u32> {
        match &self.coloring {
            Coloring::Classes { missing, classes } => classes
                .iter()
                .rev()
                .find(|c| c.matches(tags))
                .map(|c| c.color)
                .or(missing.as_ref().map(|m| m.1)),
            Coloring::ByKey {
                key,
                highlight_missing,
            } => match tags.get(key) {
                Some(v) => Some(value_color(v)),
                None => highlight_missing.then_some(MISSING),
            },
        }
    }

    /// The legend rows: the missing colour first, then each class, or each
    /// of `values` for a key-coloured overlay.
    pub fn legend(&self, values: &[String]) -> Vec<(String, u32)> {
        match &self.coloring {
            Coloring::Classes { missing, classes } => missing
                .iter()
                .map(|(t, c)| (t.get(), *c))
                .chain(classes.iter().map(|c| (c.label.get(), c.color)))
                .collect(),
            Coloring::ByKey {
                key,
                highlight_missing,
            } => {
                let mut rows = Vec::new();
                if *highlight_missing {
                    rows.push((
                        crate::tr!("overlay.class.no_key", key = key).to_string(),
                        MISSING,
                    ));
                }
                rows.extend(values.iter().map(|v| (v.clone(), value_color(v))));
                if values.len() >= MAX_VALUES {
                    rows.push((crate::tr!("overlay.class.other_value").to_string(), OTHER));
                }
                rows
            }
        }
    }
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

pub const MISSING: u32 = 0xff3b30;
const OTHER: u32 = 0x8e8e93;
const PAVED: u32 = 0x64d2ff;
const UNPAVED: u32 = 0xc69c6d;
const SIDE_YES: u32 = 0x30d158;
const SIDE_NO: u32 = 0x8e8e93;
const SIDE_SEPARATE: u32 = 0xbf5af2;
const SIDE_MIXED: u32 = 0xff9f0a;

/// The most values a key-coloured overlay gives their own colour (the most
/// common ones); the rest are drawn as "other value".
pub const MAX_VALUES: usize = 24;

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

fn class(label: &'static str, tests: &[&str], color: u32) -> Class {
    Class::new(
        Text::Key(label),
        tests.iter().map(|t| t.to_string()).collect(),
        color,
    )
    .expect("built-in overlay classes parse")
}

fn choice(label: &'static str, key: &str, value: Option<&str>, color: u32) -> Choice {
    Choice {
        label: Text::Key(label),
        tags: vec![(key.to_string(), value.map(str::to_string))],
        color,
    }
}

fn built_ins() -> Vec<Overlay> {
    let lit = Overlay::new(
        "lit".into(),
        Text::Key("overlay.lit.name"),
        highway_selectors(WAYS_TO_TRAVEL),
        Coloring::Classes {
            missing: Some((Text::Key("overlay.class.missing"), MISSING)),
            classes: vec![
                class("overlay.class.other_value", &["[lit]"], OTHER),
                class(
                    "overlay.lit.class.lit",
                    &[
                        "[lit=yes]",
                        "[lit=24/7]",
                        "[lit=automatic]",
                        "[lit=sunset-sunrise]",
                        "[lit=dusk-dawn]",
                    ],
                    0xffd60a,
                ),
                class(
                    "overlay.lit.class.unlit",
                    &["[lit=no]", "[lit=disused]"],
                    0x5e7ce2,
                ),
            ],
        },
        Editor::Choices(vec![
            choice("overlay.lit.choice.yes", "lit", Some("yes"), 0xffd60a),
            choice("overlay.lit.choice.no", "lit", Some("no"), 0x5e7ce2),
            choice(
                "overlay.lit.choice.automatic",
                "lit",
                Some("automatic"),
                0xffd60a,
            ),
            choice("overlay.choice.unknown", "lit", None, MISSING),
        ]),
        None,
    );
    let sidewalks = Overlay::new(
        "sidewalks".into(),
        Text::Key("overlay.sidewalk.name"),
        highway_selectors(ROADS_WITH_SIDEWALKS),
        Coloring::Classes {
            missing: Some((Text::Key("overlay.class.missing"), MISSING)),
            classes: vec![
                class(
                    "overlay.sidewalk.class.mixed",
                    &[
                        "[sidewalk=left]",
                        "[sidewalk=right]",
                        "[sidewalk:left]",
                        "[sidewalk:right]",
                    ],
                    SIDE_MIXED,
                ),
                class(
                    "overlay.sidewalk.class.none",
                    &["[sidewalk=no]", "[sidewalk=none]", "[sidewalk:both=no]"],
                    SIDE_NO,
                ),
                class(
                    "overlay.sidewalk.class.separate",
                    &["[sidewalk=separate]", "[sidewalk:both=separate]"],
                    SIDE_SEPARATE,
                ),
                class(
                    "overlay.sidewalk.class.both",
                    &["[sidewalk=both]", "[sidewalk=yes]", "[sidewalk:both=yes]"],
                    SIDE_YES,
                ),
            ],
        },
        Editor::Sides {
            key: "sidewalk".into(),
        },
        None,
    );
    let surface = Overlay::new(
        "surface".into(),
        Text::Key("overlay.surface.name"),
        highway_selectors(WAYS_TO_TRAVEL),
        Coloring::Classes {
            missing: Some((Text::Key("overlay.class.missing"), MISSING)),
            classes: vec![
                class("overlay.class.other_value", &["[surface]"], OTHER),
                class(
                    "overlay.surface.class.paved",
                    &[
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
                    PAVED,
                ),
                class(
                    "overlay.surface.class.unpaved",
                    &[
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
                    UNPAVED,
                ),
            ],
        },
        Editor::Choices(vec![
            choice(
                "overlay.surface.choice.asphalt",
                "surface",
                Some("asphalt"),
                PAVED,
            ),
            choice(
                "overlay.surface.choice.concrete",
                "surface",
                Some("concrete"),
                PAVED,
            ),
            choice(
                "overlay.surface.choice.paving_stones",
                "surface",
                Some("paving_stones"),
                PAVED,
            ),
            choice(
                "overlay.surface.choice.compacted",
                "surface",
                Some("compacted"),
                UNPAVED,
            ),
            choice(
                "overlay.surface.choice.gravel",
                "surface",
                Some("gravel"),
                UNPAVED,
            ),
            choice(
                "overlay.surface.choice.ground",
                "surface",
                Some("ground"),
                UNPAVED,
            ),
            choice(
                "overlay.surface.choice.grass",
                "surface",
                Some("grass"),
                UNPAVED,
            ),
            choice("overlay.choice.unknown", "surface", None, MISSING),
        ]),
        None,
    );
    [lit, sidewalks, surface]
        .into_iter()
        .map(|o| o.expect("built-in overlays parse"))
        .collect()
}

static REGISTRY: RwLock<Option<Vec<Arc<Overlay>>>> = RwLock::new(None);

/// Every overlay, in menu order: the built-in ones, then those from files.
pub fn all() -> Vec<Arc<Overlay>> {
    if let Some(all) = REGISTRY.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
        return all.clone();
    }
    let mut slot = REGISTRY.write().unwrap_or_else(|e| e.into_inner());
    slot.get_or_insert_with(|| built_ins().into_iter().map(Arc::new).collect())
        .clone()
}

pub fn by_id(id: &str) -> Option<Arc<Overlay>> {
    all().into_iter().find(|o| o.id == id)
}

/// Replace the overlays from files with `custom` (the built-in ones stay).
/// The overlay that is on stays on if it is still there; otherwise it is
/// turned off.
pub fn set_custom(custom: Vec<Overlay>) {
    // A file named after a built-in overlay (`lit.toml`) replaces it, keeping
    // its id and place in the menu.
    let mut custom = custom;
    let mut list: Vec<Arc<Overlay>> = Vec::new();
    for built_in in built_ins() {
        match custom
            .iter()
            .position(|o| o.id.strip_prefix("file:") == Some(built_in.id.as_str()))
        {
            Some(i) => {
                let mut replacement = custom.remove(i);
                replacement.id = built_in.id;
                list.push(Arc::new(replacement));
            }
            None => list.push(Arc::new(built_in)),
        }
    }
    list.extend(custom.into_iter().map(Arc::new));
    *REGISTRY.write().unwrap_or_else(|e| e.into_inner()) = Some(list);
    let active = active().map(|o| o.id.clone());
    set_active(active.as_deref());
}

/// A colour for `value`, from a hash of it, so a value has the same colour
/// everywhere, in every session. Hues near red are left out: red means
/// "missing".
pub fn value_color(value: &str) -> u32 {
    // FNV-1a.
    let mut h: u32 = 0x811c_9dc5;
    for b in value.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    let hue = 30.0 + (h % 300) as f32;
    let light = [0.55, 0.65, 0.45][(h / 300 % 3) as usize];
    hsl_to_rgb(hue, 0.75, light)
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> u32 {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = h / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    let to = |v: f32| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u32;
    (to(r) << 16) | (to(g) << 8) | to(b)
}

/// `v` as a quoted MapCSS string.
fn quote(v: &str) -> String {
    format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\""))
}

/// `way[highway=residential]` with `[lit=yes]` appended, for each pair.
fn cross(applies: &[String], tests: &[String]) -> String {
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
        .map(|a| {
            for kind in ["node", "way", "area"] {
                if let Some(rest) = a.strip_prefix(kind) {
                    return format!("{kind}|{zoom}{rest}");
                }
            }
            a.clone()
        })
        .collect()
}

/// The MapCSS drawing `overlay`: the faint base, then every feature it
/// applies to thick in the missing colour (or faint, when missing values
/// are not highlighted), then each class's or value's colour over it.
/// `values` are the values a key-coloured overlay gives their own colour.
pub fn stylesheet_source(overlay: &Overlay, values: &[String]) -> String {
    let mut src = String::from(BASE);
    let all = overlay.applies.join(",\n");
    let missing = match &overlay.coloring {
        Coloring::Classes { missing, .. } => missing.as_ref().map(|m| m.1),
        Coloring::ByKey {
            highlight_missing, ..
        } => highlight_missing.then_some(MISSING),
    };
    let missing = match missing {
        Some(c) => format!("#{c:06x}"),
        None => "rgba(220,220,220,0.6)".to_string(),
    };
    src.push_str(&format!(
        "\n/* {} */\n{all}\n  {{ color: {missing}; width: 3; z-index: 20; \
         casing-width: 1; casing-color: #000000; symbol-size: 9; \
         fill-color: {missing}; fill-opacity: 0.3; }}\n",
        overlay.id
    ));
    src.push_str(&format!(
        "{}\n  {{ width: 4; }}\n",
        zoomed(&overlay.applies, "z17-").join(",\n")
    ));
    let mut rule = |tests: &[String], color: u32| {
        src.push_str(&format!(
            "{}\n  {{ color: #{color:06x}; fill-color: #{color:06x}; }}\n",
            cross(&overlay.applies, tests)
        ));
    };
    match &overlay.coloring {
        Coloring::Classes { classes, .. } => {
            for class in classes {
                rule(&class.tests, class.color);
            }
        }
        Coloring::ByKey { key, .. } => {
            rule(&[format!("[{key}]")], OTHER);
            for v in values {
                rule(&[format!("[{key}={}]", quote(v))], value_color(v));
            }
        }
    }
    src
}

struct Active {
    overlay: Arc<Overlay>,
    sheet: Arc<Stylesheet>,
    values: Vec<String>,
}

static ACTIVE: RwLock<Option<Active>> = RwLock::new(None);

/// The overlay that is on, if any.
pub fn active() -> Option<Arc<Overlay>> {
    ACTIVE
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|a| a.overlay.clone())
}

/// The stylesheet the map is drawn with while an overlay is on.
pub fn active_stylesheet() -> Option<Arc<Stylesheet>> {
    ACTIVE
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|a| a.sheet.clone())
}

/// The values a key-coloured overlay that is on gives their own colour.
pub fn active_values() -> Vec<String> {
    ACTIVE
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|a| a.values.clone())
        .unwrap_or_default()
}

fn build_sheet(overlay: &Overlay, values: &[String]) -> Arc<Stylesheet> {
    let src = stylesheet_source(overlay, values);
    Arc::new(Stylesheet::parse(&src).unwrap_or_else(|e| {
        // Overlay files are checked when loaded, so this is a value the
        // generator failed to quote. Draw the faint base rather than nothing.
        eprintln!("overlay {}: stylesheet does not parse: {e:?}", overlay.id);
        Stylesheet::parse(BASE).expect("overlay base parses")
    }))
}

/// Turn the overlay `id` on (`None`, or an unknown id: off). Layers are not
/// restyled here: the app does that next (`apply_map_style`), and hands a
/// key-coloured overlay its values with [`set_active_values`].
pub fn set_active(id: Option<&str>) {
    let next = id.and_then(by_id).map(|overlay| Active {
        sheet: build_sheet(&overlay, &[]),
        overlay,
        values: Vec::new(),
    });
    *ACTIVE.write().unwrap_or_else(|e| e.into_inner()) = next;
}

/// Give the key-coloured overlay that is on the values to colour (the most
/// common first, at most [`MAX_VALUES`]). Returns whether the stylesheet
/// changed, so the layers need restyling.
pub fn set_active_values(mut values: Vec<String>) -> bool {
    values.truncate(MAX_VALUES);
    let mut slot = ACTIVE.write().unwrap_or_else(|e| e.into_inner());
    let Some(active) = slot.as_mut() else {
        return false;
    };
    if !matches!(active.overlay.coloring, Coloring::ByKey { .. }) || active.values == values {
        return false;
    }
    active.sheet = build_sheet(&active.overlay, &values);
    active.values = values;
    true
}

/// The values of the overlay's key on the features it applies to, most
/// common first (ties alphabetical); empty for an overlay coloured by
/// classes. `features` yields each feature's tags, whether it is a way, and
/// whether that way is closed.
pub fn count_values<'a>(
    overlay: &Overlay,
    features: impl Iterator<Item = (&'a Tags, bool, bool)>,
) -> Vec<String> {
    let Coloring::ByKey { key, .. } = &overlay.coloring else {
        return Vec::new();
    };
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for (tags, is_way, closed) in features {
        let Some(v) = tags.get(key) else { continue };
        let applies = if is_way {
            overlay.applies_to_way(tags, closed)
        } else {
            overlay.applies_to_node(tags)
        };
        if applies {
            *counts.entry(v).or_default() += 1;
        }
    }
    let mut values: Vec<(&str, usize)> = counts.into_iter().collect();
    values.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    values.into_iter().map(|(v, _)| v.to_string()).collect()
}

// ---- Overlays from files ----

/// `<config>/osm-gpui/overlays`, or `OSM_GPUI_OVERLAYS_DIR` when set
/// (scripts and tests point it at a scratch folder).
pub fn custom_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("OSM_GPUI_OVERLAYS_DIR") {
        return Some(PathBuf::from(dir));
    }
    Some(dirs::config_dir()?.join("osm-gpui").join("overlays"))
}

/// One string or a list of them.
#[derive(Debug, serde::Deserialize)]
#[serde(untagged)]
enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

impl OneOrMany {
    fn into_vec(self) -> Vec<String> {
        match self {
            OneOrMany::One(s) => vec![s],
            OneOrMany::Many(v) => v,
        }
    }
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ClassDef {
    label: String,
    /// Tag tests (`[backrest=yes]`), one or a list.
    #[serde(rename = "match")]
    tests: OneOrMany,
    color: String,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ChoiceDef {
    label: String,
    /// Tags to write; an empty value removes the key.
    tags: toml::Table,
    #[serde(default)]
    color: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct OverlayDef {
    name: String,
    /// MapCSS selectors, one string (comma separated) or a list.
    applies: OneOrMany,
    #[serde(default)]
    color_key: Option<String>,
    #[serde(default)]
    highlight_missing: Option<bool>,
    #[serde(default, rename = "class")]
    classes: Vec<ClassDef>,
    #[serde(default)]
    field: Option<String>,
    #[serde(default, rename = "choice")]
    choices: Vec<ChoiceDef>,
    #[serde(default)]
    sides: Option<String>,
    #[serde(default)]
    edit_key: Option<String>,
}

fn parse_color(s: &str) -> Result<u32, String> {
    let hex = s.trim().strip_prefix('#').unwrap_or(s.trim());
    let full = match hex.len() {
        3 => hex.chars().flat_map(|c| [c, c]).collect(),
        6 => hex.to_string(),
        _ => return Err(format!("colour \"{s}\" is not #rgb or #rrggbb")),
    };
    u32::from_str_radix(&full, 16).map_err(|_| format!("colour \"{s}\" is not #rgb or #rrggbb"))
}

/// A key or value as the overlay file gives it: a string, or a bool/number
/// written without quotes.
fn toml_scalar(v: &toml::Value) -> Result<String, String> {
    match v {
        toml::Value::String(s) => Ok(s.clone()),
        toml::Value::Boolean(b) => Ok(if *b { "yes" } else { "no" }.into()),
        toml::Value::Integer(i) => Ok(i.to_string()),
        toml::Value::Float(f) => Ok(f.to_string()),
        other => Err(format!("tag value {other} is not text")),
    }
}

/// Answer buttons from the iD field `id`: one per option (yes/no for a
/// checkbox field), then "Unknown", which removes the key.
fn field_choices(id: &str, color: &dyn Fn(&str, &str) -> u32) -> Result<Vec<Choice>, String> {
    use crate::fields::FieldType;
    let field = crate::fields::field_index()
        .get(id)
        .ok_or_else(|| format!("no iD field \"{id}\""))?;
    if field.key.is_empty() {
        return Err(format!("iD field \"{id}\" has no single key"));
    }
    let key = field.key.clone();
    let translations = crate::preset_translations::active();
    let label = |value: &str, english: &str| {
        let strings_id = if field.strings_id.is_empty() {
            &field.id
        } else {
            &field.strings_id
        };
        translations
            .and_then(|t| t.option_label(strings_id, value))
            .map(str::to_string)
            .unwrap_or_else(|| {
                if english.is_empty() {
                    value.to_string()
                } else {
                    english.to_string()
                }
            })
    };
    let mut options: Vec<(String, String)> = field
        .options
        .iter()
        .map(|o| (o.value.clone(), label(&o.value, &o.label)))
        .collect();
    if options.is_empty()
        && matches!(
            field.field_type,
            FieldType::Check | FieldType::DefaultCheck | FieldType::OnewayCheck
        )
    {
        options = vec![
            ("yes".into(), crate::tr!("overlay.choice.yes").to_string()),
            ("no".into(), crate::tr!("overlay.choice.no").to_string()),
        ];
    }
    if options.is_empty() {
        return Err(format!(
            "iD field \"{id}\" has no options to offer as answers; use [[choice]] instead"
        ));
    }
    let mut choices: Vec<Choice> = options
        .into_iter()
        .take(8)
        .map(|(value, text)| Choice {
            color: color(&key, &value),
            label: Text::Plain(text),
            tags: vec![(key.clone(), Some(value))],
        })
        .collect();
    choices.push(Choice {
        label: Text::Key("overlay.choice.unknown"),
        tags: vec![(key, None)],
        color: MISSING,
    });
    Ok(choices)
}

/// Parse the overlay file `text` (the TOML format in `docs/overlays.md`),
/// whose id is `id`.
pub fn parse_custom(id: &str, text: &str, source: Option<&Path>) -> Result<Overlay, String> {
    let def: OverlayDef = toml::from_str(text).map_err(|e| {
        let line = e
            .span()
            .map(|s| text[..s.start.min(text.len())].matches('\n').count() + 1);
        match line {
            Some(line) => format!("line {line}: {}", e.message()),
            None => e.message().to_string(),
        }
    })?;
    // One selector per entry: class and value tests are appended to each.
    let applies: Vec<String> = def
        .applies
        .into_vec()
        .iter()
        .flat_map(|s| split_selectors(s))
        .collect();
    if applies.is_empty() {
        return Err("applies is empty".into());
    }
    let coloring = match (def.color_key, def.classes.is_empty()) {
        (Some(_), false) => return Err("use color_key or [[class]], not both".into()),
        (Some(key), true) => Coloring::ByKey {
            key,
            highlight_missing: def.highlight_missing.unwrap_or(true),
        },
        (None, _) => {
            let classes = def
                .classes
                .into_iter()
                .map(|c| {
                    Class::new(
                        Text::Plain(c.label),
                        c.tests.into_vec(),
                        parse_color(&c.color)?,
                    )
                })
                .collect::<Result<Vec<_>, _>>()?;
            // With no classes, every feature it applies to is "missing":
            // drawn in one colour, which then means "matches".
            let missing = if classes.is_empty() {
                Some((Text::Key("overlay.class.matches"), 0x64d2ff))
            } else if def.highlight_missing.unwrap_or(true) {
                Some((Text::Key("overlay.class.missing"), MISSING))
            } else {
                None
            };
            Coloring::Classes { missing, classes }
        }
    };
    // A probe overlay with the colouring alone, to colour the answer buttons
    // like the features they produce.
    let color_of = |coloring: &Coloring, key: &str, value: &str| -> u32 {
        let tags: Tags = [(key, value)].into();
        match coloring {
            Coloring::ByKey { .. } => value_color(value),
            Coloring::Classes { classes, .. } => classes
                .iter()
                .rev()
                .find(|c| c.matches(&tags))
                .map_or(OTHER, |c| c.color),
        }
    };
    let editors = usize::from(def.field.is_some())
        + usize::from(!def.choices.is_empty())
        + usize::from(def.sides.is_some());
    if editors > 1 {
        return Err("use only one of field, [[choice]] and sides".into());
    }
    let editor = if let Some(field) = def.field {
        Editor::Choices(field_choices(&field, &|k, v| color_of(&coloring, k, v))?)
    } else if !def.choices.is_empty() {
        let mut choices = Vec::new();
        for c in def.choices {
            let mut tags = Vec::new();
            for (k, v) in &c.tags {
                let v = toml_scalar(v)?;
                tags.push((k.clone(), (!v.is_empty()).then_some(v)));
            }
            let color = match c.color {
                Some(s) => parse_color(&s)?,
                None => match tags.first() {
                    Some((k, Some(v))) => color_of(&coloring, k, v),
                    _ => MISSING,
                },
            };
            choices.push(Choice {
                label: Text::Plain(c.label),
                tags,
                color,
            });
        }
        if choices.len() > 9 {
            return Err("at most 9 choices (keys 1–9)".into());
        }
        Editor::Choices(choices)
    } else if let Some(key) = def.sides {
        Editor::Sides { key }
    } else {
        let key = def.edit_key.or(match &coloring {
            Coloring::ByKey { key, .. } => Some(key.clone()),
            Coloring::Classes { .. } => None,
        });
        Editor::Tags { key }
    };
    let overlay = Overlay::new(
        id.to_string(),
        Text::Plain(def.name),
        applies,
        coloring,
        editor,
        source.map(Path::to_path_buf),
    )
    .map_err(|e| format!("applies: {e}"))?;
    // Check the drawing too, with a value that needs quoting.
    Stylesheet::parse(&stylesheet_source(&overlay, &["a \"b\"".to_string()]))
        .map_err(|e| format!("does not draw: {}", e.message))?;
    Ok(overlay)
}

/// The ids of the built-in overlays, in menu order. A file named
/// `<id>.toml` in the overlays folder replaces the built-in one.
pub fn built_in_ids() -> Vec<String> {
    built_ins().into_iter().map(|o| o.id).collect()
}

/// The built-in overlay `id`, as the app ships it (not any file replacing it).
pub fn built_in(id: &str) -> Option<Overlay> {
    built_ins().into_iter().find(|o| o.id == id)
}

/// `overlay` written as an overlay file (the format in `docs/overlays.md`),
/// named `name`: a built-in one becomes a file the user can change.
pub fn overlay_to_toml(overlay: &Overlay, name: &str) -> String {
    let q = |s: &str| toml::Value::String(s.to_string()).to_string();
    let mut out = format!("name = {}\n", q(name));
    let applies: Vec<String> = overlay.applies.iter().map(|s| q(s)).collect();
    out.push_str(&format!("applies = [\n  {},\n]\n", applies.join(",\n  ")));
    match &overlay.coloring {
        Coloring::ByKey {
            key,
            highlight_missing,
        } => {
            out.push_str(&format!("color_key = {}\n", q(key)));
            if !highlight_missing {
                out.push_str("highlight_missing = false\n");
            }
        }
        Coloring::Classes { missing, .. } if missing.is_none() => {
            out.push_str("highlight_missing = false\n");
        }
        Coloring::Classes { .. } => {}
    }
    match &overlay.editor {
        Editor::Sides { key } => out.push_str(&format!("sides = {}\n", q(key))),
        Editor::Tags { key: Some(key) } => {
            let same = matches!(&overlay.coloring, Coloring::ByKey { key: k, .. } if k == key);
            if !same {
                out.push_str(&format!("edit_key = {}\n", q(key)));
            }
        }
        Editor::Tags { key: None } | Editor::Choices(_) => {}
    }
    if let Coloring::Classes { classes, .. } = &overlay.coloring {
        for c in classes {
            let tests: Vec<String> = c.tests.iter().map(|t| q(t)).collect();
            out.push_str(&format!(
                "\n[[class]]\nlabel = {}\nmatch = [{}]\ncolor = \"#{:06x}\"\n",
                q(&c.label.get()),
                tests.join(", "),
                c.color
            ));
        }
    }
    if let Editor::Choices(choices) = &overlay.editor {
        for c in choices {
            let tags: Vec<String> = c
                .tags
                .iter()
                .map(|(k, v)| format!("{} = {}", q(k), q(v.as_deref().unwrap_or(""))))
                .collect();
            out.push_str(&format!(
                "\n[[choice]]\nlabel = {}\ntags = {{ {} }}\ncolor = \"#{:06x}\"\n",
                q(&c.label.get()),
                tags.join(", "),
                c.color
            ));
        }
    }
    out
}

/// Split MapCSS selectors at their top-level commas and line breaks (not
/// inside `[...]` or quotes, where a regex's commas are), dropping empty ones.
pub fn split_selectors(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            current.push(c);
            if c == '\\' {
                if let Some(n) = chars.next() {
                    current.push(n);
                }
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '[' => depth += 1,
            ']' => depth = depth.saturating_sub(1),
            '"' | '\'' => quote = Some(c),
            ',' | '\n' if depth == 0 => {
                let t = current.trim();
                if !t.is_empty() {
                    out.push(t.to_string());
                }
                current.clear();
                continue;
            }
            _ => {}
        }
        current.push(c);
    }
    let t = current.trim();
    if !t.is_empty() {
        out.push(t.to_string());
    }
    out
}

/// An overlay file in the overlays folder, read for Settings > Overlays:
/// its text, and the overlay or what is wrong with it.
#[derive(Debug)]
pub struct OverlayFile {
    pub path: PathBuf,
    pub text: String,
    pub result: Result<Overlay, String>,
}

impl OverlayFile {
    /// The file's name, e.g. `crossings.toml`.
    pub fn file_name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default()
    }
}

/// Every `*.toml` file in `dir`, in file-name order, read and parsed.
pub fn list_dir(dir: &Path) -> Vec<OverlayFile> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|e| e == "toml"))
                .collect()
        })
        .unwrap_or_default();
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let stem = path
                .file_stem()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let (text, result) = match std::fs::read_to_string(&path) {
                Ok(text) => {
                    let result = parse_custom(&format!("file:{stem}"), &text, Some(&path));
                    (text, result)
                }
                Err(e) => (String::new(), Err(e.to_string())),
            };
            OverlayFile { path, text, result }
        })
        .collect()
}

/// Every `*.toml` file in `dir`, in file-name order: the overlays that
/// loaded, and a message for each that did not.
pub fn load_dir(dir: &Path) -> (Vec<Overlay>, Vec<String>) {
    let mut overlays = Vec::new();
    let mut errors = Vec::new();
    for file in list_dir(dir) {
        let name = file.file_name();
        match file.result {
            Ok(o) => overlays.push(o),
            Err(e) => errors.push(format!("{name}: {e}")),
        }
    }
    (overlays, errors)
}

/// The settings an overlay made in Settings > Overlays' form has: what it
/// applies to, the key it is coloured by, and the iD field its answers come
/// from. Anything more (classes, written-out choices, sides) is edited as
/// TOML.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimpleOverlay {
    pub name: String,
    #[serde(with = "applies_list")]
    pub applies: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(
        default = "yes",
        skip_serializing_if = "is_true",
        rename = "highlight_missing"
    )]
    pub highlight_missing: bool,
}

fn yes() -> bool {
    true
}

fn is_true(b: &bool) -> bool {
    *b
}

/// `applies` read as one string or a list, written as a list.
mod applies_list {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(v: &[String], s: S) -> Result<S::Ok, S::Error> {
        v.serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
        let raw = super::OneOrMany::deserialize(d)?;
        Ok(raw
            .into_vec()
            .iter()
            .flat_map(|s| super::split_selectors(s))
            .collect())
    }
}

impl SimpleOverlay {
    /// The form's settings in `text`, if the file uses nothing else.
    pub fn from_toml(text: &str) -> Option<Self> {
        toml::from_str(text).ok()
    }

    pub fn to_toml(&self) -> String {
        toml::to_string(self).unwrap_or_default()
    }
}

/// A file name for a new overlay called `name` in `dir`: its name in
/// lower case with dashes, numbered if that file exists.
pub fn new_file_path(dir: &Path, name: &str) -> PathBuf {
    let mut slug: String = name
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .collect();
    while slug.contains("--") {
        slug = slug.replace("--", "-");
    }
    let slug = slug.trim_matches('-');
    let slug = if slug.is_empty() { "overlay" } else { slug };
    let mut path = dir.join(format!("{slug}.toml"));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{slug}-{n}.toml"));
        n += 1;
    }
    path
}

/// Check `text` and write it to `path` (making the folder if needed).
/// Nothing is written when it does not parse.
pub fn save_file(path: &Path, text: &str) -> Result<(), String> {
    let stem = path
        .file_stem()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    parse_custom(&format!("file:{stem}"), text, Some(path))?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(path, text).map_err(|e| e.to_string())
}

/// A new overlay's starting point in the TOML editor.
pub const TEMPLATE: &str = r##"name = "New overlay"
applies = ["node[amenity=bench]", "way[amenity=bench]"]

# Colour each value of a key automatically:
color_key = "backrest"
# ...or name the colours yourself (instead of color_key):
# [[class]]
# label = "Has a backrest"
# match = "[backrest=yes]"
# color = "#30d158"

# Answer buttons from an iD field:
field = "backrest"
# ...or written out (instead of field):
# [[choice]]
# label = "Backrest"
# tags = { backrest = "yes" }
"##;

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
    fn built_ins_round_trip_through_toml() {
        for o in built_ins() {
            let text = overlay_to_toml(&o, "copy");
            let back = parse_custom("file:copy", &text, None)
                .unwrap_or_else(|e| panic!("{}: {e}\n{text}", o.id));
            assert_eq!(back.applies, o.applies, "{}", o.id);
            match (&o.coloring, &back.coloring) {
                (Coloring::Classes { classes: a, .. }, Coloring::Classes { classes: b, .. }) => {
                    assert_eq!(a.len(), b.len(), "{}", o.id);
                    for (x, y) in a.iter().zip(b) {
                        assert_eq!((&x.tests, x.color), (&y.tests, y.color), "{}", o.id);
                    }
                }
                _ => panic!("{} should colour by classes", o.id),
            }
            match (&o.editor, &back.editor) {
                (Editor::Choices(a), Editor::Choices(b)) => {
                    assert_eq!(a.len(), b.len(), "{}", o.id);
                    for (x, y) in a.iter().zip(b) {
                        assert_eq!((&x.tags, x.color), (&y.tags, y.color), "{}", o.id);
                    }
                }
                (Editor::Sides { key: a }, Editor::Sides { key: b }) => assert_eq!(a, b),
                _ => panic!("{} editor changed", o.id),
            }
        }
    }

    #[test]
    fn every_built_in_stylesheet_parses() {
        for o in built_ins() {
            Stylesheet::parse(&stylesheet_source(&o, &[]))
                .unwrap_or_else(|e| panic!("{}: {e:?}", o.id));
        }
    }

    #[test]
    fn overlays_apply_only_to_their_features() {
        let all = built_ins();
        let lit = &all[0];
        assert!(lit.applies_to_way(&tags(&[("highway", "residential")]), false));
        assert!(lit.applies_to_way(&tags(&[("highway", "footway")]), false));
        assert!(!lit.applies_to_way(&tags(&[("building", "yes")]), true));
        assert!(lit.applies_to_way(&tags(&[("highway", "service")]), false));
        assert!(!lit.applies_to_way(
            &tags(&[("highway", "service"), ("service", "parking_aisle")]),
            false
        ));
        let sidewalks = &all[1];
        assert!(sidewalks.applies_to_way(&tags(&[("highway", "residential")]), false));
        assert!(!sidewalks.applies_to_way(&tags(&[("highway", "footway")]), false));
    }

    #[test]
    fn the_overlay_colours_a_way_by_its_answer() {
        let lit = &built_ins()[0];
        let sheet = Stylesheet::parse(&stylesheet_source(lit, &[])).unwrap();
        let colour = |t: &[(&str, &str)]| sheet.way_style(&tags(t), false, 18.0).color;
        let missing = colour(&[("highway", "residential")]);
        let yes = colour(&[("highway", "residential"), ("lit", "yes")]);
        let no = colour(&[("highway", "residential"), ("lit", "no")]);
        let odd = colour(&[("highway", "residential"), ("lit", "sometimes")]);
        assert_ne!(missing, yes);
        assert_ne!(yes, no);
        assert_ne!(odd, missing);
        assert_ne!(odd, yes);
        assert_ne!(colour(&[("building", "yes")]), missing);
        // The drawing and `color_of` agree.
        assert_eq!(
            lit.color_of(&tags(&[("highway", "residential"), ("lit", "yes")])),
            Some(0xffd60a)
        );
        assert_eq!(
            lit.color_of(&tags(&[("highway", "residential")])),
            Some(MISSING)
        );
    }

    #[test]
    fn value_colours_are_stable_and_never_red() {
        assert_eq!(value_color("asphalt"), value_color("asphalt"));
        assert_ne!(value_color("asphalt"), value_color("gravel"));
        for v in [
            "yes", "no", "asphalt", "gravel", "a", "b", "c", "wood", "sett",
        ] {
            let c = value_color(v);
            let (r, g, b) = (c >> 16, (c >> 8) & 0xff, c & 0xff);
            assert!(!(r > 200 && g < 90 && b < 90), "{v} is red: {c:06x}");
        }
    }

    #[test]
    fn a_key_coloured_overlay_draws_each_value_in_its_colour() {
        let o = parse_custom(
            "file:benches",
            r#"
                name = "Bench backrests"
                applies = "node[amenity=bench]"
                color_key = "backrest"
            "#,
            None,
        )
        .unwrap();
        let values = vec!["yes".to_string(), "no".to_string(), "a \"b\"".to_string()];
        let sheet = Stylesheet::parse(&stylesheet_source(&o, &values)).unwrap();
        let colour = |t: &[(&str, &str)]| sheet.node_style(&tags(t), 18.0).color;
        assert_eq!(
            colour(&[("amenity", "bench"), ("backrest", "yes")]),
            value_color("yes")
        );
        assert_eq!(
            colour(&[("amenity", "bench"), ("backrest", "a \"b\"")]),
            value_color("a \"b\"")
        );
        assert_eq!(colour(&[("amenity", "bench")]), MISSING);
        assert_eq!(colour(&[("amenity", "bench"), ("backrest", "odd")]), OTHER);
        assert!(matches!(&o.editor, Editor::Tags { key: Some(k) } if k == "backrest"));
    }

    #[test]
    fn values_are_counted_on_the_features_the_overlay_applies_to() {
        let o = parse_custom(
            "file:x",
            "name = \"x\"\napplies = \"node[amenity=bench]\"\ncolor_key = \"backrest\"",
            None,
        )
        .unwrap();
        let features = [
            tags(&[("amenity", "bench"), ("backrest", "no")]),
            tags(&[("amenity", "bench"), ("backrest", "yes")]),
            tags(&[("amenity", "bench"), ("backrest", "yes")]),
            tags(&[("amenity", "cafe"), ("backrest", "maybe")]),
        ];
        let values = count_values(&o, features.iter().map(|t| (t, false, false)));
        assert_eq!(values, vec!["yes".to_string(), "no".to_string()]);
    }

    #[test]
    fn a_file_with_classes_and_choices_loads() {
        let o = parse_custom(
            "file:benches",
            r##"
                name = "Benches"
                applies = ["node[amenity=bench]", "way[amenity=bench]"]

                [[class]]
                label = "Backrest"
                match = "[backrest=yes]"
                color = "#30d158"

                [[class]]
                label = "No backrest"
                match = ["[backrest=no]"]
                color = "#888"

                [[choice]]
                label = "Has a backrest"
                tags = { backrest = "yes" }

                [[choice]]
                label = "Unknown"
                tags = { backrest = "" }
            "##,
            None,
        )
        .unwrap();
        let Editor::Choices(choices) = &o.editor else {
            panic!("choices")
        };
        assert_eq!(choices[0].color, 0x30d158, "coloured like its class");
        assert_eq!(choices[1].tags, vec![("backrest".to_string(), None)]);
        assert_eq!(o.legend(&[]).len(), 3);
        assert_eq!(
            o.color_of(&tags(&[("amenity", "bench"), ("backrest", "no")])),
            Some(0x888888)
        );
    }

    #[test]
    fn an_id_field_gives_the_answer_buttons() {
        let o = parse_custom(
            "file:lit",
            "name = \"Lit\"\napplies = \"way[highway]\"\ncolor_key = \"lit\"\nfield = \"lit\"",
            None,
        )
        .unwrap();
        let Editor::Choices(choices) = &o.editor else {
            panic!("choices")
        };
        assert!(choices
            .iter()
            .any(|c| c.tags == vec![("lit".to_string(), Some("yes".to_string()))]));
        assert_eq!(
            choices.last().unwrap().tags,
            vec![("lit".to_string(), None)]
        );
        let surface = parse_custom(
            "file:s",
            "name = \"S\"\napplies = \"way[highway]\"\ncolor_key = \"surface\"\nfield = \"surface\"",
            None,
        )
        .unwrap();
        let Editor::Choices(choices) = &surface.editor else {
            panic!("choices")
        };
        assert_eq!(
            choices[0].color,
            value_color(choices[0].tags[0].1.as_deref().unwrap())
        );
    }

    #[test]
    fn broken_files_say_what_is_wrong() {
        let err = |text: &str| parse_custom("file:x", text, None).unwrap_err();
        assert!(err("name = \"x\"").contains("applies"));
        assert!(err("name = \"x\"\napplies = \"way[highway\"").contains("applies"));
        assert!(err("name = \"x\"\napplies = \"way\"\ncolour_key = \"a\"").contains("colour_key"));
        assert!(
            err("name = \"x\"\napplies = \"way\"\nfield = \"no_such_field_x\"")
                .contains("no_such_field_x")
        );
        assert!(err(
            "name = \"x\"\napplies = \"way\"\ncolor_key = \"a\"\n[[class]]\nlabel = \"a\"\nmatch = \"[a]\"\ncolor = \"#fff\""
        )
        .contains("not both"));
        assert!(err(
            "name = \"x\"\napplies = \"way\"\n[[class]]\nlabel = \"a\"\nmatch = \"[a]\"\ncolor = \"red\""
        )
        .contains("colour"));
    }

    #[test]
    fn a_folder_loads_its_toml_files_in_order_and_reports_the_broken_ones() {
        let dir = std::env::temp_dir().join(format!("osm-gpui-overlays-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("b.toml"),
            "name = \"B\"\napplies = \"node[amenity=bench]\"",
        )
        .unwrap();
        std::fs::write(dir.join("a.toml"), "name = \"A\"\napplies = \"way[x\"").unwrap();
        std::fs::write(dir.join("notes.txt"), "ignored").unwrap();
        let (overlays, errors) = load_dir(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(overlays.len(), 1);
        assert_eq!(overlays[0].id, "file:b");
        assert_eq!(errors.len(), 1);
        assert!(errors[0].starts_with("a.toml: "), "{}", errors[0]);
    }

    #[test]
    fn selectors_split_at_top_level_commas_only() {
        assert_eq!(
            split_selectors("node[a], way[b=\"x,y\"]\n way[name=~/a,b/] ,"),
            vec!["node[a]", "way[b=\"x,y\"]", "way[name=~/a,b/]"]
        );
    }

    #[test]
    fn every_selector_in_one_applies_string_gets_the_value_tests() {
        let o = parse_custom(
            "file:x",
            "name = \"x\"\napplies = \"node[amenity=bench], way[amenity=bench]\"\ncolor_key = \"backrest\"",
            None,
        )
        .unwrap();
        let sheet = Stylesheet::parse(&stylesheet_source(&o, &["yes".to_string()])).unwrap();
        let t = tags(&[("amenity", "bench"), ("backrest", "yes")]);
        assert_eq!(sheet.node_style(&t, 18.0).color, value_color("yes"));
        assert_eq!(sheet.way_style(&t, false, 18.0).color, value_color("yes"));
    }

    #[test]
    fn the_form_round_trips_through_toml() {
        let simple = SimpleOverlay {
            name: "Benches".into(),
            applies: vec!["node[amenity=bench]".into(), "way[amenity=bench]".into()],
            color_key: Some("backrest".into()),
            field: None,
            highlight_missing: false,
        };
        let text = simple.to_toml();
        assert_eq!(SimpleOverlay::from_toml(&text), Some(simple));
        assert!(parse_custom("file:b", &text, None).is_ok());
        // Files with more than the form has are edited as TOML.
        assert_eq!(
            SimpleOverlay::from_toml("name = \"x\"\napplies = \"way\"\nsides = \"sidewalk\""),
            None
        );
        let old = SimpleOverlay::from_toml("name = \"x\"\napplies = \"node[a], way[b]\"").unwrap();
        assert_eq!(old.applies, vec!["node[a]", "way[b]"]);
        assert!(old.highlight_missing);
    }

    #[test]
    fn new_files_get_free_names_and_bad_text_is_not_saved() {
        let dir =
            std::env::temp_dir().join(format!("osm-gpui-overlay-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = new_file_path(&dir, "Bench backrests!");
        assert_eq!(first.file_name().unwrap(), "bench-backrests.toml");
        save_file(&first, "name = \"B\"\napplies = \"node[amenity=bench]\"").unwrap();
        assert_eq!(
            new_file_path(&dir, "Bench backrests").file_name().unwrap(),
            "bench-backrests-2.toml"
        );
        let bad = dir.join("bad.toml");
        assert!(save_file(&bad, "name = \"B\"\napplies = \"node[\"").is_err());
        assert!(!bad.exists());
        assert!(parse_custom("file:t", TEMPLATE, None).is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_example_overlay_files_load() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/overlays");
        let (overlays, errors) = load_dir(&dir);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(overlays.len(), 3);
        let crossings = overlays.iter().find(|o| o.id == "file:crossings").unwrap();
        assert!(matches!(&crossings.editor, Editor::Choices(c) if c.len() > 2));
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
        let lit = &built_ins()[0];
        let Editor::Choices(choices) = &lit.editor else {
            panic!("choices")
        };
        assert!(choices[0].is_current(&tags(&[("lit", "yes")])));
        assert!(!choices[0].is_current(&tags(&[("lit", "no")])));
        assert!(choices[3].is_current(&tags(&[("highway", "residential")])));
    }
}
