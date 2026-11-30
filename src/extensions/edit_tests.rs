//! `extensions::edit`: an extension's edit operations against a real layer.

use std::sync::Arc;

use crate::coordinates::LatLon;
use crate::edit_ops::Recording;
use crate::extensions::edit::{apply_ops, Handles};
use crate::extensions::runtime::{
    EditOp, FeatureKind as K, FeatureRef as R, LatLon as L, Member, NewNode, NewWay, NodeMove,
    RelationMembers, TagEdit, WayNodes,
};
use crate::ids::{NodeId, RelationId, WayId};
use crate::layers::osm_layer::OsmLayer;
use crate::layers::{EditableLayer, LayerId};
use crate::osm::{MemberType, OsmData, OsmMember, OsmNode, OsmRelation, OsmWay};
use crate::tags::Tags;

fn layer() -> OsmLayer {
    let mut d = OsmData::default();
    for (id, lat, lon) in [(1, 0.0, 0.0), (2, 0.0, 1.0), (3, 1.0, 1.0)] {
        d.nodes.insert(
            NodeId(id),
            OsmNode {
                id: NodeId(id),
                lat,
                lon,
                version: 1,
                tags: Tags::new(),
            },
        );
    }
    d.ways.insert(
        WayId(10),
        OsmWay {
            id: WayId(10),
            nodes: vec![NodeId(1), NodeId(2), NodeId(3), NodeId(1)],
            version: 1,
            tags: Tags::from_pairs([
                ("building".to_string(), "yes".to_string()),
                ("height".to_string(), "10".to_string()),
            ]),
        },
    );
    OsmLayer::new_with_data(LayerId(1), "L", Arc::new(d))
}

fn tag(k: &str, v: &str) -> (String, String) {
    (k.to_string(), v.to_string())
}

fn way_tags(layer: &OsmLayer, id: i64) -> Tags {
    layer
        .feature_tags(&crate::selection::FeatureRef {
            layer_id: LayerId(1),
            kind: crate::selection::FeatureKind::Way,
            id,
        })
        .unwrap()
}

#[test]
fn tags_are_replaced_as_a_set_and_nodes_move() {
    let mut layer = layer();
    let mut rec = Recording::new(LayerId(1), &mut layer);
    let mut handles = Handles::new();
    apply_ops(
        &mut rec,
        &[
            EditOp::SetTags(TagEdit {
                target: R {
                    kind: K::Way,
                    id: 10,
                },
                tags: vec![tag("building", "yes"), tag("building:levels", "3")],
            }),
            EditOp::MoveNodes(vec![NodeMove {
                id: 1,
                at: L { lat: 0.5, lon: 0.5 },
            }]),
        ],
        &mut handles,
    )
    .unwrap();
    assert!(!rec.into_ops().is_empty());
    let tags = way_tags(&layer, 10);
    assert_eq!(tags.get("height"), None, "a tag left out is removed");
    assert_eq!(tags.get("building:levels"), Some("3"));
    assert_eq!(layer.node_lat_lon(NodeId(1)), Some(LatLon::new(0.5, 0.5)));
}

#[test]
fn handles_name_new_features_for_later_operations() {
    let mut layer = layer();
    let mut rec = Recording::new(LayerId(1), &mut layer);
    let mut handles = Handles::new();
    let corner = |handle, lat, lon| {
        EditOp::CreateNode(NewNode {
            handle,
            at: L { lat, lon },
            tags: vec![],
        })
    };
    apply_ops(
        &mut rec,
        &[
            corner(-1, 2.0, 2.0),
            corner(-2, 2.0, 3.0),
            corner(-3, 3.0, 3.0),
            EditOp::CreateWay(NewWay {
                handle: -4,
                nodes: vec![-1, -2, -3, -1],
                tags: vec![tag("building:part", "yes")],
            }),
        ],
        &mut handles,
    )
    .unwrap();
    let way = WayId(handles[&-4]);
    let ids: Vec<NodeId> = [-1, -2, -3, -1]
        .iter()
        .map(|h| NodeId(handles[h]))
        .collect();
    drop(rec);
    let data = layer.get_osm_data().unwrap();
    assert_eq!(data.ways[&way].nodes, ids);
    assert_eq!(data.ways[&way].tags.get("building:part"), Some("yes"));
}

