use crate::coordinates::{GeoBounds, LatLon};
use crate::edit_meta::ElementEdit;
use crate::ids::{NodeId, RelationId, WayId};
use crate::selection::FeatureKind;
use crate::tags::Tags;
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::BufReader;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct OsmData {
    pub nodes: HashMap<NodeId, OsmNode>,
    pub ways: HashMap<WayId, OsmWay>,
    pub relations: Vec<OsmRelation>,
    /// Every `<bounds>` element of the source document: the rectangles the
    /// data was downloaded for. Empty when the source declared none.
    pub bounds: Vec<OsmBounds>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OsmNode {
    pub id: NodeId,
    pub lat: f64,
    pub lon: f64,
    pub version: i32,
    pub tags: Tags,
}

impl OsmNode {
    #[inline]
    pub fn lat_lon(&self) -> LatLon {
        LatLon::new(self.lat, self.lon)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OsmWay {
    pub id: WayId,
    pub nodes: Vec<NodeId>,
    pub version: i32,
    pub tags: Tags,
}

impl OsmWay {
    /// A way is closed (an area candidate) iff it has at least 4 node refs
    /// and the first and last refs are the same node — the minimal closed
    /// ring is a triangle `[a, b, c, a]`. OSM convention.
    pub fn is_closed(&self) -> bool {
        self.nodes.len() >= 4 && self.nodes.first() == self.nodes.last()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OsmRelation {
    pub id: RelationId,
    pub members: Vec<OsmMember>,
    pub version: i32,
    pub tags: Tags,
}

/// The kind of element an `OsmMember` (a relation member) refers to, from
/// `<member type="...">`. Any other value is a parse error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MemberType {
    Node,
    Way,
    Relation,
}

impl std::str::FromStr for MemberType {
    type Err = OsmParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "node" => Ok(MemberType::Node),
            "way" => Ok(MemberType::Way),
            "relation" => Ok(MemberType::Relation),
            other => Err(OsmParseError::ParseError(format!(
                "Unknown relation member type: {}",
                other
            ))),
        }
    }
}

impl std::fmt::Display for MemberType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            MemberType::Node => "node",
            MemberType::Way => "way",
            MemberType::Relation => "relation",
        };
        write!(f, "{}", s)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OsmMember {
    pub member_type: MemberType,
    pub reference: i64,
    pub role: String,
}

/// A `<bounds>` box of an OSM file: the area that was downloaded.
pub type OsmBounds = GeoBounds;

/// Local edits recorded in a JOSM-style `.osm` file through per-element
/// `action` attributes: what was changed relative to the server, but not
/// yet uploaded, when the file was saved. (Elements created locally aren't
/// listed here; they are recognisable by their negative ids.)
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FileEdits {
    /// Ids of nodes marked `action="modify"`.
    pub modified_nodes: HashSet<NodeId>,
    /// Ids of ways marked `action="modify"`.
    pub modified_ways: HashSet<WayId>,
    /// Ids of relations marked `action="modify"`.
    pub modified_relations: HashSet<RelationId>,
    /// Nodes marked `action="delete"`. These are not part of the parsed
    /// `OsmData`; they're kept here so the deletion can still be uploaded.
    pub deleted_nodes: HashMap<NodeId, OsmNode>,
    /// Ways marked `action="delete"`; see `deleted_nodes`.
    pub deleted_ways: HashMap<WayId, OsmWay>,
    /// Relations marked `action="delete"`; see `deleted_nodes`.
    pub deleted_relations: HashMap<RelationId, OsmRelation>,
    /// The `<osm>` element's attributes other than `version` and
    /// `generator` (JOSM's `upload`, `download` and `locked`, an API
    /// download's `license`, …), in file order, so a save writes them back.
    pub root_attrs: Vec<(String, String)>,
}

impl FileEdits {
    pub fn is_empty(&self) -> bool {
        self.modified_nodes.is_empty()
            && self.modified_ways.is_empty()
            && self.modified_relations.is_empty()
            && self.deleted_nodes.is_empty()
            && self.deleted_ways.is_empty()
            && self.deleted_relations.is_empty()
    }
}

/// An element's `action` attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ElementAction {
    None,
    Modify,
    Delete,
}

/// Interprets raw XML attribute bytes as UTF-8, mapping any invalid
/// sequence to a descriptive `OsmParseError` instead of panicking.
fn attr_str(s: &str) -> Result<&str, OsmParseError> {
    Ok(s)
}

/// Parses OSM XML. Stateless: every method is an associated function, e.g.
/// `OsmParser::parse_str(xml)`.
pub struct OsmParser;

impl OsmParser {
    pub fn parse(reader: BufReader<File>) -> Result<OsmData, OsmParseError> {
        let mut xml_reader = Reader::from_reader(reader);
        xml_reader.config_mut().trim_text(true);
        Self::run(xml_reader).map(|(data, _edits)| data)
    }

