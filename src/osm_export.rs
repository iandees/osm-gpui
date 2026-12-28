//! Writing a layer's data as a JOSM-style `.osm` file.
//!
//! The file holds the full dataset, not a diff. Pending local edits are
//! recorded the way JOSM records them, so the file can be reopened in JOSM
//! or in this app (see `OsmParser::parse_file_with_edits`) and uploaded
//! later:
//!
//! - a modified element carries `action="modify"`;
//! - a locally created element has a negative id, `action="modify"`, and
//!   no `version`;
//! - a locally deleted element is still written, with `action="delete"`
//!   and without its tags.
//!
//! Elements also carry the `user`, `uid`, `timestamp` and `changeset` of the
//! version they are based on, where `edit_meta` knows them.
//!
//! Which elements those are comes from diffing the layer's server baseline
//! against its current data, the same way an upload is built.

use crate::ids::{NodeId, RelationId, WayId};
use crate::layers::diff::diff_osm_data;
use crate::osm::{OsmData, OsmNode, OsmRelation, OsmWay};
use crate::osm_upload::xml_escape;
use crate::selection::FeatureKind;
use crate::tags::Tags;
use std::collections::HashSet;
use std::fmt::Write as _;

/// What a layer keeps, beside its data, to write a file as it was read.
#[derive(Debug, Clone, Default)]
pub struct ExportContext {
    /// The API server whose edit metadata belongs to the data.
    pub meta_server: String,
    /// See `FileEdits::root_attrs`.
    pub root_attrs: Vec<(String, String)>,
}

/// The `action` attribute to write for an element, if any.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    None,
    Modify,
    Delete,
}

impl Action {
    fn attr(self) -> &'static str {
        match self {
            Action::None => "",
            Action::Modify => " action=\"modify\"",
            Action::Delete => " action=\"delete\"",
        }
    }
}

/// ` version="N"` for an element the server knows; nothing for a locally
/// created one (negative id), which has no server version yet.
fn version_attr(id: i64, version: i32) -> String {
    if id < 0 {
        String::new()
    } else {
        format!(" version=\"{version}\"")
    }
}

/// ` timestamp=… uid=… user=… changeset=…` for the version of an element
/// `server` sent; empty for what is not known.
fn meta_attrs(server: Option<&str>, kind: FeatureKind, id: i64, version: i32) -> String {
    let edit = server.zip(u32::try_from(version).ok());
    let Some(edit) =
        edit.and_then(|(server, version)| crate::edit_meta::get(server, kind, id, version))
    else {
        return String::new();
    };
    let mut out = String::new();
    let timestamp = edit
        .timestamp
        .and_then(|t| chrono::DateTime::from_timestamp(t, 0));
    if let Some(time) = timestamp {
        let time = time.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let _ = write!(out, " timestamp=\"{time}\"");
    }
    if let Some(uid) = edit.uid {
        let _ = write!(out, " uid=\"{uid}\"");
    }
    if let Some(user) = &edit.user {
        let _ = write!(out, " user=\"{}\"", xml_escape(user));
    }
    if let Some(changeset) = edit.changeset {
        let _ = write!(out, " changeset=\"{changeset}\"");
    }
    out
}

/// `<tag>` children in key order, so output is deterministic.
fn write_tags(out: &mut String, tags: &Tags) {
    for (key, value) in tags.sorted() {
        let _ = writeln!(
            out,
            "    <tag k=\"{}\" v=\"{}\"/>",
            xml_escape(key),
            xml_escape(value)
        );
    }
}

fn write_node(out: &mut String, node: &OsmNode, action: Action, server: Option<&str>) {
    let _ = write!(
        out,
        "  <node id=\"{}\"{}{}{} visible=\"true\" lat=\"{}\" lon=\"{}\"",
        node.id,
        action.attr(),
        version_attr(node.id.get(), node.version),
        meta_attrs(server, FeatureKind::Node, node.id.get(), node.version),
        node.lat,
        node.lon
    );
    if node.tags.is_empty() || action == Action::Delete {
        out.push_str("/>\n");
    } else {
        out.push_str(">\n");
        write_tags(out, &node.tags);
        out.push_str("  </node>\n");
    }
}

fn write_way(out: &mut String, way: &OsmWay, action: Action, server: Option<&str>) {
    let _ = writeln!(
        out,
        "  <way id=\"{}\"{}{}{} visible=\"true\">",
        way.id,
        action.attr(),
        version_attr(way.id.get(), way.version),
        meta_attrs(server, FeatureKind::Way, way.id.get(), way.version)
    );
    for node_ref in &way.nodes {
        let _ = writeln!(out, "    <nd ref=\"{node_ref}\"/>");
    }
    if action != Action::Delete {
        write_tags(out, &way.tags);
    }
    out.push_str("  </way>\n");
}

