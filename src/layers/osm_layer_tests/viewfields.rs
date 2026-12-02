//! Which way nodes face (`direction` and friends), as the layer resolves it.

use super::{data_with, empty_tags, node_point, view_at};
use crate::ids::{NodeId, WayId};
use crate::layers::osm_layer::OsmLayer;
use crate::layers::{EditableLayer, LayerId};
use crate::osm::{OsmNode, OsmWay};
use crate::selection::FeatureKind;
use crate::tags::Tags;

fn node(id: i64, lon_step: f64, tags: Tags) -> OsmNode {
    OsmNode {
        id: NodeId(id),
        lat: 40.0,
        lon: -74.0 + lon_step * 0.0001,
        version: 1,
        tags,
    }
}

fn stop(direction: &str) -> Tags {
    let mut t = Tags::new();
    t.insert("highway", "stop");
    t.insert("direction", direction);
    t
}

/// A west-to-east way 1-2-3 with node 2 tagged `stop(direction)`.
fn stop_on_way(direction: &str) -> OsmLayer {
    let nodes = vec![
        node(1, 29.0, empty_tags()),
        node(2, 30.0, stop(direction)),
        node(3, 31.0, empty_tags()),
    ];
    let way = OsmWay {
        id: WayId(10),
        nodes: vec![NodeId(1), NodeId(2), NodeId(3)],
        version: 1,
        tags: Tags::from_pairs([("highway".to_string(), "residential".to_string())]),
    };
    OsmLayer::new_with_data(LayerId(1), "L", data_with(nodes, vec![way]))
}

fn dirs(layer: &OsmLayer, id: i64) -> Vec<(i32, i32)> {
    let vp = view_at(19.0);
    let at = node_point(layer, &vp, id);
    layer
        .view_directions(&vp, NodeId(id), at)
        .into_iter()
        .map(|(x, y)| (x.round() as i32, y.round() as i32))
        .collect()
}

#[test]
fn forward_faces_the_previous_node_and_backward_the_next() {
    // The way runs west to east: forward traffic comes from the west.
    assert_eq!(dirs(&stop_on_way("forward"), 2), vec![(-1, 0)]);
    assert_eq!(dirs(&stop_on_way("backward"), 2), vec![(1, 0)]);
    let mut both = dirs(&stop_on_way("both"), 2);
    both.sort();
    assert_eq!(both, vec![(-1, 0), (1, 0)]);
}

#[test]
fn a_bearing_is_drawn_with_north_up() {
    assert_eq!(dirs(&stop_on_way("0"), 2), vec![(0, -1)]);
    assert_eq!(dirs(&stop_on_way("E"), 2), vec![(1, 0)]);
}

#[test]
fn a_way_relative_direction_on_a_node_on_no_way_faces_nothing() {
    let layer = OsmLayer::new_with_data(
        LayerId(1),
        "L",
        data_with(vec![node(1, 30.0, stop("forward"))], vec![]),
    );
    assert!(dirs(&layer, 1).is_empty());
}

#[test]
fn tag_edits_and_deletes_keep_the_directions_current() {
    let mut layer = stop_on_way("forward");
    assert!(layer.derived.node_cache.directions.contains_key(&NodeId(2)));
    layer
        .set_tag(FeatureKind::Node, 2, "direction", "90")
        .unwrap();
    assert_eq!(dirs(&layer, 2), vec![(1, 0)]);
    layer.remove_tag(FeatureKind::Node, 2, "direction").unwrap();
    assert!(!layer.derived.node_cache.directions.contains_key(&NodeId(2)));
    layer
        .set_tag(FeatureKind::Node, 1, "camera:direction", "180")
        .unwrap();
    assert_eq!(dirs(&layer, 1), vec![(0, 1)]);
}