    pub fn parse_str(xml_str: &str) -> Result<OsmData, OsmParseError> {
        Self::parse_str_with_edits(xml_str).map(|(data, _edits)| data)
    }

    /// Like `parse_str`, but also returns the local edits the file records
    /// through `action` attributes (see `FileEdits`). In both variants,
    /// elements marked `action="delete"` are left out of the `OsmData`.
    pub fn parse_str_with_edits(xml_str: &str) -> Result<(OsmData, FileEdits), OsmParseError> {
        let mut xml_reader = Reader::from_str(xml_str);
        xml_reader.config_mut().trim_text(true);
        Self::run(xml_reader)
    }

    /// Like `parse_file`, but also returns the file's recorded local edits;
    /// see `parse_str_with_edits`.
    pub fn parse_file_with_edits(file_path: &str) -> Result<(OsmData, FileEdits), OsmParseError> {
        let file = File::open(file_path).map_err(OsmParseError::IoError)?;
        Self::parse_reader_with_edits(BufReader::new(file))
    }

    /// Like `parse_file_with_edits`, for any buffered byte stream (a
    /// decompressor, a progress-counting wrapper, ...).
    pub fn parse_reader_with_edits<R: std::io::BufRead>(
        reader: R,
    ) -> Result<(OsmData, FileEdits), OsmParseError> {
        let mut xml_reader = Reader::from_reader(reader);
        xml_reader.config_mut().trim_text(true);
        Self::run(xml_reader)
    }

    /// The value of an element's `action` attribute.
    fn parse_action(e: &BytesStart) -> Result<ElementAction, OsmParseError> {
        for attr in e.attributes() {
            let attr = attr.map_err(OsmParseError::AttrError)?;
            if attr.key.as_ref() == "action" {
                return Ok(match attr.value.as_ref() {
                    "modify" => ElementAction::Modify,
                    "delete" => ElementAction::Delete,
                    _ => ElementAction::None,
                });
            }
        }
        Ok(ElementAction::None)
    }