#[test]
fn a_refused_operation_is_reported_and_can_be_rolled_back() {
    let mut layer = layer();
    let before = (*layer.get_osm_data().unwrap()).clone();
    let mut rec = Recording::new(LayerId(1), &mut layer);
    let mut handles = Handles::new();
    let result = apply_ops(
        &mut rec,
        &[
            EditOp::MoveNodes(vec![NodeMove {
                id: 1,
                at: L { lat: 0.5, lon: 0.5 },
            }]),
            // Node 99 does not exist.
            EditOp::SetWayNodes(WayNodes {
                id: 10,
                nodes: vec![1, 99, 1],
            }),
        ],
        &mut handles,
    );
    assert!(result.unwrap_err().contains("99"));
    assert!(rec.roll_back().is_empty());
    assert_eq!(*layer.get_osm_data().unwrap(), before);
}

#[test]
fn a_way_may_not_grow_past_the_servers_limit() {
    let mut layer = layer();
    let mut rec = Recording::new(LayerId(1), &mut layer);
    let mut handles = Handles::new();
    let too_long: Vec<i64> = (0..5000).map(|i| 1 + i % 3).collect();
    let err = apply_ops(
        &mut rec,
        &[EditOp::SetWayNodes(WayNodes {
            id: 10,
            nodes: too_long,
        })],
        &mut handles,
    )
    .unwrap_err();
    assert!(!err.is_empty());
    assert!(rec.roll_back().is_empty());
}

#[test]
fn bad_handles_and_positions_are_refused() {
    let mut layer = layer();
    let mut rec = Recording::new(LayerId(1), &mut layer);
    let mut handles = Handles::new();
    let node = |handle, lat| {
        EditOp::CreateNode(NewNode {
            handle,
            at: L { lat, lon: 0.0 },
            tags: vec![],
        })
    };
    assert!(apply_ops(&mut rec, &[node(5, 0.0)], &mut handles).is_err());
    assert!(apply_ops(&mut rec, &[node(-1, 123.0)], &mut handles).is_err());
    assert!(apply_ops(&mut rec, &[node(-1, f64::NAN)], &mut handles).is_err());
    apply_ops(&mut rec, &[node(-1, 0.0)], &mut handles).unwrap();
    assert!(
        apply_ops(&mut rec, &[node(-1, 0.0)], &mut handles).is_err(),
        "a handle may be used once"
    );
}

fn relation_layer() -> OsmLayer {
    let mut d = (*layer().get_osm_data().unwrap()).clone();
    let member = |member_type, reference| OsmMember {
        member_type,
        reference,
        role: String::new(),
    };
    d.nodes.insert(
        NodeId(-7),
        OsmNode {
            id: NodeId(-7),
            lat: 0.0,
            lon: 0.0,
            version: 0,
            tags: Tags::new(),
        },
    );
    for (id, members) in [
        (20, vec![member(MemberType::Way, 10)]),
        (21, vec![member(MemberType::Relation, 20)]),
        (22, vec![]),
    ] {
        d.relations.push(OsmRelation {
            id: RelationId(id),
            members,
            version: 1,
            tags: Tags::new(),
        });
    }
    OsmLayer::new_with_data(LayerId(1), "L", Arc::new(d))
}

fn set_members(id: i64, members: Vec<(K, i64, &str)>) -> EditOp {
    EditOp::SetRelationMembers(RelationMembers {
        id,
        members: members
            .into_iter()
            .map(|(kind, id, role)| Member {
                kind,
                id,
                role: role.to_string(),
            })
            .collect(),
    })
}

