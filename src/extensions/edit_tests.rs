//! `extensions::edit`: an extension's edit operations against a real layer.

use std::sync::Arc;

use crate::coordinates::LatLon;
use crate::edit_ops::Recording;
use crate::extensions::edit::{apply_ops, Handles};
use crate::extensions::runtime::{
    EditOp, FeatureKind as K, FeatureRef as R, LatLon as L, NewNode, NewWay, NodeMove, TagEdit,
    WayNodes,
};
use crate::ids::{NodeId, WayId};
use crate::layers::osm_layer::OsmLayer;
use crate::layers::{EditableLayer, LayerId};
use crate::osm::{OsmData, OsmNode, OsmWay};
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