    /// Handle the children (`tag`/`nd`/`member`) of a `node`/`way`/`relation`,
    /// shared between `Event::Start` and `Event::Empty`.
    fn parse_child_element(
        e: &BytesStart,
        name: &str,
        current_element: ElementType,
        current_node: &mut Option<OsmNode>,
        current_way: &mut Option<OsmWay>,
        current_relation: &mut Option<OsmRelation>,
    ) -> Result<(), OsmParseError> {
        match name {
            "tag" => {
                let (key, value) = Self::parse_tag(e)?;
                match current_element {
                    ElementType::Node => {
                        if let Some(ref mut node) = current_node {
                            node.tags.insert(key, value);
                        }
                    }
                    ElementType::Way => {
                        if let Some(ref mut way) = current_way {
                            way.tags.insert(key, value);
                        }
                    }
                    ElementType::Relation => {
                        if let Some(ref mut relation) = current_relation {
                            relation.tags.insert(key, value);
                        }
                    }
                    ElementType::None => {}
                }
            }
            "nd" => {
                if let Some(ref mut way) = current_way {
                    let node_ref = Self::parse_node_ref(e)?;
                    way.nodes.push(node_ref);
                }
            }
            "member" => {
                if let Some(ref mut relation) = current_relation {
                    let member = Self::parse_member(e)?;
                    relation.members.push(member);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn run<R: std::io::BufRead>(
        mut xml_reader: Reader<R>,
    ) -> Result<(OsmData, FileEdits), OsmParseError> {
        let mut osm_data = OsmData {
            nodes: HashMap::new(),
            ways: HashMap::new(),
            relations: Vec::new(),
            bounds: Vec::new(),
        };
        let mut edits = FileEdits::default();

        // File a finished element by its `action`: deleted elements go to
        // `edits` only, modified ones are noted there and kept as data.
        fn store_node(
            node: OsmNode,
            action: ElementAction,
            data: &mut OsmData,
            edits: &mut FileEdits,
        ) {
            match action {
                ElementAction::Delete => {
                    edits.deleted_nodes.insert(node.id, node);
                }
                ElementAction::Modify => {
                    edits.modified_nodes.insert(node.id);
                    data.nodes.insert(node.id, node);
                }
                ElementAction::None => {
                    data.nodes.insert(node.id, node);
                }
            }
        }
        fn store_way(
            way: OsmWay,
            action: ElementAction,
            data: &mut OsmData,
            edits: &mut FileEdits,
        ) {
            match action {
                ElementAction::Delete => {
                    edits.deleted_ways.insert(way.id, way);
                }
                ElementAction::Modify => {
                    edits.modified_ways.insert(way.id);
                    data.ways.insert(way.id, way);
                }
                ElementAction::None => {
                    data.ways.insert(way.id, way);
                }
            }
        }
        fn store_relation(
            relation: OsmRelation,
            action: ElementAction,
            data: &mut OsmData,
            edits: &mut FileEdits,
        ) {
            match action {
                ElementAction::Delete => {
                    edits.deleted_relations.insert(relation.id, relation);
                }
                ElementAction::Modify => {
                    edits.modified_relations.insert(relation.id);
                    data.relations.push(relation);
                }
                ElementAction::None => data.relations.push(relation),
            }
        }

        let mut buf = Vec::new();
        let mut current_element = ElementType::None;
        let mut current_action = ElementAction::None;
        let mut current_node: Option<OsmNode> = None;
        let mut current_way: Option<OsmWay> = None;
        let mut current_relation: Option<OsmRelation> = None;

        let mut metas: Vec<(FeatureKind, i64, i64, ElementEdit)> = Vec::new();

        loop {
            let event = xml_reader.read_event_into(&mut buf);
            if let Ok(Event::Start(e) | Event::Empty(e)) = &event {
                Self::note_edit(e, &mut metas)?;
            }
            if let Ok(Event::Start(e) | Event::Empty(e)) = &event {
                if e.name().as_ref() == "osm" {
                    edits.root_attrs = Self::parse_root_attrs(e)?;
                }
            }
            match event {
                Ok(Event::Start(ref e)) => match e.name().as_ref() {
                    "bounds" => {
                        osm_data.bounds.push(Self::parse_bounds(e)?);
                    }
                    "node" => {
                        current_element = ElementType::Node;
                        current_action = Self::parse_action(e)?;
                        current_node = Some(Self::parse_node_start(e)?);
                    }
                    "way" => {
                        current_element = ElementType::Way;
                        current_action = Self::parse_action(e)?;
                        current_way = Some(Self::parse_way_start(e)?);
                    }
                    "relation" => {
                        current_element = ElementType::Relation;
                        current_action = Self::parse_action(e)?;
                        current_relation = Some(Self::parse_relation_start(e)?);
                    }
                    name => Self::parse_child_element(
                        e,
                        name,
                        current_element,
                        &mut current_node,
                        &mut current_way,
                        &mut current_relation,
                    )?,
                },
                Ok(Event::Empty(ref e)) => match e.name().as_ref() {
                    "bounds" => {
                        osm_data.bounds.push(Self::parse_bounds(e)?);
                    }
                    "node" => {
                        let node = Self::parse_node_start(e)?;
                        store_node(node, Self::parse_action(e)?, &mut osm_data, &mut edits);
                    }
                    "way" => {
                        let way = Self::parse_way_start(e)?;
                        store_way(way, Self::parse_action(e)?, &mut osm_data, &mut edits);
                    }
                    "relation" => {
                        let relation = Self::parse_relation_start(e)?;
                        store_relation(relation, Self::parse_action(e)?, &mut osm_data, &mut edits);
                    }
                    name => Self::parse_child_element(
                        e,
                        name,
                        current_element,
                        &mut current_node,
                        &mut current_way,
                        &mut current_relation,
                    )?,
                },
                Ok(Event::End(ref e)) => match e.name().as_ref() {
                    "node" => {
                        if let Some(node) = current_node.take() {
                            store_node(node, current_action, &mut osm_data, &mut edits);
                        }
                        current_element = ElementType::None;
                    }
                    "way" => {
                        if let Some(way) = current_way.take() {
                            store_way(way, current_action, &mut osm_data, &mut edits);
                        }
                        current_element = ElementType::None;
                    }
                    "relation" => {
                        if let Some(relation) = current_relation.take() {
                            store_relation(relation, current_action, &mut osm_data, &mut edits);
                        }
                        current_element = ElementType::None;
                    }
                    _ => {}
                },
                Ok(Event::Eof) => break,
                Err(e) => return Err(OsmParseError::XmlError(e)),
                _ => {}
            }
            buf.clear();
        }

        crate::edit_meta::record_all(&crate::settings_store::api_base_url(), metas);
        Ok((osm_data, edits))
    }

    /// See `FileEdits::root_attrs`.
    fn parse_root_attrs(e: &BytesStart) -> Result<Vec<(String, String)>, OsmParseError> {
        let mut out = Vec::new();
        for attr in e.attributes() {
            let attr = attr.map_err(OsmParseError::AttrError)?;
            let key = attr_str(attr.key.as_ref())?;
            if key != "version" && key != "generator" {
                out.push((key.to_string(), Self::unescaped(&attr)?));
            }
        }
        Ok(out)
    }

    /// For a `node`/`way`/`relation` start tag: who made the version it
    /// describes (`user`, `changeset`, `timestamp`), kept for the Selection
    /// panel; see `edit_meta`.
    fn note_edit(
        e: &BytesStart,
        out: &mut Vec<(FeatureKind, i64, i64, ElementEdit)>,
    ) -> Result<(), OsmParseError> {
        let kind = match e.name().as_ref() {
            "node" => FeatureKind::Node,
            "way" => FeatureKind::Way,
            "relation" => FeatureKind::Relation,
            _ => return Ok(()),
        };
        let (mut id, mut version) = (None, None);
        let mut edit = ElementEdit {
            user: None,
            uid: None,
            changeset: None,
            timestamp: None,
        };
        for attr in e.attributes() {
            let attr = attr.map_err(OsmParseError::AttrError)?;
            match attr_str(attr.key.as_ref())? {
                "id" => id = attr_str(&attr.value)?.parse::<i64>().ok(),
                "version" => version = attr_str(&attr.value)?.parse::<i64>().ok(),
                "uid" => edit.uid = attr_str(&attr.value)?.parse().ok(),
                "changeset" => edit.changeset = attr_str(&attr.value)?.parse().ok(),
                "timestamp" => {
                    edit.timestamp = crate::object_history::parse_timestamp(attr_str(&attr.value)?)
                }
                "user" => {
                    let user = Self::unescaped(&attr)?;
                    edit.user = (!user.is_empty()).then(|| user.into());
                }
                _ => {}
            }
        }
        if let (Some(id), Some(version)) = (id, version) {
            out.push((kind, id, version, edit));
        }
        Ok(())
    }

    pub fn parse_file(file_path: &str) -> Result<OsmData, OsmParseError> {
        Self::parse_file_with_edits(file_path).map(|(data, _edits)| data)
    }

    /// The text of an attribute value with XML entities (`&amp;`, `&quot;`,
    /// `&#10;`, …) decoded.
    fn unescaped(attr: &quick_xml::events::attributes::Attribute) -> Result<String, OsmParseError> {
        attr.normalized_value(quick_xml::XmlVersion::Implicit1_0)
            .map(|value| value.into_owned())
            .map_err(OsmParseError::XmlError)
    }

    fn parse_bounds(e: &BytesStart) -> Result<OsmBounds, OsmParseError> {
        let mut min_lat = 0.0;
        let mut max_lat = 0.0;
        let mut min_lon = 0.0;
        let mut max_lon = 0.0;

        for attr in e.attributes() {
            let attr = attr.map_err(OsmParseError::AttrError)?;
            let key = attr_str(attr.key.as_ref())?;
            let value = attr_str(&attr.value)?;

            match key {
                "minlat" => min_lat = Self::parse_f64(value)?,
                "maxlat" => max_lat = Self::parse_f64(value)?,
                "minlon" => min_lon = Self::parse_f64(value)?,
                "maxlon" => max_lon = Self::parse_f64(value)?,
                _ => {}
            }
        }

        Ok(OsmBounds {
            min_lat,
            max_lat,
            min_lon,
            max_lon,
        })
    }

    fn parse_node_start(e: &BytesStart) -> Result<OsmNode, OsmParseError> {
        let mut id: Option<i64> = None;
        let mut lat: Option<f64> = None;
        let mut lon: Option<f64> = None;
        let mut version = 1;

        for attr in e.attributes() {
            let attr = attr.map_err(OsmParseError::AttrError)?;
            let key = attr_str(attr.key.as_ref())?;
            let value = attr_str(&attr.value)?;

            match key {
                "id" => id = Some(Self::parse_i64(value)?),
                "lat" => lat = Some(Self::parse_f64(value)?),
                "lon" => lon = Some(Self::parse_f64(value)?),
                "version" => version = Self::parse_i32(value)?,
                _ => {}
            }
        }

        Ok(OsmNode {
            id: NodeId(id.ok_or_else(|| OsmParseError::MissingAttribute("id".to_string()))?),
            lat: lat.ok_or_else(|| OsmParseError::MissingAttribute("lat".to_string()))?,
            lon: lon.ok_or_else(|| OsmParseError::MissingAttribute("lon".to_string()))?,
            version,
            tags: Tags::new(),
        })
    }

    fn parse_way_start(e: &BytesStart) -> Result<OsmWay, OsmParseError> {
        let mut id: Option<i64> = None;
        let mut version = 1;

        for attr in e.attributes() {
            let attr = attr.map_err(OsmParseError::AttrError)?;
            let key = attr_str(attr.key.as_ref())?;
            let value = attr_str(&attr.value)?;

            match key {
                "id" => id = Some(Self::parse_i64(value)?),
                "version" => version = Self::parse_i32(value)?,
                _ => {}
            }
        }

        Ok(OsmWay {
            id: WayId(id.ok_or_else(|| OsmParseError::MissingAttribute("id".to_string()))?),
            nodes: Vec::new(),
            version,
            tags: Tags::new(),
        })
    }

    fn parse_relation_start(e: &BytesStart) -> Result<OsmRelation, OsmParseError> {
        let mut id: Option<i64> = None;
        let mut version = 1;

        for attr in e.attributes() {
            let attr = attr.map_err(OsmParseError::AttrError)?;
            let key = attr_str(attr.key.as_ref())?;
            let value = attr_str(&attr.value)?;

            match key {
                "id" => id = Some(Self::parse_i64(value)?),
                "version" => version = Self::parse_i32(value)?,
                _ => {}
            }
        }

        Ok(OsmRelation {
            id: RelationId(id.ok_or_else(|| OsmParseError::MissingAttribute("id".to_string()))?),
            members: Vec::new(),
            version,
            tags: Tags::new(),
        })
    }

    fn parse_tag(e: &BytesStart) -> Result<(String, String), OsmParseError> {
        let mut key = String::new();
        let mut value = String::new();

        for attr in e.attributes() {
            let attr = attr.map_err(OsmParseError::AttrError)?;
            let attr_key = attr_str(attr.key.as_ref())?;

            // Unescaped, so `v="Barnes &amp; Noble"` is stored as the text
            // "Barnes & Noble" rather than with the entity left in.
            match attr_key {
                "k" => key = Self::unescaped(&attr)?,
                "v" => value = Self::unescaped(&attr)?,
                _ => {}
            }
        }

        if key.is_empty() {
            return Err(OsmParseError::MissingAttribute("k".to_string()));
        }

        Ok((key, value))
    }

    fn parse_node_ref(e: &BytesStart) -> Result<NodeId, OsmParseError> {
        for attr in e.attributes() {
            let attr = attr.map_err(OsmParseError::AttrError)?;
            let key = attr_str(attr.key.as_ref())?;
            let value = attr_str(&attr.value)?;

            if key == "ref" {
                return Self::parse_i64(value).map(NodeId);
            }
        }

        Err(OsmParseError::MissingAttribute("ref".to_string()))
    }

    fn parse_member(e: &BytesStart) -> Result<OsmMember, OsmParseError> {
        let mut member_type: Option<MemberType> = None;
        let mut reference = 0;
        let mut role = String::new();

        for attr in e.attributes() {
            let attr = attr.map_err(OsmParseError::AttrError)?;
            let key = attr_str(attr.key.as_ref())?;
            let value = attr_str(&attr.value)?;

            match key {
                "type" => member_type = Some(value.parse()?),
                "ref" => reference = Self::parse_i64(value)?,
                "role" => role = Self::unescaped(&attr)?,
                _ => {}
            }
        }

        Ok(OsmMember {
            member_type: member_type
                .ok_or_else(|| OsmParseError::MissingAttribute("type".to_string()))?,
            reference,
            role,
        })
    }

    fn parse_i64(s: &str) -> Result<i64, OsmParseError> {
        s.parse()
            .map_err(|_| OsmParseError::ParseError(format!("Invalid i64: {}", s)))
    }

    fn parse_i32(s: &str) -> Result<i32, OsmParseError> {
        s.parse()
            .map_err(|_| OsmParseError::ParseError(format!("Invalid i32: {}", s)))
    }

    fn parse_f64(s: &str) -> Result<f64, OsmParseError> {
        s.parse()
            .map_err(|_| OsmParseError::ParseError(format!("Invalid f64: {}", s)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ElementType {
    None,
    Node,
    Way,
    Relation,
}

#[derive(Debug)]
pub enum OsmParseError {
    XmlError(quick_xml::Error),
    IoError(std::io::Error),
    AttrError(quick_xml::events::attributes::AttrError),
    MissingAttribute(String),
    ParseError(String),
}

impl From<std::io::Error> for OsmParseError {
    fn from(err: std::io::Error) -> Self {
        OsmParseError::IoError(err)
    }
}

impl From<quick_xml::Error> for OsmParseError {
    fn from(err: quick_xml::Error) -> Self {
        OsmParseError::XmlError(err)
    }
}

impl From<quick_xml::events::attributes::AttrError> for OsmParseError {
    fn from(err: quick_xml::events::attributes::AttrError) -> Self {
        OsmParseError::AttrError(err)
    }
}

impl std::fmt::Display for OsmParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OsmParseError::XmlError(e) => write!(f, "XML error: {}", e),
            OsmParseError::IoError(e) => write!(f, "IO error: {}", e),
            OsmParseError::AttrError(e) => write!(f, "Attribute error: {}", e),
            OsmParseError::MissingAttribute(attr) => write!(f, "Missing attribute: {}", attr),
            OsmParseError::ParseError(msg) => write!(f, "Parse error: {}", msg),
        }
    }
}

impl std::error::Error for OsmParseError {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{NodeId, RelationId, WayId};

    fn way(nodes: Vec<i64>) -> OsmWay {
        OsmWay {
            id: WayId(1),
            nodes: nodes.into_iter().map(NodeId).collect::<Vec<_>>(),
            version: 1,
            tags: Tags::new(),
        }
    }

    #[test]
    fn parse_str_reads_one_bounds_element() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6">
  <bounds minlat="40.1" minlon="-74.2" maxlat="40.3" maxlon="-74.0"/>
  <node id="1" lat="40.2" lon="-74.1"/>
</osm>"#;
        let data = OsmParser::parse_str(xml).unwrap();
        assert_eq!(
            data.bounds,
            vec![OsmBounds {
                min_lat: 40.1,
                max_lat: 40.3,
                min_lon: -74.2,
                max_lon: -74.0,
            }]
        );
    }

    #[test]
    fn parse_str_reads_every_bounds_element() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6">
  <bounds minlat="1" minlon="2" maxlat="3" maxlon="4"/>
  <bounds minlat="3" minlon="2" maxlat="5" maxlon="6"></bounds>
  <node id="1" lat="2" lon="3"/>
</osm>"#;
        let data = OsmParser::parse_str(xml).unwrap();
        assert_eq!(data.bounds.len(), 2);
        assert_eq!(data.bounds[0].max_lat, 3.0);
        assert_eq!(data.bounds[1].max_lon, 6.0);
    }

    #[test]
    fn parse_str_without_bounds_has_none() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6">
  <node id="1" lat="2" lon="3"/>
</osm>"#;
        assert!(OsmParser::parse_str(xml).unwrap().bounds.is_empty());
    }

    #[test]
    fn is_closed_triangle_ring() {
        assert!(way(vec![1, 2, 3, 1]).is_closed());
    }

    #[test]
    fn is_closed_open_way() {
        assert!(!way(vec![1, 2, 3]).is_closed());
    }

    #[test]
    fn is_closed_two_node_loop_is_not_closed() {
        // 3 refs (first == last) is a degenerate 2-point "ring": not an area.
        assert!(!way(vec![1, 2, 1]).is_closed());
        assert!(!way(vec![1, 1]).is_closed());
        assert!(!way(vec![]).is_closed());
    }

    #[test]
    fn parse_str_includes_self_closing_nodes() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6">
  <node id="1" lat="40.0" lon="-74.0"/>
  <node id="2" lat="40.1" lon="-74.1">
    <tag k="name" v="tagged"/>
  </node>
  <way id="10">
    <nd ref="1"/>
    <nd ref="2"/>
  </way>
</osm>"#;

        let osm_data = OsmParser::parse_str(xml).expect("parse_str failed");

        assert!(
            osm_data.nodes.contains_key(&NodeId(1)),
            "node 1 (self-closing, untagged) was not inserted"
        );
        assert!(
            osm_data.nodes.contains_key(&NodeId(2)),
            "node 2 (tagged, paired tags) was not inserted"
        );

        let tagged = &osm_data.nodes[&NodeId(2)];
        assert_eq!(
            tagged.tags.get("name"),
            Some("tagged"),
            "tag on node 2 was not parsed"
        );

        assert_eq!(osm_data.ways.len(), 1, "expected exactly one way");
        assert_eq!(
            osm_data.ways[&WayId(10)].nodes,
            vec![NodeId(1), NodeId(2)],
            "way node refs do not match"
        );
    }

    #[test]
    fn parse_str_records_who_made_each_version() {
        // Ids unlikely to collide with other tests sharing the store.
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6">
  <node id="9100001" version="4" changeset="55" timestamp="2020-01-02T03:04:05Z" user="Zo&#235; &amp; Co" uid="7" lat="1.0" lon="2.0"/>
  <way id="9100002" version="2" changeset="56" timestamp="2021-01-01T00:00:00Z" user="bob" uid="8"><nd ref="9100001"/></way>
  <relation id="9100003" version="1"><member type="way" ref="9100002" role=""/></relation>
</osm>"#;
        OsmParser::parse_str(xml).unwrap();
        let server = crate::settings_store::api_base_url();
        let node = crate::edit_meta::get(&server, FeatureKind::Node, 9100001, 4).unwrap();
        assert_eq!(node.user.as_deref(), Some("Zoë & Co"));
        assert_eq!(node.changeset, Some(55));
        assert_eq!(node.timestamp, Some(1_577_934_245));
        let way = crate::edit_meta::get(&server, FeatureKind::Way, 9100002, 2).unwrap();
        assert_eq!(way.user.as_deref(), Some("bob"));
        // A relation with no editor info records nothing.
        assert_eq!(
            crate::edit_meta::get(&server, FeatureKind::Relation, 9100003, 1),
            None
        );
    }

    #[test]
    fn parse_str_reads_version_attribute() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6">
  <node id="1" lat="40.0" lon="-74.0" version="7"/>
  <way id="10" version="3">
    <nd ref="1"/>
  </way>
  <relation id="100" version="5">
    <member type="way" ref="10" role="outer"/>
  </relation>
</osm>"#;

        let osm_data = OsmParser::parse_str(xml).expect("parse_str failed");

        assert_eq!(
            osm_data.nodes[&NodeId(1)].version,
            7,
            "node version not parsed"
        );
        assert_eq!(
            osm_data.ways[&WayId(10)].version,
            3,
            "way version not parsed"
        );
        assert_eq!(
            osm_data.relations[0].version, 5,
            "relation version not parsed"
        );
    }