fn write_relation(out: &mut String, relation: &OsmRelation, action: Action, server: Option<&str>) {
    let _ = writeln!(
        out,
        "  <relation id=\"{}\"{}{}{} visible=\"true\">",
        relation.id,
        action.attr(),
        version_attr(relation.id.get(), relation.version),
        meta_attrs(
            server,
            FeatureKind::Relation,
            relation.id.get(),
            relation.version
        )
    );
    for member in &relation.members {
        let _ = writeln!(
            out,
            "    <member type=\"{}\" ref=\"{}\" role=\"{}\"/>",
            member.member_type,
            member.reference,
            xml_escape(&member.role)
        );
    }
    if action != Action::Delete {
        write_tags(out, &relation.tags);
    }
    out.push_str("  </relation>\n");
}

/// Serialize a layer as a JOSM-style `.osm` document: everything in
/// `current`, plus the elements deleted since `original` (the server
/// baseline), with `action` attributes marking the pending edits. Elements
/// are written in id order within each kind. Carries no edit metadata; see
/// [`to_osm_xml_with_diff`].
pub fn to_osm_xml(original: &OsmData, current: &OsmData) -> String {
    let diff = diff_osm_data(original, current);
    to_osm_xml_with_diff(original, current, &diff, None)
}

/// [`to_osm_xml`] for a caller that already computed
/// `diff_osm_data(original, current)` (the autosave counts its edits from the
/// same diff, and on a large layer the diff is not free). `context` adds the
/// edit metadata and the `<osm>` attributes.
pub fn to_osm_xml_with_diff(
    original: &OsmData,
    current: &OsmData,
    diff: &crate::layers::diff::LayerDiff,
    context: Option<&ExportContext>,
) -> String {
    let server = context.map(|c| c.meta_server.as_str());
    let changed_nodes: HashSet<NodeId> = diff
        .created_nodes
        .iter()
        .chain(&diff.modified_nodes)
        .map(|n| n.id)
        .collect();
    let changed_ways: HashSet<WayId> = diff
        .created_ways
        .iter()
        .chain(&diff.modified_ways)
        .map(|w| w.id)
        .collect();

    let changed_relations: HashSet<RelationId> = diff
        .created_relations
        .iter()
        .chain(&diff.modified_relations)
        .map(|r| r.id)
        .collect();

    let mut out = String::new();
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    let _ = write!(
        out,
        "<osm version=\"0.6\" generator=\"{}\"",
        xml_escape(crate::CREATED_BY)
    );
    for (key, value) in context.iter().flat_map(|c| &c.root_attrs) {
        let _ = write!(out, " {key}=\"{}\"", xml_escape(value));
    }
    out.push_str(">\n");
    // One `<bounds>` per downloaded rectangle, so the known area survives a
    // save and reload. (Uploads use osmChange, which has none.)
    for bounds in &current.bounds {
        let _ = writeln!(
            out,
            "  <bounds minlat=\"{}\" minlon=\"{}\" maxlat=\"{}\" maxlon=\"{}\"/>",
            bounds.min_lat, bounds.min_lon, bounds.max_lat, bounds.max_lon
        );
    }

    // Live and deleted elements interleaved in id order.
    let mut nodes: Vec<(&OsmNode, Action)> = current
        .nodes
        .values()
        .map(|node| {
            let action = if changed_nodes.contains(&node.id) {
                Action::Modify
            } else {
                Action::None
            };
            (node, action)
        })
        .chain(
            diff.deleted_node_ids
                .iter()
                .filter_map(|(id, _)| original.nodes.get(id))
                .map(|node| (node, Action::Delete)),
        )
        .collect();
    nodes.sort_by_key(|(node, _)| node.id);
    for (node, action) in nodes {
        write_node(&mut out, node, action, server);
    }

    let mut ways: Vec<(&OsmWay, Action)> = current
        .ways
        .values()
        .map(|way| {
            let action = if changed_ways.contains(&way.id) {
                Action::Modify
            } else {
                Action::None
            };
            (way, action)
        })
        .chain(
            diff.deleted_way_ids
                .iter()
                .filter_map(|(id, _)| original.ways.get(id))
                .map(|way| (way, Action::Delete)),
        )
        .collect();
    ways.sort_by_key(|(way, _)| way.id);
    for (way, action) in ways {
        write_way(&mut out, way, action, server);
    }

    let mut relations: Vec<(&OsmRelation, Action)> = current
        .relations
        .iter()
        .map(|relation| {
            let action = if changed_relations.contains(&relation.id) {
                Action::Modify
            } else {
                Action::None
            };
            (relation, action)
        })
        .chain(
            diff.deleted_relation_ids
                .iter()
                .filter_map(|(id, _)| original.relations.iter().find(|r| r.id == *id))
                .map(|relation| (relation, Action::Delete)),
        )
        .collect();
    relations.sort_by_key(|(relation, _)| relation.id);
    for (relation, action) in relations {
        write_relation(&mut out, relation, action, server);
    }

    out.push_str("</osm>\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layers::diff::{baseline_for_loaded_file, LayerDiff};
    use crate::osm::{MemberType, OsmMember, OsmParser};

    fn tags(pairs: &[(&str, &str)]) -> Tags {
        Tags::from(pairs)
    }

    fn node(id: i64, lat: f64, lon: f64, version: i32, t: &[(&str, &str)]) -> OsmNode {
        OsmNode {
            id: NodeId(id),
            lat,
            lon,
            version,
            tags: tags(t),
        }
    }

    fn way(id: i64, nodes: Vec<i64>, version: i32, t: &[(&str, &str)]) -> OsmWay {
        OsmWay {
            id: WayId(id),
            nodes: nodes.into_iter().map(NodeId).collect::<Vec<_>>(),
            version,
            tags: tags(t),
        }
    }

    fn data(nodes: Vec<OsmNode>, ways: Vec<OsmWay>) -> OsmData {
        OsmData {
            nodes: nodes.into_iter().map(|n| (n.id, n)).collect(),
            ways: ways.into_iter().map(|w| (w.id, w)).collect(),
            relations: Vec::new(),
            bounds: Vec::new(),
        }
    }

    /// A baseline with three nodes and a way, and a current state where
    /// node 2 moved, node 3 was deleted, and node -1 and way -1 were added.
    fn edited() -> (OsmData, OsmData) {
        let original = data(
            vec![
                node(
                    1,
                    40.5,
                    -74.25,
                    3,
                    &[("amenity", "cafe"), ("name", "A & B")],
                ),
                node(2, 40.0, -74.0, 5, &[]),
                node(3, 41.0, -75.0, 2, &[("note", "gone")]),
            ],
            vec![way(10, vec![1, 2], 4, &[("highway", "path")])],
        );
        let mut current = original.clone();
        current.nodes.get_mut(&NodeId(2)).unwrap().lat = 40.125;
        current.nodes.remove(&NodeId(3));
        current
            .nodes
            .insert(NodeId(-1), node(-1, 42.0, -76.0, 1, &[]));
        current
            .ways
            .insert(WayId(-1), way(-1, vec![2, -1], 1, &[("building", "yes")]));
        (original, current)
    }

    #[test]
    fn writes_each_kind_of_element_with_the_right_action() {
        let (original, current) = edited();
        let xml = to_osm_xml(&original, &current);

        let expected_body = concat!(
            // Created: negative id, action, no version.
            "  <node id=\"-1\" action=\"modify\" visible=\"true\" lat=\"42\" lon=\"-76\"/>\n",
            // Untouched, with tags in key order and escaped.
            "  <node id=\"1\" version=\"3\" visible=\"true\" lat=\"40.5\" lon=\"-74.25\">\n",
            "    <tag k=\"amenity\" v=\"cafe\"/>\n",
            "    <tag k=\"name\" v=\"A &amp; B\"/>\n",
            "  </node>\n",
            // Modified: action plus the base version.
            "  <node id=\"2\" action=\"modify\" version=\"5\" visible=\"true\" lat=\"40.125\" lon=\"-74\"/>\n",
            // Deleted: still written, without its tags.
            "  <node id=\"3\" action=\"delete\" version=\"2\" visible=\"true\" lat=\"41\" lon=\"-75\"/>\n",
            "  <way id=\"-1\" action=\"modify\" visible=\"true\">\n",
            "    <nd ref=\"2\"/>\n",
            "    <nd ref=\"-1\"/>\n",
            "    <tag k=\"building\" v=\"yes\"/>\n",
            "  </way>\n",
            "  <way id=\"10\" version=\"4\" visible=\"true\">\n",
            "    <nd ref=\"1\"/>\n",
            "    <nd ref=\"2\"/>\n",
            "    <tag k=\"highway\" v=\"path\"/>\n",
            "  </way>\n",
            "</osm>\n",
        );
        assert!(xml.ends_with(expected_body), "unexpected output:\n{xml}");
        assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<osm version=\"0.6\""));
    }

    #[test]
    fn unedited_data_has_no_action_attributes() {
        let (original, _) = edited();
        let xml = to_osm_xml(&original, &original);
        assert!(!xml.contains("action="), "{xml}");
    }

    #[test]
    fn exported_edits_survive_a_round_trip_through_the_parser() {
        let (original, current) = edited();
        let xml = to_osm_xml(&original, &current);

        let (reloaded, edits) = OsmParser::parse_str_with_edits(&xml).unwrap();
        // The reloaded data is the current state, tag text intact.
        assert_eq!(reloaded.nodes, current.nodes);
        assert_eq!(reloaded.ways, current.ways);
        assert_eq!(reloaded.nodes[&NodeId(1)].tags["name"], "A & B");

        // And the reconstructed baseline yields the same pending upload.
        let baseline = baseline_for_loaded_file(&reloaded, &edits);
        let before = diff_osm_data(&original, &current);
        let after = diff_osm_data(&baseline, &reloaded);
        assert_eq!(after.counts(), before.counts());
        assert_eq!(after.deleted_node_ids, before.deleted_node_ids);
        assert_eq!(after.modified_nodes, before.modified_nodes);

        // Exporting the reloaded layer again is byte-for-byte stable.
        assert_eq!(to_osm_xml(&baseline, &reloaded), xml);
    }

    #[test]
    fn a_membership_edit_is_exported_as_modify_and_restored_on_reopen() {
        let relation = |members: &[(i64, &str)]| OsmRelation {
            id: RelationId(5),
            members: members
                .iter()
                .map(|&(reference, role)| OsmMember {
                    member_type: MemberType::Way,
                    reference,
                    role: role.to_string(),
                })
                .collect(),
            version: 2,
            tags: tags(&[("type", "route")]),
        };
        let mut original = data(
            vec![node(1, 1.0, 1.0, 1, &[]), node(2, 2.0, 2.0, 1, &[])],
            vec![way(10, vec![1, 2], 1, &[]), way(-1, vec![1, 2], 1, &[])],
        );
        original.ways.remove(&WayId(-1));
        original.relations.push(relation(&[(10, "forward")]));
        let mut current = original.clone();
        current
            .ways
            .insert(WayId(-1), way(-1, vec![2, 1], 1, &[("name", "new half")]));
        current.relations[0] = relation(&[(10, "forward"), (-1, "forward")]);

        let xml = to_osm_xml(&original, &current);
        assert!(
            xml.contains(concat!(
                "  <relation id=\"5\" action=\"modify\" version=\"2\" visible=\"true\">\n",
                "    <member type=\"way\" ref=\"10\" role=\"forward\"/>\n",
                "    <member type=\"way\" ref=\"-1\" role=\"forward\"/>\n",
                "    <tag k=\"type\" v=\"route\"/>\n",
                "  </relation>\n",
            )),
            "{xml}"
        );

        let (reloaded, edits) = OsmParser::parse_str_with_edits(&xml).unwrap();
        assert_eq!(edits.modified_relations, HashSet::from([RelationId(5)]));
        assert_eq!(reloaded.relations, current.relations);

        // The reopened layer still has the relation edit pending, with the
        // same base version, and re-exports byte for byte.
        let baseline = baseline_for_loaded_file(&reloaded, &edits);
        let diff = diff_osm_data(&baseline, &reloaded);
        assert_eq!(diff.modified_relations, current.relations);
        assert_eq!(diff.modified_relations[0].version, 2);
        assert_eq!(to_osm_xml(&baseline, &reloaded), xml);

        // An untouched relation carries no action.
        let plain = to_osm_xml(&original, &original);
        assert!(
            plain.contains("<relation id=\"5\" version=\"2\""),
            "{plain}"
        );
    }

    #[test]
    fn created_and_deleted_relations_round_trip_through_a_file() {
        let relation = |id: i64, version: i32, members: &[(MemberType, i64)]| OsmRelation {
            id: RelationId(id),
            version,
            tags: tags(&[("type", "route")]),
            members: members
                .iter()
                .map(|&(member_type, reference)| OsmMember {
                    member_type,
                    reference,
                    role: "r".to_string(),
                })
                .collect(),
        };
        let mut original = data(vec![node(1, 1.0, 1.0, 1, &[])], vec![]);
        original
            .relations
            .push(relation(5, 2, &[(MemberType::Node, 1)]));
        original
            .relations
            .push(relation(6, 3, &[(MemberType::Node, 1)]));
        let mut current = original.clone();
        current.relations.remove(1); // delete 6
        current
            .relations
            .push(relation(-1, 0, &[(MemberType::Relation, 5)]));
        current.relations.push(relation(
            -2,
            0,
            &[(MemberType::Relation, -1), (MemberType::Node, 1)],
        ));

        let xml = to_osm_xml(&original, &current);
        assert!(
            xml.contains("  <relation id=\"-1\" action=\"modify\" visible=\"true\">\n"),
            "{xml}"
        );
        assert!(
            xml.contains("  <relation id=\"-2\" action=\"modify\" visible=\"true\">\n"),
            "{xml}"
        );
        assert!(
            xml.contains(
                "  <relation id=\"6\" action=\"delete\" version=\"3\" visible=\"true\">\n"
            ),
            "{xml}"
        );
        assert!(xml.contains("<relation id=\"5\" version=\"2\""), "{xml}");

        let (reloaded, edits) = OsmParser::parse_str_with_edits(&xml).unwrap();
        assert_eq!(
            edits.deleted_relations.keys().copied().collect::<Vec<_>>(),
            [RelationId(6)]
        );
        assert!(reloaded.relations.iter().all(|r| r.id != RelationId(6)));

        let baseline = baseline_for_loaded_file(&reloaded, &edits);
        let diff = diff_osm_data(&baseline, &reloaded);
        let mut created: Vec<i64> = diff.created_relations.iter().map(|r| r.id.get()).collect();
        created.sort_unstable();
        assert_eq!(created, vec![-2, -1]);
        assert_eq!(diff.deleted_relation_ids, vec![(RelationId(6), 3)]);
        assert!(diff.modified_relations.is_empty());
        assert_eq!(diff.counts(), (2, 0, 1));
        assert_eq!(to_osm_xml(&baseline, &reloaded), xml);
    }

    #[test]
    fn line_breaks_and_tabs_in_tag_values_survive_as_character_references() {
        let current = data(
            vec![node(
                1,
                1.0,
                2.0,
                1,
                &[("note", "line one\nline two\tend\r")],
            )],
            vec![],
        );
        let xml = to_osm_xml(&current, &current);
        // A literal line break would be read back as a space by any
        // conforming XML parser (JOSM, the OSM server).
        assert!(
            xml.contains("v=\"line one&#10;line two&#9;end&#13;\""),
            "{xml}"
        );
        let (reloaded, _) = OsmParser::parse_str_with_edits(&xml).unwrap();
        assert_eq!(
            reloaded.nodes[&NodeId(1)].tags["note"],
            "line one\nline two\tend\r"
        );
    }

    #[test]
    fn several_bounds_round_trip_in_order() {
        let mut current = data(vec![node(1, 1.0, 2.0, 1, &[])], vec![]);
        current.bounds = vec![
            crate::osm::OsmBounds {
                min_lat: 1.0,
                max_lat: 2.0,
                min_lon: 3.0,
                max_lon: 4.0,
            },
            crate::osm::OsmBounds {
                min_lat: 2.0,
                max_lat: 3.0,
                min_lon: 3.5,
                max_lon: 5.0,
            },
        ];
        let xml = to_osm_xml(&current, &current);
        assert_eq!(xml.matches("<bounds ").count(), 2);
        let (reloaded, _) = OsmParser::parse_str_with_edits(&xml).unwrap();
        assert_eq!(reloaded.bounds, current.bounds);
    }

    #[test]
    fn no_bounds_are_written_when_none_are_known() {
        let current = data(vec![node(1, 1.0, 2.0, 1, &[])], vec![]);
        assert!(!to_osm_xml(&current, &current).contains("<bounds"));
    }

    #[test]
    fn relations_and_bounds_are_carried_through() {
        let mut current = data(vec![node(1, 1.0, 2.0, 1, &[])], vec![]);
        current.bounds = vec![crate::osm::OsmBounds {
            min_lat: 1.0,
            max_lat: 2.0,
            min_lon: 3.0,
            max_lon: 4.0,
        }];
        current.relations.push(OsmRelation {
            id: RelationId(7),
            members: vec![OsmMember {
                member_type: MemberType::Node,
                reference: 1,
                role: "stop \"A\"".to_string(),
            }],
            version: 2,
            tags: tags(&[("type", "route")]),
        });

        let xml = to_osm_xml(&current, &current);

        assert!(xml.contains("  <bounds minlat=\"1\" minlon=\"3\" maxlat=\"2\" maxlon=\"4\"/>\n"));
        assert!(xml.contains(concat!(
            "  <relation id=\"7\" version=\"2\" visible=\"true\">\n",
            "    <member type=\"node\" ref=\"1\" role=\"stop &quot;A&quot;\"/>\n",
            "    <tag k=\"type\" v=\"route\"/>\n",
            "  </relation>\n",
        )));
        let (reloaded, _) = OsmParser::parse_str_with_edits(&xml).unwrap();
        assert_eq!(reloaded, current);
    }

    #[test]
    fn a_precomputed_diff_gives_the_same_document_as_to_osm_xml() {
        let (original, current) = edited();
        let diff = diff_osm_data(&original, &current);
        assert_eq!(
            to_osm_xml_with_diff(&original, &current, &diff, None),
            to_osm_xml(&original, &current)
        );
    }

    #[test]
    fn an_empty_diff_marks_nothing_and_leaves_out_deleted_elements() {
        let (original, current) = edited();
        let xml = to_osm_xml_with_diff(&original, &current, &LayerDiff::default(), None);
        assert!(!xml.contains("action="), "{xml}");
        assert!(!xml.contains("id=\"3\""), "the deleted node is not written");
        assert!(xml.contains("<node id=\"2\" version=\"5\" visible=\"true\" lat=\"40.125\""));
        assert!(xml.contains("<node id=\"-1\" visible=\"true\""), "{xml}");
    }

    #[test]
    fn the_diff_decides_which_elements_are_marked_modified() {
        let (original, _) = edited();
        let diff = LayerDiff {
            modified_nodes: vec![original.nodes[&NodeId(2)].clone()],
            modified_ways: vec![original.ways[&WayId(10)].clone()],
            ..Default::default()
        };
        let xml = to_osm_xml_with_diff(&original, &original, &diff, None);
        assert!(
            xml.contains("<node id=\"2\" action=\"modify\" version=\"5\""),
            "{xml}"
        );
        assert!(
            xml.contains("<way id=\"10\" action=\"modify\" version=\"4\""),
            "{xml}"
        );
        assert!(xml.contains("<node id=\"1\" version=\"3\""), "{xml}");
        assert_eq!(xml.matches("action=").count(), 2, "{xml}");
    }

    #[test]
    fn a_deleted_id_the_baseline_does_not_hold_is_not_written() {
        let (original, current) = edited();
        let diff = LayerDiff {
            deleted_node_ids: vec![(NodeId(99), 1)],
            deleted_way_ids: vec![(WayId(98), 1)],
            deleted_relation_ids: vec![(RelationId(97), 1)],
            ..Default::default()
        };
        let xml = to_osm_xml_with_diff(&original, &current, &diff, None);
        for id in ["id=\"99\"", "id=\"98\"", "id=\"97\""] {
            assert!(!xml.contains(id), "{id} in {xml}");
        }
        assert!(!xml.contains("action=\"delete\""));
    }

    #[test]
    fn deleted_and_live_elements_are_interleaved_in_id_order() {
        let original = data(
            vec![
                node(1, 1.0, 1.0, 1, &[]),
                node(2, 2.0, 2.0, 1, &[("note", "x")]),
                node(3, 3.0, 3.0, 1, &[]),
            ],
            vec![
                way(10, vec![1, 3], 1, &[]),
                way(11, vec![1, 2], 1, &[("highway", "path")]),
                way(12, vec![2, 3], 1, &[]),
            ],
        );
        let mut current = original.clone();
        current.ways.remove(&WayId(11));
        current.nodes.remove(&NodeId(2));
        current.ways.get_mut(&WayId(12)).unwrap().nodes = vec![NodeId(3)];
        let xml = to_osm_xml(&original, &current);
        let at = |needle: &str| {
            xml.find(needle)
                .unwrap_or_else(|| panic!("{needle} in {xml}"))
        };
        assert!(at("<node id=\"1\"") < at("<node id=\"2\" action=\"delete\""));
        assert!(at("<node id=\"2\" action=\"delete\"") < at("<node id=\"3\""));
        assert!(at("<way id=\"10\"") < at("<way id=\"11\" action=\"delete\""));
        assert!(at("<way id=\"11\" action=\"delete\"") < at("<way id=\"12\" action=\"modify\""));
    }

    #[test]
    fn a_deleted_node_and_way_are_written_without_their_tags() {
        let original = data(
            vec![
                node(1, 1.0, 1.0, 2, &[("amenity", "cafe")]),
                node(2, 2.0, 2.0, 2, &[]),
            ],
            vec![way(10, vec![1, 2], 3, &[("highway", "path")])],
        );
        let current = data(vec![node(2, 2.0, 2.0, 2, &[])], vec![]);
        let xml = to_osm_xml(&original, &current);
        assert!(
            xml.contains("  <node id=\"1\" action=\"delete\" version=\"2\" visible=\"true\" lat=\"1\" lon=\"1\"/>\n"),
            "{xml}"
        );
        assert!(
            xml.contains(concat!(
                "  <way id=\"10\" action=\"delete\" version=\"3\" visible=\"true\">\n",
                "    <nd ref=\"1\"/>\n",
                "    <nd ref=\"2\"/>\n",
                "  </way>\n",
            )),
            "{xml}"
        );
        assert!(!xml.contains("<tag"), "{xml}");
    }

    #[test]
    fn a_deleted_relation_is_written_without_its_tags() {
        let relation = OsmRelation {
            id: RelationId(6),
            version: 3,
            tags: tags(&[("type", "route"), ("route", "bus")]),
            members: vec![OsmMember {
                member_type: MemberType::Node,
                reference: 1,
                role: "stop".to_string(),
            }],
        };
        let mut original = data(vec![node(1, 1.0, 1.0, 1, &[])], vec![]);
        original.relations.push(relation);
        let mut current = original.clone();
        current.relations.clear();
        let xml = to_osm_xml(&original, &current);
        assert!(
            xml.contains("<relation id=\"6\" action=\"delete\""),
            "{xml}"
        );
        assert!(!xml.contains("<tag"), "{xml}");
    }

    #[test]
    fn a_deleted_relation_keeps_its_members_like_a_deleted_way_keeps_its_nodes() {
        let relation = |id: i64| OsmRelation {
            id: RelationId(id),
            version: 3,
            tags: tags(&[("type", "route")]),
            members: vec![
                OsmMember {
                    member_type: MemberType::Node,
                    reference: 1,
                    role: "stop".to_string(),
                },
                OsmMember {
                    member_type: MemberType::Way,
                    reference: 10,
                    role: "".to_string(),
                },
            ],
        };
        let mut original = data(
            vec![node(1, 1.0, 1.0, 1, &[]), node(2, 2.0, 2.0, 1, &[])],
            vec![way(10, vec![1, 2], 1, &[])],
        );
        original.relations.push(relation(6));
        let mut current = original.clone();
        current.relations.clear();
        let xml = to_osm_xml(&original, &current);
        assert!(
            xml.contains(concat!(
                "  <relation id=\"6\" action=\"delete\" version=\"3\" visible=\"true\">\n",
                "    <member type=\"node\" ref=\"1\" role=\"stop\"/>\n",
                "    <member type=\"way\" ref=\"10\" role=\"\"/>\n",
                "  </relation>\n",
            )),
            "{xml}"
        );
    }

    #[test]
    fn modified_and_unmodified_relations_keep_their_tags_and_members() {
        let relation = |id: i64, role: &str| OsmRelation {
            id: RelationId(id),
            version: 2,
            tags: tags(&[("type", "route")]),
            members: vec![OsmMember {
                member_type: MemberType::Node,
                reference: 1,
                role: role.to_string(),
            }],
        };
        let mut original = data(vec![node(1, 1.0, 1.0, 1, &[])], vec![]);
        original.relations.push(relation(5, "a"));
        original.relations.push(relation(6, "a"));
        let mut current = original.clone();
        current.relations[0].members[0].role = "b".to_string();
        let xml = to_osm_xml(&original, &current);
        for (header, role) in [
            (
                "  <relation id=\"5\" action=\"modify\" version=\"2\" visible=\"true\">\n",
                "b",
            ),
            (
                "  <relation id=\"6\" version=\"2\" visible=\"true\">\n",
                "a",
            ),
        ] {
            let body = format!(
                "{header}    <member type=\"node\" ref=\"1\" role=\"{role}\"/>\n    <tag k=\"type\" v=\"route\"/>\n  </relation>\n"
            );
            assert!(xml.contains(&body), "{xml}");
        }
    }

    #[test]
    fn a_modified_relation_keeps_its_server_version_and_a_created_one_has_none() {
        let relation = |id: i64, version: i32, role: &str| OsmRelation {
            id: RelationId(id),
            version,
            tags: tags(&[("type", "route")]),
            members: vec![OsmMember {
                member_type: MemberType::Node,
                reference: 1,
                role: role.to_string(),
            }],
        };
        let mut original = data(vec![node(1, 1.0, 1.0, 1, &[])], vec![]);
        original.relations.push(relation(5, 4, "a"));
        let mut current = original.clone();
        current.relations[0].members[0].role = "b".to_string();
        current.relations.push(relation(-3, 1, "c"));
        let xml = to_osm_xml(&original, &current);
        assert!(
            xml.contains("<relation id=\"5\" action=\"modify\" version=\"4\" visible=\"true\">"),
            "{xml}"
        );
        assert!(
            xml.contains("<relation id=\"-3\" action=\"modify\" visible=\"true\">"),
            "{xml}"
        );
    }

    /// A raw control character in an attribute would make the file
    /// unparseable; the writer must never emit one, and legal text must
    /// survive the write/parse round trip unchanged.
    #[test]
    fn control_characters_never_reach_the_file_and_legal_text_round_trips() {
        let legal = "Caf\u{e9} \u{1F600} & <b> \"q\" 'a'\nline\ttab\r";
        let d = data(
            vec![node(
                1,
                1.0,
                2.0,
                1,
                &[
                    ("name", "a\u{1}b\u{0}c\u{B}\u{1F}\u{FFFE}\u{FFFF}d"),
                    ("note", legal),
                ],
            )],
            vec![],
        );
        let xml = to_osm_xml(&d, &d);
        assert!(
            xml.chars().all(crate::osm_upload::is_xml_legal_char),
            "illegal character written: {xml:?}"
        );
        let parsed = OsmParser::parse_str(&xml).expect("output parses");
        let t = &parsed.nodes[&NodeId(1)].tags;
        assert_eq!(t.get("name"), Some("abcd"));
        assert_eq!(t.get("note"), Some(legal));
    }

    /// A raw control character left by an older build must not panic the
    /// parser (it may reject the file).
    #[test]
    fn parsing_a_raw_control_character_does_not_panic() {
        let xml = "<?xml version=\"1.0\"?>\n<osm version=\"0.6\">\n  <node id=\"1\" version=\"1\" lat=\"1\" lon=\"2\"><tag k=\"name\" v=\"a\u{1}b\"/></node>\n</osm>\n";
        let r = OsmParser::parse_str(xml);
        eprintln!("raw control char parse result ok={}", r.is_ok());
    }

    #[test]
    fn root_attributes_survive_a_round_trip() {
        let file = "<osm version=\"0.6\" generator=\"JOSM\" upload=\"never\" note=\"A &amp; B\">\n</osm>\n";
        let (data, edits) = OsmParser::parse_str_with_edits(file).unwrap();
        let context = ExportContext {
            meta_server: String::new(),
            root_attrs: edits.root_attrs,
        };
        let diff = diff_osm_data(&data, &data);
        let xml = to_osm_xml_with_diff(&data, &data, &diff, Some(&context));
        assert!(
            xml.contains(" upload=\"never\" note=\"A &amp; B\">"),
            "{xml}"
        );
        // Ours, not the file's.
        assert!(!xml.contains("JOSM"), "{xml}");
    }

    #[test]
    fn edit_metadata_survives_a_round_trip() {
        let server = crate::settings_store::api_base_url();
        let file = concat!(
            "<osm version=\"0.6\">\n",
            "  <node id=\"8800001\" version=\"4\" timestamp=\"2020-02-03T04:05:06Z\" uid=\"42\" ",
            "user=\"A &amp; B\" changeset=\"77\" lat=\"1\" lon=\"2\"/>\n",
            "  <way id=\"8800002\" version=\"2\" uid=\"43\" user=\"c\" changeset=\"78\">\n",
            "    <nd ref=\"8800001\"/>\n",
            "  </way>\n",
            "  <relation id=\"8800003\" version=\"1\" timestamp=\"2021-01-01T00:00:00Z\">\n",
            "    <member type=\"way\" ref=\"8800002\" role=\"\"/>\n",
            "  </relation>\n",
            "</osm>\n",
        );
        let (data, _) = OsmParser::parse_str_with_edits(file).unwrap();
        let mut moved = data.clone();
        moved.nodes.get_mut(&NodeId(8800001)).unwrap().lat = 1.5;
        let diff = diff_osm_data(&data, &moved);
        let xml = to_osm_xml_with_diff(
            &data,
            &moved,
            &diff,
            Some(&ExportContext {
                meta_server: server,
                root_attrs: Vec::new(),
            }),
        );
        // A modified element keeps what its base version carried.
        for expected in [
            "action=\"modify\" version=\"4\" timestamp=\"2020-02-03T04:05:06Z\" uid=\"42\" user=\"A &amp; B\" changeset=\"77\"",
            "<way id=\"8800002\" version=\"2\" uid=\"43\" user=\"c\" changeset=\"78\" visible",
            "<relation id=\"8800003\" version=\"1\" timestamp=\"2021-01-01T00:00:00Z\" visible",
        ] {
            assert!(xml.contains(expected), "{expected} not in {xml}");
        }
    }
}
