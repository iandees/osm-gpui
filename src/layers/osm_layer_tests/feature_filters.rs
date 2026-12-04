//! Feature filters: which features a layer hides, and that hidden features
//! are left out of hit testing but stay in the data.

use super::{data_with, node_point, viewport_centered_on};
use crate::coordinates::LatLon;
use crate::feature_filters::{CustomFilterDef, FeatureFilterSet};
use crate::ids::{NodeId, RelationId, WayId};
use crate::layers::osm_layer::OsmLayer;
use crate::layers::{EditableLayer, LayerId, LayerManager};
use crate::osm::{MemberType, OsmMember, OsmNode, OsmRelation, OsmWay};
use crate::selection::FeatureKind;
use crate::tags::Tags;
use gpui::point;
use std::sync::Arc;

const LAT: f64 = 40.0;
const LON: f64 = -74.0;
const D: f64 = 0.0002;

fn tags(pairs: &[(&str, &str)]) -> Tags {
    let mut t = Tags::new();
    for (k, v) in pairs {
        t.insert(*k, *v);
    }
    t
}

fn node(id: i64, dlat: f64, dlon: f64, t: Tags) -> OsmNode {
    OsmNode {
        id: NodeId(id),
        lat: LAT + dlat,
        lon: LON + dlon,
        version: 1,
        tags: t,
    }
}

/// A square building (way 10, nodes 1-4) around the view centre; a road
/// (way 20) from its corner node 1 out to node 5; a cafe (node 6) on no way.
fn town() -> OsmLayer {
    let nodes = vec![
        node(1, -D, -D, Tags::new()),
        node(2, -D, D, Tags::new()),
        node(3, D, D, Tags::new()),
        node(4, D, -D, Tags::new()),
        node(5, -D, -10.0 * D, Tags::new()),
        node(6, 5.0 * D, 5.0 * D, tags(&[("amenity", "cafe")])),
    ];
    let ways = vec![
        OsmWay {
            id: WayId(10),
            nodes: [1, 2, 3, 4, 1].into_iter().map(NodeId).collect(),
            version: 1,
            tags: tags(&[("building", "yes")]),
        },
        OsmWay {
            id: WayId(20),
            nodes: vec![NodeId(1), NodeId(5)],
            version: 1,
            tags: tags(&[("highway", "residential")]),
        },
    ];
    OsmLayer::new_with_data(LayerId(1), "L", data_with(nodes, ways))
}

fn hiding(keys: &[&str]) -> Arc<FeatureFilterSet> {
    let keys: Vec<String> = keys.iter().map(|k| k.to_string()).collect();
    Arc::new(FeatureFilterSet::new(&[], &keys))
}

fn count_of(layer: &OsmLayer, set: &FeatureFilterSet, key: &str) -> usize {
    let i = set.filters().iter().position(|f| f.key == key).unwrap();
    layer.feature_filter_counts()[i]
}

#[test]
fn nothing_is_hidden_by_default() {
    let mut layer = town();
    layer.set_feature_filters(Arc::default());
    assert_eq!(layer.hidden_feature_count(), 0);
    assert!(!layer.is_way_hidden(WayId(10)));
    assert!(!layer.is_node_hidden(NodeId(2)));
}

#[test]
fn hiding_buildings_hides_the_building_and_its_own_vertices_only() {
    let mut layer = town();
    layer.set_feature_filters(hiding(&["buildings"]));
    assert!(layer.is_way_hidden(WayId(10)));
    assert!(!layer.is_way_hidden(WayId(20)));
    // Vertices only on the building go with it; the corner the road shares
    // stays.
    for id in [2, 3, 4] {
        assert!(layer.is_node_hidden(NodeId(id)), "node {id}");
    }
    assert!(!layer.is_node_hidden(NodeId(1)));
    assert!(!layer.is_node_hidden(NodeId(5)));
    assert!(!layer.is_node_hidden(NodeId(6)));
    assert_eq!(layer.hidden_feature_count(), 1);
    // Still in the data.
    assert!(layer.get_osm_data().unwrap().ways.contains_key(&WayId(10)));
}