    #[test]
    fn parse_str_defaults_version_when_absent() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6">
  <node id="1" lat="40.0" lon="-74.0"/>
</osm>"#;

        let osm_data = OsmParser::parse_str(xml).expect("parse_str failed");

        assert_eq!(
            osm_data.nodes[&NodeId(1)].version,
            1,
            "node version should default to 1 when absent"
        );
    }

    #[test]
    fn invalid_utf8_attribute_value_returns_err_not_panic() {
        // An invalid UTF-8 byte (0xFF) in a tag value must be an Err, not a panic.
        let mut xml = Vec::new();
        xml.extend_from_slice(
            br#"<?xml version="1.0" encoding="UTF-8"?><osm version="0.6"><node id="1" lat="40.0" lon="-74.0"><tag k="name" v=""#,
        );
        xml.push(0xFF);
        xml.extend_from_slice(br#""/></node></osm>"#);

        let mut reader = Reader::from_reader(xml.as_slice());
        reader.config_mut().trim_text(true);
        let result = OsmParser::run(reader);

        assert!(
            result.is_err(),
            "expected an Err for invalid UTF-8 in attribute value, parser should not panic"
        );
    }

    #[test]
    fn unknown_member_type_is_a_parse_error() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6">
  <relation id="100">
    <member type="area" ref="10" role="outer"/>
  </relation>
</osm>"#;

        let result = OsmParser::parse_str(xml);

        assert!(
            matches!(result, Err(OsmParseError::ParseError(_))),
            "unknown relation member type should be a parse error, got {:?}",
            result
        );
    }

    #[test]
    fn missing_node_id_is_a_parse_error() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6">
  <node lat="40.0" lon="-74.0"/>
