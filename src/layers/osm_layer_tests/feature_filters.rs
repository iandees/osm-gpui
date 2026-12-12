//! Feature filters: which features a layer hides, and that hidden features
//! are left out of hit testing but stay in the data.

use super::{data_with, node_point, viewport_centered_on};
use crate::coordinates::LatLon;
use crate::feature_filters::{CustomFilterDef, FeatureFilterSet, FilterRole};
use crate::ids::{NodeId, RelationId, WayId};
use crate::layers::osm_layer::OsmLayer;
use crate::layers::{EditableLayer, LayerId, LayerManager};
use crate::osm::{MemberType, OsmMember, OsmNode, OsmRelation, OsmWay};
use crate::selection::{FeatureKind, FeatureRef};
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

/// A forest multipolygon (relation 50) whose outer ring is the untagged
/// square way 10 (nodes 1-4).
fn forest() -> OsmLayer {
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
    OsmLayer::new_with_data(LayerId(1), "L", Arc::new(data))
}

/// `forest` with a second multipolygon on the same ring, the building
/// relation 51, after the forest in the data.
fn forest_and_building() -> OsmLayer {
    let mut data = (*forest().get_osm_data().unwrap()).clone();
    data.relations.push(OsmRelation {
        id: RelationId(51),
        members: vec![OsmMember {
            member_type: MemberType::Way,
            reference: 10,
            role: "outer".into(),
        }],
        version: 1,
        tags: tags(&[("type", "multipolygon"), ("building", "yes")]),
    });
    OsmLayer::new_with_data(LayerId(1), "L", Arc::new(data))
}

#[test]
fn untagged_multipolygon_members_go_with_their_relation() {
    let mut layer = forest();
    layer.set_feature_filters(hiding(&["landuse"]));
    assert!(layer.is_relation_hidden(RelationId(50)));
    assert!(layer.is_way_hidden(WayId(10)));
    assert_eq!(layer.hidden_feature_count(), 2);
}

fn second_town(id: u64) -> OsmLayer {
    let data = town().get_osm_data().expect("town has data");
    OsmLayer::new_with_data(LayerId(id), "M", data)
}

fn building_hidden(mgr: &LayerManager, id: u64) -> bool {
    mgr.find_layer(LayerId(id))
        .and_then(|l| l.as_osm())
        .unwrap()
        .is_way_hidden(WayId(10))
}

#[test]
fn a_new_data_layer_starts_with_the_managers_default_filters() {
    let mut mgr = LayerManager::new();
    mgr.set_default_feature_filters(hiding(&["buildings"]));
    mgr.add_layer(Box::new(town()));
    mgr.add_layer(Box::new(second_town(2)));
    assert!(building_hidden(&mgr, 1));
    assert!(building_hidden(&mgr, 2));
}

#[test]
fn each_data_layer_keeps_its_own_filters() {
    let mut mgr = LayerManager::new();
    mgr.add_layer(Box::new(town()));
    mgr.add_layer(Box::new(second_town(2)));
    assert!(!building_hidden(&mgr, 1));
    mgr.find_layer_mut(LayerId(1))
        .and_then(|l| l.as_osm_mut())
        .unwrap()
        .set_feature_filters(hiding(&["buildings"]));
    assert!(building_hidden(&mgr, 1));
    assert!(!building_hidden(&mgr, 2), "the other layer is unaffected");
    // Nor do later changes to the starting filters reach a layer that exists.
    mgr.set_default_feature_filters(hiding(&["points"]));
    assert!(building_hidden(&mgr, 1));
    assert!(!building_hidden(&mgr, 2));
}

#[test]
fn a_replacement_layer_keeps_the_filters_of_the_layer_it_replaces() {
    let mut mgr = LayerManager::new();
    mgr.add_layer(Box::new(town()));
    mgr.find_layer_mut(LayerId(1))
        .and_then(|l| l.as_osm_mut())
        .unwrap()
        .set_feature_filters(hiding(&["buildings"]));
    mgr.replace(LayerId(1), Box::new(second_town(1)));
    assert!(building_hidden(&mgr, 1));
}