#[test]
fn counts_say_how_many_features_each_filter_holds() {
    let mut layer = town();
    let set = hiding(&[]);
    layer.set_feature_filters(set.clone());
    assert_eq!(count_of(&layer, &set, "buildings"), 1);
    assert_eq!(count_of(&layer, &set, "traffic_roads"), 1);
    assert_eq!(count_of(&layer, &set, "points"), 1);
}

#[test]
fn hiding_points_hides_nodes_on_no_way() {
    let mut layer = town();
    layer.set_feature_filters(hiding(&["points"]));
    assert!(layer.is_node_hidden(NodeId(6)));
    assert!(!layer.is_node_hidden(NodeId(1)));
    assert_eq!(layer.hidden_feature_count(), 1);
}

#[test]
fn a_hidden_building_is_not_hit() {
    let vp = viewport_centered_on(LAT, LON);
    let mut layer = town();
    // Midway along the building's south wall, between corners 1 and 2.
    let (p1, p2) = (node_point(&layer, &vp, 1), node_point(&layer, &vp, 2));
    let centre = point((p1.x + p2.x) / 2.0, (p1.y + p2.y) / 2.0);
    let hit_building = |layer: &OsmLayer| {
        layer
            .hit_test(&vp, centre)
            .iter()
            .any(|h| h.kind == FeatureKind::Way && h.feature.id == 10)
    };
    assert!(hit_building(&layer));
    layer.set_feature_filters(hiding(&["buildings"]));
    assert!(!hit_building(&layer));
    layer.set_feature_filters(hiding(&[]));
    assert!(hit_building(&layer));
}

#[test]
fn edits_leave_hidden_flags_aligned_and_new_features_visible() {
    let mut layer = town();
    layer.set_feature_filters(hiding(&["buildings"]));
    // A new building appears even though buildings are hidden...
    let a = layer.add_node(LatLon::new(LAT + 8.0 * D, LON));
    let b = layer.add_node(LatLon::new(LAT + 8.0 * D, LON + D));
    let c = layer.add_node(LatLon::new(LAT + 9.0 * D, LON + D));
    let w = layer.add_way(vec![a, b, c, a], tags(&[("building", "yes")]));
    assert!(!layer.is_way_hidden(w));
    assert!(!layer.is_node_hidden(a));
    // ...and removing the road shifts the tables without unhiding the old one.
    layer.remove_way(WayId(20)).unwrap();
    assert!(layer.is_way_hidden(WayId(10)));
    assert!(!layer.is_way_hidden(w));
    // Retagging keeps the flag until the filters change again.
    layer
        .set_tag(FeatureKind::Way, w.get(), "building", "house")
        .unwrap();
    assert!(!layer.is_way_hidden(w));
    layer.set_feature_filters(hiding(&["buildings"]));
    assert!(layer.is_way_hidden(w));
}

#[test]
fn custom_filters_take_their_features_from_the_built_in_ones() {
    let mut layer = town();
    let custom = [CustomFilterDef {
        name: "Homes".into(),
        selector: "way[building=yes]".into(),
    }];
    let set = Arc::new(FeatureFilterSet::new(&custom, &["custom:Homes".into()]));
    layer.set_feature_filters(set.clone());
    assert!(layer.is_way_hidden(WayId(10)));
    assert_eq!(count_of(&layer, &set, "custom:Homes"), 1);
    assert_eq!(count_of(&layer, &set, "buildings"), 0);
}