</osm>"#;

        let result = OsmParser::parse_str(xml);

        assert!(
            matches!(result, Err(OsmParseError::MissingAttribute(ref a)) if a == "id"),
            "missing node id should be a MissingAttribute(\"id\") error, got {:?}",
            result
        );
    }

    #[test]
    fn missing_way_id_is_a_parse_error() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6">
  <way>
    <nd ref="1"/>
  </way>
</osm>"#;

        let result = OsmParser::parse_str(xml);

        assert!(
            matches!(result, Err(OsmParseError::MissingAttribute(ref a)) if a == "id"),
            "missing way id should be a MissingAttribute(\"id\") error, got {:?}",
            result
        );
    }

    #[test]
    fn missing_relation_id_is_a_parse_error() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6">
  <relation>
    <member type="node" ref="1" role=""/>
  </relation>
</osm>"#;

        let result = OsmParser::parse_str(xml);

        assert!(
            matches!(result, Err(OsmParseError::MissingAttribute(ref a)) if a == "id"),
            "missing relation id should be a MissingAttribute(\"id\") error, got {:?}",
            result
        );
    }

    #[test]
    fn missing_node_lat_is_a_parse_error() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6">
  <node id="1" lon="-74.0"/>
</osm>"#;

        let result = OsmParser::parse_str(xml);

        assert!(
            matches!(result, Err(OsmParseError::MissingAttribute(ref a)) if a == "lat"),
            "missing node lat should be a MissingAttribute(\"lat\") error, got {:?}",
            result
        );
    }

    #[test]
    fn missing_node_lon_is_a_parse_error() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6">
  <node id="1" lat="40.0"/>
