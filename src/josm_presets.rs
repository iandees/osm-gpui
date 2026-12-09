//! User-supplied JOSM tagging preset files (`*.xml`), turned into the
//! presets and fields the Fields section already edits.
//!
//! The format follows JOSM's public "TaggingPresets" documentation. No preset
//! file ships with this program: they are loaded from disk or fetched on
//! request (see [`crate::josm_preset_store`]).
//!
//! # Supported
//!
//! - `group` (nested; only names the path of an item's id), `item` with
//!   `name` and `type` (`node`, `way`, `closedway`, `relation`,
//!   `multipolygon`), `chunk` with `reference`.
//! - `key` (the tags the preset matches and sets; `match` `none` / `key` /
//!   `key!` / `keyvalue` / `keyvalue!`), `text` and `number` (a text field),
//!   `combo` (`values`, `display_values`, `delimiter`, `list_entry`),
//!   `multiselect` (a `;` list), `check` (yes/no) and `checkgroup`.
//! - `optional` sections: their fields go to the "Add field" list.
//!
//! # Not supported (reported, never fatal)
//!
//! `roles`, `preset_link`, `match_expression`, `name_template`, combos that
//! take their values from a Java class (`values_from`), checks with custom
//! on/off values, multiselects with another delimiter, and unknown elements.
//! Presentation-only elements (`label`, `space`, `link`, `separator`) are
//! ignored without a report. Translations, icons and default values are not
//! used.
//!
//! # Limits
//!
//! A file is bounded before it is read into anything: size, element count,
//! nesting, number of presets and fields, and a parse-time budget. A file
//! that goes over a limit keeps what was read before it, and says so.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;

use crate::fields::{Field, FieldOption, FieldType};
use crate::presets::{Geometry, Preset};
use crate::tags::Tags;

/// Files over this many bytes are refused.
pub const MAX_FILE_BYTES: usize = 4 << 20;
/// Elements read from one file.
pub const MAX_ELEMENTS: usize = 200_000;
/// Nesting depth of elements.
pub const MAX_DEPTH: usize = 40;
/// Presets kept from one file.
pub const MAX_PRESETS: usize = 5_000;
/// Fields kept from one file.
pub const MAX_FIELDS: usize = 60_000;
/// Elements one item may expand to through `reference`s.
pub const MAX_ITEM_NODES: usize = 2_000;
/// Options kept for one combo.
pub const MAX_OPTIONS: usize = 1_000;
/// Skipped elements listed for one file.
pub const MAX_SKIPPED: usize = 500;
/// Longest text kept for a name, label or value (characters).
pub const MAX_TEXT: usize = 300;
/// How long reading and converting one file may take.
pub const PARSE_BUDGET: Duration = Duration::from_secs(3);
/// `reference` nesting.
const MAX_REFERENCE_DEPTH: usize = 8;

/// Imported presets lose a tie against an iD preset that matches equally.
const IMPORTED_MATCH_SCORE: f32 = 0.85;

/// Something left out, and why.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Skipped {
    /// What was left out, e.g. `roles in "Bus Stop"`.
    pub what: String,
    pub reason: String,
}

impl std::fmt::Display for Skipped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.what, self.reason)
    }
}

/// What one file holds.
#[derive(Debug, Default, Clone)]
pub struct Imported {
    pub presets: Vec<Preset>,
    pub fields: Vec<Field>,
    pub skipped: Vec<Skipped>,
    /// Skipped elements past [`MAX_SKIPPED`] that are not listed.
    pub skipped_unlisted: usize,
    /// A limit stopped the read; the rest of the file is not in `presets`.
    pub truncated: Option<String>,
}

impl Imported {
    /// Everything skipped, listed or not.
    pub fn skipped_count(&self) -> usize {
        self.skipped.len() + self.skipped_unlisted
    }
}

// ------------------------------------------------------------------ the tree

#[derive(Debug, Default)]
struct Element {
    name: String,
    attrs: Vec<(String, String)>,
    children: Vec<Element>,
}