#[test]
fn a_filter_set_remembers_what_it_was_made_from() {
    let mut set = FeatureFilterSet::new(
        &[CustomFilterDef {
            name: "Cafes".into(),
            selector: "node[amenity=cafe]".into(),
        }],
        &["buildings".to_string()],
    );
    assert_eq!(set.settings().hidden, ["buildings"]);
    assert_eq!(set.settings().custom.len(), 1);
    set.set_hidden("paths", true);
    assert!(set.settings().hidden.contains(&"paths".to_string()));
    set.show_all();
    assert!(set.settings().hidden.is_empty());
    // What a new layer starts from has the definitions but nothing hidden.
    let definitions = FeatureFilterSet::new(set.settings().custom.as_slice(), &["rail".into()])
        .settings()
        .definitions();
    assert_eq!(definitions.custom.len(), 1);
    assert!(definitions.hidden.is_empty());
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

fn feature(kind: FeatureKind, id: i64) -> FeatureRef {
    FeatureRef {
        layer_id: LayerId(1),
        kind,
        id,
    }
}

#[test]
fn filter_role_describes_a_feature_as_the_refresh_treats_it() {
    let way = |closed| FilterRole::Way {
        closed,
        area_relation: None,
    };
    let layer = town();
    let role = |kind, id| layer.filter_role(&feature(kind, id));
    assert_eq!(role(FeatureKind::Node, 6), Some(FilterRole::LoneNode));
    assert_eq!(role(FeatureKind::Node, 2), Some(FilterRole::Unfiltered));
    assert_eq!(role(FeatureKind::Way, 10), Some(way(true)));
    assert_eq!(role(FeatureKind::Way, 20), Some(way(false)));
    for kind in [FeatureKind::Node, FeatureKind::Way, FeatureKind::Relation] {
        assert_eq!(role(kind, 999), None, "{kind:?} 999 is not in the data");
    }
    let elsewhere = FeatureRef {
        layer_id: LayerId(2),
        ..feature(FeatureKind::Way, 10)
    };
    assert_eq!(layer.filter_role(&elsewhere), None);

    let layer = forest();
    let relation_tags = layer.get_osm_data().unwrap().relations[0].tags.clone();
    assert_eq!(
        layer.filter_role(&feature(FeatureKind::Way, 10)),
        Some(FilterRole::Way {
            closed: true,
            area_relation: Some(relation_tags),
        })
    );
    assert_eq!(
        layer.filter_role(&feature(FeatureKind::Relation, 50)),
        Some(FilterRole::AreaRelation)
    );

    // Of several area relations a way goes with the first in the data.
    let layer = forest_and_building();
    let first_tags = layer.get_osm_data().unwrap().relations[0].tags.clone();
    assert_eq!(first_tags.get("landuse"), Some("forest"));
    assert_eq!(
        layer.filter_role(&feature(FeatureKind::Way, 10)),
        Some(FilterRole::Way {
            closed: true,
            area_relation: Some(first_tags),
        })
    );
    assert_eq!(
        layer.filter_role(&feature(FeatureKind::Relation, 51)),
        Some(FilterRole::AreaRelation)
    );

    // A relation that is no area is never classified, and neither is a way
    // for being in it.
    let mut data = (*town().get_osm_data().unwrap()).clone();
    data.relations.push(OsmRelation {
        id: RelationId(70),
        members: vec![OsmMember {
            member_type: MemberType::Way,
            reference: 20,
            role: String::new(),
        }],
        version: 1,
        tags: tags(&[("type", "route"), ("route", "bus")]),
    });
    let layer = OsmLayer::new_with_data(LayerId(1), "L", Arc::new(data));
    assert_eq!(
        layer.filter_role(&feature(FeatureKind::Relation, 70)),
        Some(FilterRole::Unfiltered)
    );
    assert_eq!(
        layer.filter_role(&feature(FeatureKind::Way, 20)),
        Some(way(false))
    );
}

/// Whether `set` hides `kind` `id` once it is tagged `new`, as
/// `FeatureFilterSet::classify` foretells from the feature's role; `None`
/// when its own tags do not decide.
fn foretold(
    layer: &OsmLayer,
    set: &FeatureFilterSet,
    kind: FeatureKind,
    id: i64,
    new: &Tags,
) -> Option<bool> {
    let role = layer.filter_role(&feature(kind, id)).expect("in the layer");
    set.classify(&role, new).map(|i| set.is_hidden(i))
}

/// Give `kind` `id` exactly the tags `new`.
fn retag(layer: &mut OsmLayer, kind: FeatureKind, id: i64, new: &Tags) {
    let old = layer
        .feature_tags(&feature(kind, id))
        .expect("in the layer");
    for key in old.keys() {
        layer.remove_tag(kind, id, key).unwrap();
    }
    for (key, value) in new {
        layer.set_tag(kind, id, key, value).unwrap();
    }
}

/// Whether `kind` `id` is hidden once the layer works its flags out again.
fn hidden_after_refresh(
    layer: &mut OsmLayer,
    set: &Arc<FeatureFilterSet>,
    kind: FeatureKind,
    id: i64,
) -> bool {
    layer.set_feature_filters(set.clone());
    match kind {
        FeatureKind::Node => layer.is_node_hidden(NodeId(id)),
        FeatureKind::Way => layer.is_way_hidden(WayId(id)),
        FeatureKind::Relation => layer.is_relation_hidden(RelationId(id)),
    }
}

#[test]
fn a_predicted_filter_is_the_one_the_next_refresh_applies() {
    type Case<'a> = (
        fn() -> OsmLayer,
        &'a str,
        i64,
        &'a [(&'a str, &'a str)],
        bool,
    );
    // Layer, the hidden filter, the way to retag, its new tags, and whether
    // that hides it.
    let ways: &[Case] = &[
        (town, "buildings", 20, &[("building", "yes")], true),
        (town, "buildings", 10, &[("highway", "residential")], false),
        // An area tag makes an area of a closed way only.
        (town, "landuse", 20, &[("landuse", "grass")], false),
        (town, "landuse", 10, &[("landuse", "grass")], true),
        (town, "others", 20, &[("barrier", "fence")], true),
        // No filter claims a fence, so the ring stays with its forest.
        (forest, "landuse", 10, &[("barrier", "fence")], true),
        (forest, "others", 10, &[("barrier", "fence")], false),
        // A building is claimed by its own tags, so it leaves the forest.
        (forest, "landuse", 10, &[("building", "yes")], false),
        // Of two relations the first in the data, the forest, decides.
        (forest_and_building, "buildings", 10, &[], false),
        (forest_and_building, "landuse", 10, &[], true),
    ];
    for (build, hidden, id, new, want) in ways {
        let mut layer = build();
        let set = hiding(&[hidden]);
        layer.set_feature_filters(set.clone());
        let new = tags(new);
        let case = format!("{hidden} hidden, way {id} to {new:?}");
        assert_eq!(
            foretold(&layer, &set, FeatureKind::Way, *id, &new),
            Some(*want),
            "{case}"
        );
        retag(&mut layer, FeatureKind::Way, *id, &new);
        assert_eq!(
            hidden_after_refresh(&mut layer, &set, FeatureKind::Way, *id),
            *want,
            "{case}"
        );
    }

    let bench = tags(&[("amenity", "bench")]);
    let set = hiding(&["points"]);

    // A new node on no way.
    let mut layer = town();
    layer.set_feature_filters(set.clone());
    let lone = layer.add_node(LatLon::new(LAT + 8.0 * D, LON)).get();
    assert_eq!(
        foretold(&layer, &set, FeatureKind::Node, lone, &bench),
        Some(true)
    );
    retag(&mut layer, FeatureKind::Node, lone, &bench);
    assert!(hidden_after_refresh(
        &mut layer,
        &set,
        FeatureKind::Node,
        lone
    ));

    // A vertex follows its ways whatever its own tags.
    let mut layer = town();
    layer.set_feature_filters(set.clone());
    let before = layer.is_node_hidden(NodeId(5));
    assert_eq!(foretold(&layer, &set, FeatureKind::Node, 5, &bench), None);
    retag(&mut layer, FeatureKind::Node, 5, &bench);
    assert_eq!(
        hidden_after_refresh(&mut layer, &set, FeatureKind::Node, 5),
        before
    );

    // An area relation, by the tags it has.
    let mut layer = forest();
    let set = hiding(&["landuse"]);
    let own = layer.get_osm_data().unwrap().relations[0].tags.clone();
    assert_eq!(
        foretold(&layer, &set, FeatureKind::Relation, 50, &own),
        Some(true)
    );
    assert!(hidden_after_refresh(
        &mut layer,
        &set,
        FeatureKind::Relation,
        50
    ));

    // Retagged into a route it is no area any more, and nothing hides it.
    let route = tags(&[("type", "route"), ("landuse", "forest")]);
    assert_eq!(
        foretold(&layer, &set, FeatureKind::Relation, 50, &route),
        None
    );
    retag(&mut layer, FeatureKind::Relation, 50, &route);
    assert!(!hidden_after_refresh(
        &mut layer,
        &set,
        FeatureKind::Relation,
        50
    ));
}