/// Apply `ops` to a fresh relation layer; the error, with nothing applied.
fn refused(ops: &[EditOp]) -> String {
    let mut layer = relation_layer();
    let before = (*layer.get_osm_data().unwrap()).clone();
    let mut rec = Recording::new(LayerId(1), &mut layer);
    let mut handles = Handles::new();
    let err = apply_ops(&mut rec, ops, &mut handles).unwrap_err();
    rec.roll_back();
    assert_eq!(*layer.get_osm_data().unwrap(), before);
    err
}

#[test]
fn relation_members_that_exist_are_accepted() {
    let mut layer = relation_layer();
    let mut rec = Recording::new(LayerId(1), &mut layer);
    let mut handles = Handles::new();
    apply_ops(
        &mut rec,
        &[
            EditOp::CreateNode(NewNode {
                handle: -1,
                at: L { lat: 0.0, lon: 0.0 },
                tags: vec![],
            }),
            set_members(
                22,
                vec![
                    (K::Node, -1, "label"),
                    (K::Way, 10, "outer"),
                    (K::Way, 10, "outer"),
                    (K::Relation, 20, ""),
                ],
            ),
        ],
        &mut handles,
    )
    .unwrap();
    drop(rec);
    let data = layer.get_osm_data().unwrap();
    let relation = data.relations.iter().find(|r| r.id.get() == 22).unwrap();
    assert_eq!(relation.members.len(), 4);
    assert_eq!(relation.members[0].reference, handles[&-1]);
}

#[test]
fn relation_members_must_exist() {
    assert!(refused(&[set_members(22, vec![(K::Node, 99, "")])]).contains("99"));
    assert!(refused(&[set_members(22, vec![(K::Way, 99, "")])]).contains("99"));
    assert!(refused(&[set_members(22, vec![(K::Relation, 99, "")])]).contains("99"));
    assert!(refused(&[set_members(99, vec![])]).contains("99"));
}

#[test]
fn relations_may_not_contain_themselves_or_form_cycles() {
    assert!(refused(&[set_members(22, vec![(K::Relation, 22, "")])]).contains("itself"));
    // 21 contains 20, so 20 may not contain 21.
    assert!(refused(&[set_members(20, vec![(K::Relation, 21, "")])]).contains("contains it"));
}

#[test]
fn member_roles_are_at_most_255_characters() {
    let long = "r".repeat(256);
    assert!(refused(&[set_members(22, vec![(K::Way, 10, &long)])]).contains("role"));
    let fits = "r".repeat(255);
    let mut layer = relation_layer();
    let mut rec = Recording::new(LayerId(1), &mut layer);
    apply_ops(
        &mut rec,
        &[set_members(22, vec![(K::Way, 10, &fits)])],
        &mut Handles::new(),
    )
    .unwrap();
}

#[test]
fn tags_must_have_a_key_and_fit_the_servers_limit() {
    let long = "v".repeat(256);
    let set = |tags| {
        EditOp::SetTags(TagEdit {
            target: R {
                kind: K::Way,
                id: 10,
            },
            tags,
        })
    };
    assert!(refused(&[set(vec![tag("", "x")])]).contains("empty"));
    assert!(refused(&[set(vec![tag("k", &long)])]).contains("too long"));
    assert!(refused(&[set(vec![tag(&long, "v")])]).contains("too long"));
    let way = EditOp::CreateWay(NewWay {
        handle: -1,
        nodes: vec![1, 2],
        tags: vec![tag("k", &long)],
    });
    assert!(refused(&[way]).contains("too long"));
    let node = EditOp::CreateNode(NewNode {
        handle: -1,
        at: L { lat: 0.0, lon: 0.0 },
        tags: vec![tag("", "v")],
    });
    assert!(refused(&[node]).contains("empty"));
}

#[test]
fn a_handle_may_not_be_an_id_already_in_the_layer() {
    let node = EditOp::CreateNode(NewNode {
        handle: -7,
        at: L { lat: 0.0, lon: 0.0 },
        tags: vec![],
    });
    assert!(refused(&[node]).contains("-7"));
}