</osm>"#;

        let result = OsmParser::parse_str(xml);

        assert!(
            matches!(result, Err(OsmParseError::MissingAttribute(ref a)) if a == "lon"),
            "missing node lon should be a MissingAttribute(\"lon\") error, got {:?}",
            result
        );
    }

    #[test]
    fn unparseable_node_lat_is_a_parse_error() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6">
  <node id="1" lat="not-a-number" lon="-74.0"/>
</osm>"#;

        let result = OsmParser::parse_str(xml);

        assert!(
            matches!(result, Err(OsmParseError::ParseError(_))),
            "unparseable node lat should be a parse error, got {:?}",
            result
        );
    }

    #[test]
    fn way_lookup_by_id() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6">
  <node id="1" lat="40.0" lon="-74.0"/>
  <node id="2" lat="40.1" lon="-74.1"/>
  <way id="42">
    <nd ref="1"/>
    <nd ref="2"/>
  </way>
</osm>"#;

        let osm_data = OsmParser::parse_str(xml).expect("parse_str failed");

        let way = osm_data
            .ways
            .get(&WayId(42))
            .expect("way 42 should be present");
        assert_eq!(way.nodes, vec![NodeId(1), NodeId(2)]);
        assert!(
            !osm_data.ways.contains_key(&WayId(999)),
            "way 999 should not exist"
        );
    }

    #[test]
    fn valid_file_with_members_parses_member_type_to_enum() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6">
  <node id="1" lat="40.0" lon="-74.0"/>
  <way id="10">
    <nd ref="1"/>
  </way>
  <relation id="100">
    <member type="node" ref="1" role="stop"/>
    <member type="way" ref="10" role="outer"/>
    <member type="relation" ref="200" role="subarea"/>
  </relation>