impl Element {
    fn attr(&self, key: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

fn clip(s: &str) -> String {
    s.chars().take(MAX_TEXT).collect()
}

fn element_of(e: &BytesStart) -> Result<Element, String> {
    let name = e.local_name().as_ref().to_string();
    let mut attrs = Vec::new();
    for attr in e.attributes() {
        let attr = attr.map_err(|e| e.to_string())?;
        // The full name, so a language-qualified attribute (`de.text`,
        // `xml:lang`) stays distinct from `text`.
        let key = attr.key.as_ref().to_string();
        let value = attr
            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
            .map_err(|e| e.to_string())?
            .into_owned();
        attrs.push((key, value));
    }
    Ok(Element {
        name,
        attrs,
        children: Vec::new(),
    })
}

/// Read the document into a tree, within the limits. Returns the root and,
/// when a limit cut the read short, why.
fn read_tree(text: &str, started: Instant) -> Result<(Element, Option<String>), String> {
    let mut reader = Reader::from_str(text);
    reader.config_mut().trim_text(true);
    let mut stack: Vec<Element> = Vec::new();
    let mut root: Option<Element> = None;
    let mut count = 0usize;
    let mut cut: Option<String> = None;
    loop {
        count += 1;
        if count > MAX_ELEMENTS * 3 {
            cut = Some(format!("more than {MAX_ELEMENTS} elements"));
            break;
        }
        if count.is_multiple_of(256) && started.elapsed() > PARSE_BUDGET {
            cut = Some("reading took too long".to_string());
            break;
        }
        let event = reader
            .read_event()
            .map_err(|e| format!("not valid XML: {e}"))?;
        match event {
            Event::Start(e) => {
                if stack.len() >= MAX_DEPTH {
                    cut = Some(format!("elements nested deeper than {MAX_DEPTH}"));
                    break;
                }
                stack.push(element_of(&e)?);
            }
            Event::Empty(e) => {
                let el = element_of(&e)?;
                match stack.last_mut() {
                    Some(parent) => parent.children.push(el),
                    None if root.is_none() => root = Some(el),
                    None => {}
                }
            }
            Event::End(_) => {
                let Some(done) = stack.pop() else {
                    return Err("not valid XML: unbalanced end tag".into());
                };
                match stack.last_mut() {
                    Some(parent) => parent.children.push(done),
                    None => {
                        root.get_or_insert(done);
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    // Close what a cut left open, innermost first, so what was read stays.
    while let Some(done) = stack.pop() {
        match stack.last_mut() {
            Some(parent) => parent.children.push(done),
            None => {
                root.get_or_insert(done);
            }
        }
    }
    root.map(|r| (r, cut))
        .ok_or_else(|| "the file holds no elements".to_string())
}

// ------------------------------------------------------------- interpretation

struct Converter<'a> {
    file_id: &'a str,
    label: &'a str,
    started: Instant,
    chunks: HashMap<String, &'a Element>,
    out: Imported,
    ids: HashSet<String>,
    field_seq: usize,
    stopped: bool,
}

/// Fields and tags one item collects.
#[derive(Default)]
struct ItemBuild {
    name: String,
    tags: Tags,
    applied: Tags,
    fields: Vec<String>,
    more_fields: Vec<String>,
    nodes: usize,
}

impl<'a> Converter<'a> {
    fn skip(&mut self, what: String, reason: impl Into<String>) {
        if self.out.skipped.len() < MAX_SKIPPED {
            self.out.skipped.push(Skipped {
                what,
                reason: reason.into(),
            });
        } else {
            self.out.skipped_unlisted += 1;
        }
    }

    fn over_budget(&mut self) -> bool {
        if self.stopped {
            return true;
        }
        if self.started.elapsed() > PARSE_BUDGET {
            self.stopped = true;
            self.out
                .truncated
                .get_or_insert_with(|| "converting took too long".to_string());
        }
        self.stopped
    }

    fn collect_chunks(&mut self, el: &'a Element, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        for child in &el.children {
            if child.name == "chunk" {
                if let Some(id) = child.attr("id") {
                    self.chunks.entry(id.to_string()).or_insert(child);
                }
            } else if child.name == "group" || child.name == "presets" {
                self.collect_chunks(child, depth + 1);
            }
        }
    }

    fn walk_group(&mut self, el: &'a Element, path: &mut Vec<String>) {
        if path.len() > MAX_DEPTH {
            return;
        }
        for child in &el.children {
            if self.over_budget() {
                return;
            }
            match child.name.as_str() {
                "group" => {
                    path.push(clip(child.attr("name").unwrap_or("")));
                    self.walk_group(child, path);
                    path.pop();
                }
                "item" => self.item(child, path),
                // Not presets: chunks are read where they are referenced;
                // the rest only lays out the menu.
                "chunk" | "separator" | "checkgroup" => {}
                other => self.skip(other.to_string(), "not a preset"),
            }
        }
    }

    fn new_id(&mut self, path: &[String], name: &str) -> String {
        let mut base = format!("josm/{}", self.file_id);
        for part in path.iter().map(String::as_str).chain([name]) {
            let s = slug(part);
            if !s.is_empty() {
                base.push('/');
                base.push_str(&s);
            }
        }
        let mut id = base.clone();
        let mut n = 2;
        while !self.ids.insert(id.clone()) {
            id = format!("{base}-{n}");
            n += 1;
        }
        id
    }

    fn item(&mut self, el: &'a Element, path: &[String]) {
        if self.out.presets.len() >= MAX_PRESETS {
            self.out
                .truncated
                .get_or_insert_with(|| format!("more than {MAX_PRESETS} presets"));
            self.stopped = true;
            return;
        }
        let name = clip(el.attr("name").unwrap_or("").trim());
        if name.is_empty() {
            self.skip("item".to_string(), "it has no name");
            return;
        }
        let geometry = match geometry_of(el.attr("type")) {
            Ok(g) => g,
            Err(bad) => {
                self.skip(
                    format!("item \"{name}\""),
                    format!("unknown type \"{bad}\""),
                );
                return;
            }
        };
        for attr in ["match_expression", "name_template"] {
            if el.attr(attr).is_some() {
                self.skip(format!("{attr} of \"{name}\""), "not supported; ignored");
            }
        }
        let mut build = ItemBuild {
            name: name.clone(),
            ..Default::default()
        };
        self.children(el, &mut build, false, 0);
        let id = self.new_id(path, &name);
        let add_tags = (build.applied != build.tags).then(|| build.applied.clone());
        self.out.presets.push(Preset {
            id,
            name,
            name_source: None,
            icon: None,
            tags: build.tags,
            add_tags,
            remove_tags: None,
            geometry,
            match_score: IMPORTED_MATCH_SCORE,
            fields: build.fields,
            more_fields: build.more_fields,
            expected_vertices: Vec::new(),
            source: Some(self.label.to_string()),
        });
    }

    fn children(&mut self, el: &'a Element, b: &mut ItemBuild, optional: bool, refs: usize) {
        for child in &el.children {
            b.nodes += 1;
            if b.nodes > MAX_ITEM_NODES || self.over_budget() {
                if b.nodes == MAX_ITEM_NODES + 1 {
                    self.skip(
                        format!("\"{}\"", b.name),
                        format!("more than {MAX_ITEM_NODES} elements; the rest is left out"),
                    );
                }
                return;
            }
            self.element(child, b, optional, refs);
        }
    }

    fn element(&mut self, el: &'a Element, b: &mut ItemBuild, optional: bool, refs: usize) {
        match el.name.as_str() {
            "key" => self.key(el, b),
            "text" | "number" => self.simple_field(el, b, optional, FieldType::Text),
            "combo" => self.combo(el, b, optional, FieldType::Combo),
            "multiselect" => self.combo(el, b, optional, FieldType::SemiCombo),
            "check" => self.check(el, b, optional),
            "checkgroup" => self.children(el, b, optional, refs),
            "optional" => self.children(el, b, true, refs),
            "reference" => {
                let target = el.attr("ref").and_then(|r| self.chunks.get(r).copied());
                match target {
                    Some(chunk) if refs < MAX_REFERENCE_DEPTH => {
                        self.children(chunk, b, optional, refs + 1)
                    }
                    Some(_) => self.skip(
                        format!("reference in \"{}\"", b.name),
                        "references nested too deeply",
                    ),
                    None => self.skip(
                        format!(
                            "reference \"{}\" in \"{}\"",
                            el.attr("ref").unwrap_or(""),
                            b.name
                        ),
                        "no chunk with that id",
                    ),
                }
            }
            // Layout only.
            "label" | "space" | "link" | "separator" | "item_separator" => {}
            "roles" | "preset_link" => self.skip(
                format!("{} in \"{}\"", el.name, b.name),
                "no equivalent here",
            ),
            other => self.skip(format!("{other} in \"{}\"", b.name), "unknown element"),
        }
    }

    fn key(&mut self, el: &Element, b: &mut ItemBuild) {
        let (Some(key), Some(value)) = (el.attr("key"), el.attr("value")) else {
            self.skip(format!("key in \"{}\"", b.name), "it has no key or value");
            return;
        };
        if value.is_empty() {
            return;
        }
        let (key, value) = (clip(key), clip(value));
        b.applied.insert(key.clone(), value.clone());
        if el.attr("match").unwrap_or("keyvalue!") != "none" {
            // `key` / `key!` match any value of the key.
            match el.attr("match") {
                Some("key") | Some("key!") => b.tags.insert(key, "*"),
                _ => b.tags.insert(key, value),
            };
        }
    }

    /// Fields other than `key` can also take part in matching.
    fn match_field(&mut self, el: &Element, key: &str, b: &mut ItemBuild) {
        match el.attr("match") {
            Some("key") | Some("key!") => {
                b.tags.insert(key.to_string(), "*");
            }
            Some("keyvalue") | Some("keyvalue!") => {
                if let Some(default) = el.attr("default").filter(|d| !d.is_empty()) {
                    b.tags.insert(key.to_string(), clip(default));
                } else {
                    b.tags.insert(key.to_string(), "*");
                }
            }
            _ => {}
        }
    }

    fn push_field(&mut self, mut field: Field, b: &mut ItemBuild, optional: bool) {
        if self.out.fields.len() >= MAX_FIELDS {
            self.out
                .truncated
                .get_or_insert_with(|| format!("more than {MAX_FIELDS} fields"));
            self.stopped = true;
            return;
        }
        self.field_seq += 1;
        field.id = format!("josm/{}/f{}", self.file_id, self.field_seq);
        field.strings_id = field.id.clone();
        let list = if optional {
            &mut b.more_fields
        } else {
            &mut b.fields
        };
        list.push(field.id.clone());
        self.out.fields.push(field);
    }

    fn base_field(&mut self, el: &Element, b: &mut ItemBuild, ty: FieldType) -> Option<Field> {
        let Some(key) = el.attr("key").map(str::trim).filter(|k| !k.is_empty()) else {
            self.skip(format!("{} in \"{}\"", el.name, b.name), "it has no key");
            return None;
        };
        let key = clip(key);
        self.match_field(el, &key, b);
        let label = el
            .attr("text")
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(clip)
            .unwrap_or_else(|| key.clone());
        Some(Field {
            key,
            field_type: ty,
            label,
            ..Default::default()
        })
    }

    fn simple_field(&mut self, el: &Element, b: &mut ItemBuild, optional: bool, ty: FieldType) {
        if let Some(field) = self.base_field(el, b, ty) {
            self.push_field(field, b, optional);
        }
    }

    fn check(&mut self, el: &Element, b: &mut ItemBuild, optional: bool) {
        for attr in ["value_on", "value_off"] {
            if el.attr(attr).is_some_and(|v| v != "yes" && v != "no") {
                self.skip(format!("check in \"{}\"", b.name), format!("custom {attr}"));
                return;
            }
        }
        if let Some(field) = self.base_field(el, b, FieldType::Check) {
            self.push_field(field, b, optional);
        }
    }

    fn combo(&mut self, el: &Element, b: &mut ItemBuild, optional: bool, ty: FieldType) {
        let what = format!("{} in \"{}\"", el.name, b.name);
        if el.attr("values_from").is_some() {
            self.skip(what, "values come from a Java class");
            return;
        }
        let multi = ty == FieldType::SemiCombo;
        let delimiter = el
            .attr("delimiter")
            .unwrap_or(if multi { ";" } else { "," });
        if multi && delimiter != ";" {
            self.skip(what, format!("delimiter \"{delimiter}\" is not \";\""));
            return;
        }
        let split = |attr: &str| -> Vec<String> {
            el.attr(attr)
                .map(|v| v.split(delimiter).map(clip).collect())
                .unwrap_or_default()
        };
        let values = split("values");
        let display = split("display_values");
        let short = split("short_descriptions");
        let mut options: Vec<FieldOption> = values
            .iter()
            .enumerate()
            .take(MAX_OPTIONS)
            .map(|(i, v)| FieldOption {
                value: v.clone(),
                label: display
                    .get(i)
                    .filter(|d| !d.is_empty() && display.len() == values.len())
                    .cloned()
                    .unwrap_or_else(|| v.clone()),
                description: short.get(i).filter(|d| !d.is_empty()).cloned(),
                icon: None,
            })
            .collect();
        for entry in el.children.iter().filter(|c| c.name == "list_entry") {
            if options.len() >= MAX_OPTIONS {
                break;
            }
            let Some(value) = entry.attr("value") else {
                continue;
            };
            options.push(FieldOption {
                value: clip(value),
                label: clip(entry.attr("display_value").unwrap_or(value)),
                description: entry
                    .attr("short_description")
                    .filter(|d| !d.is_empty())
                    .map(clip),
                icon: None,
            });
        }
        if let Some(mut field) = self.base_field(el, b, ty) {
            field.options = options;
            self.push_field(field, b, optional);
        }
    }
}

fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if !out.ends_with('_') && !out.is_empty() {
            out.push('_');
        }
    }
    out.trim_matches('_').to_string()
}

/// The geometries a JOSM `type` list means; an absent list means every kind.
fn geometry_of(types: Option<&str>) -> Result<Vec<Geometry>, String> {
    let mut out: Vec<Geometry> = Vec::new();
    let mut add = |gs: &[Geometry]| {
        for g in gs {
            if !out.contains(g) {
                out.push(*g);
            }
        }
    };
    let list = types.unwrap_or("node,way,closedway,relation");
    for t in list.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        match t {
            "node" => add(&[Geometry::Point, Geometry::Vertex]),
            "way" => add(&[Geometry::Line]),
            "closedway" => add(&[Geometry::Area, Geometry::Line]),
            "relation" => add(&[Geometry::Relation]),
            "multipolygon" => add(&[Geometry::Area, Geometry::Relation]),
            other => return Err(other.to_string()),
        }
    }
    if out.is_empty() {
        return Err(String::new());
    }
    Ok(out)
}

/// Read a JOSM preset file. `file_id` makes the preset and field ids unique
/// among imported files; `label` is the name shown beside the presets.
///
/// An error means the file is not a preset file at all (too big, not XML, no
/// `presets` root, nothing in it); anything odd inside a good file is
/// reported in [`Imported::skipped`] instead.
pub fn parse(file_id: &str, label: &str, text: &str) -> Result<Imported, String> {
    if text.len() > MAX_FILE_BYTES {
        return Err(format!(
            "the file is larger than {} MiB",
            MAX_FILE_BYTES >> 20
        ));
    }
    let started = Instant::now();
    let (root, cut) = read_tree(text, started)?;
    if root.name != "presets" {
        return Err(format!(
            "not a JOSM preset file (the root element is <{}>, not <presets>)",
            root.name
        ));
    }
    let mut conv = Converter {
        file_id,
        label,
        started,
        chunks: HashMap::new(),
        out: Imported {
            truncated: cut,
            ..Default::default()
        },
        ids: HashSet::new(),
        field_seq: 0,
        stopped: false,
    };
    conv.collect_chunks(&root, 0);
    conv.walk_group(&root, &mut Vec::new());
    let out = conv.out;
    if out.presets.is_empty() {
        return Err(match out.skipped.first() {
            Some(s) => format!("no usable preset ({s})"),
            None => "the file holds no presets".to_string(),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<presets xmlns="http://josm.openstreetmap.de/tagging-preset-1.0" author="me" version="1" shortdescription="Survey">
  <chunk id="addr">
    <text key="addr:housenumber" text="House number"/>
  </chunk>
  <group name="Survey">
    <item name="Survey Bench" type="node">
      <label text="Bench"/>
      <key key="amenity" value="bench"/>
      <key key="survey" value="yes" match="none"/>
      <combo key="material" text="Material" values="wood,metal" display_values="Wood,Metal"/>
      <check key="backrest" text="Backrest"/>
      <reference ref="addr"/>
      <optional text="More">
        <multiselect key="colour" text="Colour" values="red;blue" delimiter=";"/>
      </optional>
      <roles><role key="x" text="X"/></roles>
    </item>
    <group name="Lines">
      <item name="Survey Path" type="way,closedway" match_expression="foo">
        <key key="highway" value="path"/>
        <check key="lit" value_on="1" value_off="0"/>
      </item>
    </group>
    <item name="Mystery" type="spaceship"><key key="a" value="b"/></item>
    <separator/>
    <bogus/>
  </group>
</presets>"#;

    #[test]
    fn a_hand_written_file_loads() {
        let got = parse("survey", "survey.xml", SAMPLE).unwrap();
        assert_eq!(got.presets.len(), 2);
        let bench = &got.presets[0];
        assert_eq!(bench.id, "josm/survey/survey/survey_bench");
        assert_eq!(bench.name, "Survey Bench");
        assert_eq!(bench.source.as_deref(), Some("survey.xml"));
        assert_eq!(bench.tags.get("amenity"), Some("bench"));
        assert!(
            !bench.tags.contains_key("survey"),
            "match=none is not matched"
        );
        assert_eq!(bench.add_tags.as_ref().unwrap().get("survey"), Some("yes"));
        assert_eq!(bench.geometry, vec![Geometry::Point, Geometry::Vertex]);
        assert_eq!(bench.fields.len(), 3, "combo, check, referenced chunk");
        assert_eq!(bench.more_fields.len(), 1);
        let combo = got.fields.iter().find(|f| f.key == "material").unwrap();
        assert_eq!(combo.field_type, FieldType::Combo);
        assert_eq!(combo.options[1].value, "metal");
        assert_eq!(combo.options[1].label, "Metal");
        let multi = got.fields.iter().find(|f| f.key == "colour").unwrap();
        assert_eq!(multi.field_type, FieldType::SemiCombo);
        assert!(got.fields.iter().any(|f| f.key == "addr:housenumber"));
        let path = &got.presets[1];
        assert_eq!(path.geometry, vec![Geometry::Line, Geometry::Area]);
        assert!(path.fields.is_empty(), "the custom check was skipped");
    }

    #[test]
    fn unsupported_elements_are_listed_and_do_not_stop_the_file() {
        let got = parse("survey", "survey.xml", SAMPLE).unwrap();
        let text: Vec<String> = got.skipped.iter().map(|s| s.to_string()).collect();
        let has = |needle: &str| text.iter().any(|t| t.contains(needle));
        assert!(has("roles"), "{text:?}");
        assert!(has("match_expression"), "{text:?}");
        assert!(has("custom value_on"), "{text:?}");
        assert!(has("spaceship"), "{text:?}");
        assert!(has("bogus"), "{text:?}");
    }

    #[test]
    fn match_modes_decide_what_the_preset_matches() {
        let xml = r#"<presets>
          <item name="A" type="node">
            <key key="a" value="1" match="key"/>
            <key key="b" value="2" match="keyvalue"/>
            <text key="c" text="C" match="key"/>
            <text key="d" text="D"/>
          </item></presets>"#;
        let got = parse("m", "m.xml", xml).unwrap();
        let tags = &got.presets[0].tags;
        assert_eq!(tags.get("a"), Some("*"));
        assert_eq!(tags.get("b"), Some("2"));
        assert_eq!(tags.get("c"), Some("*"));
        assert!(!tags.contains_key("d"));
    }

    #[test]
    fn a_file_that_is_not_presets_is_refused() {
        assert!(parse("x", "x", "<osm/>").unwrap_err().contains("<osm>"));
        assert!(parse("x", "x", "not xml <").is_err());
        assert!(parse("x", "x", "<presets/>").is_err());
    }

    #[test]
    fn limits_bound_the_work() {
        let big = format!("<presets>{}</presets>", " ".repeat(MAX_FILE_BYTES + 1));
        assert!(parse("x", "x", &big).unwrap_err().contains("larger"));

        // Too many presets: the first ones stay and the file says it was cut.
        let mut xml = String::from("<presets>");
        for i in 0..MAX_PRESETS + 10 {
            xml.push_str(&format!(
                r#"<item name="p{i}"><key key="k" value="{i}"/></item>"#
            ));
        }
        xml.push_str("</presets>");
        let got = parse("x", "x", &xml).unwrap();
        assert_eq!(got.presets.len(), MAX_PRESETS);
        assert!(got.truncated.is_some());

        // Deep nesting is cut, not recursed into without end.
        let deep = format!(
            "<presets>{}{}</presets>",
            "<group name=\"g\">".repeat(MAX_DEPTH * 2),
            "</group>".repeat(MAX_DEPTH * 2)
        );
        let err = parse("x", "x", &deep).unwrap_err();
        assert!(err.contains("no presets"), "{err}");
    }

    #[test]
    fn chunks_that_expand_without_end_are_bounded() {
        // Each chunk references the next one twice: 2^n expansions.
        let mut xml = String::from("<presets>");
        for i in 0..30 {
            xml.push_str(&format!(
                r#"<chunk id="c{i}"><text key="k{i}"/><reference ref="c{}"/><reference ref="c{}"/></chunk>"#,
                i + 1,
                i + 1
            ));
        }
        xml.push_str(r#"<item name="Bomb"><reference ref="c0"/></item></presets>"#);
        let started = Instant::now();
        let got = parse("x", "x", &xml).unwrap();
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(got.fields.len() <= MAX_ITEM_NODES);
        assert!(got
            .skipped
            .iter()
            .any(|s| s.reason.contains("the rest") || s.reason.contains("too deeply")));
    }

    #[test]
    fn an_imported_preset_can_be_applied_and_its_fields_show() {
        let got = parse("survey", "survey.xml", SAMPLE).unwrap();
        let presets = crate::presets::preset_index().with_extra(got.presets);
        let fields = crate::fields::field_index().with_extra(got.fields);
        let preset = presets.get("josm/survey/survey/survey_bench").unwrap();

        // Applying it sets the matched tags and the tags that are only set.
        let changes = crate::presets::preset_switch_changes(
            None,
            preset,
            &Tags::new(),
            false,
            crate::presets::area_keys(),
        );
        let set: HashMap<&str, &str> = changes
            .iter()
            .filter_map(|(k, v)| Some((k.as_str(), v.as_deref()?)))
            .collect();
        assert_eq!(set.get("amenity"), Some(&"bench"));
        assert_eq!(set.get("survey"), Some(&"yes"));

        // Its fields are shown, its optional ones offered under Add field.
        let mut tags = Tags::new();
        tags.insert("amenity", "bench");
        let resolved = fields.for_feature(preset, Geometry::Point, &tags, &HashSet::new(), None);
        let shown: Vec<&str> = resolved.shown.iter().map(|f| f.key.as_str()).collect();
        assert_eq!(shown, ["material", "backrest", "addr:housenumber"]);
        assert!(resolved.addable.iter().any(|f| f.key == "colour"));
    }

    #[test]
    fn imported_presets_match_but_lose_ties_and_never_match_everything() {
        let xml = r#"<presets>
          <item name="Bench" type="node"><key key="amenity" value="bench"/></item>
          <item name="Free text" type="node"><text key="note" text="Note"/></item>
          </presets>"#;
        let got = parse("m", "m.xml", xml).unwrap();
        let index = crate::presets::preset_index().with_extra(got.presets);
        let mut tags = Tags::new();
        tags.insert("amenity", "bench");
        let matched = index.match_feature(&tags, Geometry::Point).unwrap();
        assert!(
            matched.source.is_none(),
            "the iD bench preset keeps the tie, got {}",
            matched.id
        );
        let mut odd = Tags::new();
        odd.insert("zzz", "1");
        let matched = index.match_feature(&odd, Geometry::Point).unwrap();
        assert!(matched.source.is_none(), "{}", matched.id);
        assert!(index.get("josm/m/free_text").is_some());
    }
}