#[test]
fn untagged_multipolygon_members_go_with_their_relation() {
    let nodes = vec![
        node(1, -D, -D, Tags::new()),
        node(2, -D, D, Tags::new()),
        node(3, D, D, Tags::new()),
        node(4, D, -D, Tags::new()),
    ];
    let ring = OsmWay {
        id: WayId(10),
        nodes: [1, 2, 3, 4, 1].into_iter().map(NodeId).collect(),
        version: 1,
        tags: Tags::new(),
    };
    let mut data = (*data_with(nodes, vec![ring])).clone();
    data.relations.push(OsmRelation {
        id: RelationId(50),
        members: vec![OsmMember {
            member_type: MemberType::Way,
            reference: 10,
            role: "outer".into(),
        }],
        version: 1,
        tags: tags(&[("type", "multipolygon"), ("landuse", "forest")]),
    });
    let mut layer = OsmLayer::new_with_data(LayerId(1), "L", Arc::new(data));
    layer.set_feature_filters(hiding(&["landuse"]));
    assert!(layer.is_relation_hidden(RelationId(50)));
    assert!(layer.is_way_hidden(WayId(10)));
    assert_eq!(layer.hidden_feature_count(), 2);
}

#[test]
fn the_layer_manager_hands_its_filters_to_every_data_layer() {
    let mut mgr = LayerManager::new();
    mgr.add_layer(Box::new(town()));
    mgr.set_feature_filters(hiding(&["buildings"]));
    let mut second = town();
    second.set_feature_filters(Arc::default());
    let second_id = LayerId(2);
    let mut second = OsmLayer::new_with_data(
        second_id,
        "M",
        second.get_osm_data().expect("town has data"),
    );
    second.set_feature_filters(Arc::default());
    mgr.add_layer(Box::new(second));
    for l in mgr.layers() {
        let osm = l.as_osm().unwrap();
        assert!(osm.is_way_hidden(WayId(10)), "layer {:?}", l.id());
    }
}

#[test]
fn a_filter_change_forces_the_labels_to_be_placed_again() {
    // Label placement is cached across frames and redone only when what it
    // was built from changes; which features are hidden is part of that, or
    // hidden POIs keep their icons and names until the next pan or zoom.
    let mut layer = town();
    let tuning = crate::layers::labels::LabelTuning::default();
    layer.set_feature_filters(hiding(&[]));
    let before = layer.label_sheet_id(&tuning);
    layer.set_feature_filters(hiding(&["points"]));
    let hidden = layer.label_sheet_id(&tuning);
    assert_ne!(before, hidden);
    layer.set_feature_filters(hiding(&[]));
    assert_ne!(hidden, layer.label_sheet_id(&tuning));
}

#[test]
fn a_turn_restriction_marker_is_hidden_only_with_all_its_ways() {
    // `town`'s road (way 20) from node 1, a footway (way 30) on from it, and
    // a no-left-turn from the road to the footway through node 1.
    let mut data = (*town().get_osm_data().unwrap()).clone();
    data.nodes
        .insert(NodeId(7), node(7, -10.0 * D, -D, Tags::new()));
    data.ways.insert(
        WayId(30),
        OsmWay {
            id: WayId(30),
            nodes: vec![NodeId(1), NodeId(7)],
            version: 1,
            tags: tags(&[("highway", "footway")]),
        },
    );
    let member = |member_type, reference, role: &str| OsmMember {
        member_type,
        reference,
        role: role.into(),
    };
    data.relations.push(OsmRelation {
        id: RelationId(60),
        members: vec![
            member(MemberType::Way, 20, "from"),
            member(MemberType::Node, 1, "via"),
            member(MemberType::Way, 30, "to"),
        ],
        version: 1,
        tags: tags(&[("type", "restriction"), ("restriction", "no_left_turn")]),
    });
    let mut layer = OsmLayer::new_with_data(LayerId(1), "L", Arc::new(data));
    let hidden = |layer: &OsmLayer| {
        let r = &layer.derived.mp.restrictions[&RelationId(60)];
        layer.is_restriction_hidden(r)
    };
    layer.set_feature_filters(hiding(&[]));
    assert!(!hidden(&layer));
    layer.set_feature_filters(hiding(&["traffic_roads"]));
    assert!(!hidden(&layer), "the footway is still shown");
    layer.set_feature_filters(hiding(&["traffic_roads", "paths"]));
    assert!(hidden(&layer));
}