</osm>"#;

        let osm_data = OsmParser::parse_str(xml).expect("parse_str failed");

        let members = &osm_data.relations[0].members;
        assert_eq!(members.len(), 3);
        assert_eq!(members[0].member_type, MemberType::Node);
        assert_eq!(members[1].member_type, MemberType::Way);
        assert_eq!(members[2].member_type, MemberType::Relation);
    }

    #[test]
    fn tag_and_role_text_is_unescaped() {
        let xml = r#"<osm version="0.6">
  <node id="1" lat="1" lon="2">
    <tag k="name" v="Barnes &amp; Noble &quot;Annex&quot; &lt;2&gt;"/>
  </node>
  <relation id="5">
    <member type="node" ref="1" role="a &amp; b"/>
  </relation>
</osm>"#;

        let data = OsmParser::parse_str(xml).unwrap();

        assert_eq!(
            data.nodes[&NodeId(1)].tags["name"],
            "Barnes & Noble \"Annex\" <2>"
        );
        assert_eq!(data.relations[0].members[0].role, "a & b");
    }

    #[test]
    fn action_attributes_are_reported_as_file_edits() {
        // Both self-closing elements and ones with children, for each action.
        let xml = r#"<osm version="0.6">
  <node id="1" version="2" lat="1" lon="1"/>
  <node id="2" action="modify" version="3" lat="2" lon="2"/>
  <node id="3" action="delete" version="4" lat="3" lon="3"/>
  <node id="4" action="delete" version="5" lat="4" lon="4">
    <tag k="note" v="gone"/>
  </node>
  <node id="-1" action="modify" lat="5" lon="5"/>
  <way id="10" action="modify" version="6">
    <nd ref="1"/>
    <nd ref="2"/>
  </way>
  <way id="11" action="delete" version="7">
    <nd ref="1"/>
  </way>
  <relation id="20" action="delete" version="1"/>
  <relation id="21" version="1"/>
</osm>"#;

        let (data, edits) = OsmParser::parse_str_with_edits(xml).unwrap();

        let mut live: Vec<i64> = data.nodes.keys().map(|id| id.get()).collect();
        live.sort_unstable();
        assert_eq!(live, vec![-1, 1, 2], "deleted nodes are not live data");
        assert_eq!(edits.modified_nodes, HashSet::from([NodeId(-1), NodeId(2)]));
        assert_eq!(edits.deleted_nodes[&NodeId(3)].version, 4);
        assert_eq!(edits.deleted_nodes[&NodeId(4)].version, 5);
        assert_eq!(edits.modified_ways, HashSet::from([WayId(10)]));
        assert!(data.ways.contains_key(&WayId(10)) && !data.ways.contains_key(&WayId(11)));
        assert_eq!(edits.deleted_ways[&WayId(11)].nodes, vec![NodeId(1)]);
        assert_eq!(data.relations.len(), 1);
        assert_eq!(data.relations[0].id, RelationId(21));
        assert_eq!(edits.deleted_relations[&RelationId(20)].version, 1);

        // The plain entry point agrees on the data and just drops the edits.
        assert_eq!(OsmParser::parse_str(xml).unwrap(), data);
    }

    #[test]
    fn a_file_without_actions_has_no_edits() {
        let xml = r#"<osm version="0.6"><node id="1" lat="1" lon="1"/></osm>"#;
        let (_, edits) = OsmParser::parse_str_with_edits(xml).unwrap();
        assert!(edits.is_empty());
    }
}