fn dated(from: &str, to: &str) -> Arc<FeatureFilterSet> {
    let mut s = crate::feature_filters::FilterSettings {
        dates_enabled: true,
        ..Default::default()
    };
    s.set_date_range(from, to);
    Arc::new(FeatureFilterSet::from_settings(&s))
}

/// `town()` with the road built in 1900 and the cafe open 1850 to about 1870.
fn dated_town() -> OsmLayer {
    let mut data = (*town().get_osm_data().unwrap()).clone();
    data.ways
        .get_mut(&WayId(20))
        .unwrap()
        .tags
        .insert("start_date", "1900");
    let cafe = &mut data.nodes.get_mut(&NodeId(6)).unwrap().tags;
    cafe.insert("start_date", "1850");
    cafe.insert("end_date:edtf", "1870~");
    OsmLayer::new_with_data(LayerId(1), "L", Arc::new(data))
}

#[test]
fn a_date_range_hides_dated_features_from_other_times() {
    let mut layer = dated_town();
    layer.set_feature_filters(dated("1880", "1890"));
    // The road was not built yet; its own end vertex goes with it, the
    // corner it shares with the undated building stays.
    assert!(layer.is_way_hidden(WayId(20)));
    assert!(layer.is_node_hidden(NodeId(5)));
    assert!(!layer.is_node_hidden(NodeId(1)));
    // The cafe had closed; the undated building is always shown.
    assert!(layer.is_node_hidden(NodeId(6)));
    assert!(!layer.is_way_hidden(WayId(10)));
    assert_eq!(layer.hidden_feature_count(), 2);

    layer.set_feature_filters(dated("1860", ""));
    assert!(!layer.is_way_hidden(WayId(20)));
    assert!(!layer.is_node_hidden(NodeId(6)));
    assert_eq!(layer.hidden_feature_count(), 0);

    layer.set_feature_filters(dated("", "1855"));
    assert!(layer.is_way_hidden(WayId(20)));
    assert!(!layer.is_node_hidden(NodeId(6)));
}

#[test]
fn undated_members_follow_their_boundary_relations_dates() {
    let nodes = vec![
        node(1, -D, -D, Tags::new()),
        node(2, -D, D, Tags::new()),
        node(3, D, D, Tags::new()),
        node(4, D, -D, Tags::new()),
    ];
    let ring = OsmWay {
        id: WayId(10),
        nodes: [1, 2, 3, 4, 1].into_iter().map(NodeId).collect(),
        version: 1,
        tags: tags(&[("boundary", "administrative")]),
    };
    let mut data = (*data_with(nodes, vec![ring])).clone();
    let boundary = |id: i64, from: &str, to: &str| OsmRelation {
        id: RelationId(id),
        members: vec![OsmMember {
            member_type: MemberType::Way,
            reference: 10,
            role: "outer".into(),
        }],
        version: 1,
        tags: tags(&[
            ("type", "boundary"),
            ("boundary", "administrative"),
            ("start_date", from),
            ("end_date", to),
        ]),
    };
    data.relations.push(boundary(50, "1800", "1850"));
    data.relations.push(boundary(51, "1850", "1900"));
    let mut layer = OsmLayer::new_with_data(LayerId(1), "L", Arc::new(data));

    // Only the first boundary existed: the shared way stays for it.
    layer.set_feature_filters(dated("1820", "1830"));
    assert!(!layer.is_relation_hidden(RelationId(50)));
    assert!(layer.is_relation_hidden(RelationId(51)));
    assert!(!layer.is_way_hidden(WayId(10)));

    // Neither existed: the way goes too.
    layer.set_feature_filters(dated("1950", "1960"));
    assert!(layer.is_relation_hidden(RelationId(50)));
    assert!(layer.is_relation_hidden(RelationId(51)));
    assert!(layer.is_way_hidden(WayId(10)));
}
