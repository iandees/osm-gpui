//! Every edit primitive patches the layer's derived tables in place. After
//! each one the layer must hold exactly what a layer built from scratch on
//! the same data holds.

use crate::coordinates::LatLon;
use crate::ids::{NodeId, RelationId, WayId};
use crate::layers::osm_layer::OsmLayer;
use crate::layers::{EditError, EditableLayer, LayerId};
use crate::osm::{MemberType, OsmData, OsmMember, OsmNode, OsmRelation, OsmWay};
use crate::selection::FeatureKind;
use crate::tags::Tags;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

/// Node, way and relation rules that make the style caches depend on other
/// objects: `:connection` on how many ways use a node, `:in-relation` on
/// relation membership, `[building]` on tags.
const CSS: &str = "way { width: 2; color: #888888; } \
    way[building] { fill-color: #aa5555; fill-opacity: 0.5; } \
    way:in-relation { width: 6; } \
    node { symbol-size: 3; } \
    node:connection { symbol-size: 6; } \
    node:tagged, node:unconnected { symbol-shape: cross; }";

fn tags(list: &[(&str, &str)]) -> Tags {
    Tags::from(list)
}

fn node(id: i64, row: f64, col: f64, t: &[(&str, &str)]) -> OsmNode {
    OsmNode {
        id: NodeId(id),
        lat: 40.0 + row * 0.001,
        lon: -74.0 + col * 0.001,
        version: 1,
        tags: tags(t),
    }
}

fn way(id: i64, nodes: &[i64], t: &[(&str, &str)]) -> OsmWay {
    OsmWay {
        id: WayId(id),
        nodes: NodeId::from_raw_vec(nodes),
        version: 1,
        tags: tags(t),
    }
}

fn member(member_type: MemberType, reference: i64, role: &str) -> OsmMember {
    OsmMember {
        member_type,
        reference,
        role: role.to_string(),
    }
}

/// Road 100 `1-2-3-4` crossed at node 3 by road 101 `3-5-6` and path 106
/// `3-14` (a node in three ways), footway 105 `4-15` off its end node, a
/// building 102 whose closing node 6 is road 101's end, a water multipolygon
/// 200 (outer 103, inner 104), a bus route 201 over both roads and a turn
/// restriction 202 through node 3. Nodes 8 and 9 are in no way; node 7 is a
/// tagged point.
fn data() -> OsmData {
    let nodes = [
        node(1, 0.0, 0.0, &[]),
        node(2, 0.0, 1.0, &[]),
        node(3, 0.0, 2.0, &[]),
        node(4, 0.0, 3.0, &[]),
        node(5, 1.0, 2.0, &[]),
        node(6, 2.0, 2.0, &[]),
        node(7, 1.0, 0.0, &[("amenity", "bench")]),
        node(8, 1.0, 1.0, &[]),
        node(9, 1.0, 3.0, &[]),
        node(11, 2.0, 3.0, &[]),
        node(12, 3.0, 3.0, &[]),
        node(13, 3.0, 2.0, &[]),
        node(14, -1.0, 2.0, &[]),
        node(15, -1.0, 3.0, &[]),
        node(20, 10.0, 10.0, &[]),
        node(21, 10.0, 12.0, &[]),
        node(22, 12.0, 12.0, &[]),
        node(23, 12.0, 10.0, &[]),
        node(24, 10.5, 10.5, &[]),
        node(25, 10.5, 11.5, &[]),
        node(26, 11.5, 10.5, &[]),
    ];
    let ways = [
        way(100, &[1, 2, 3, 4], &[("highway", "residential")]),
        way(101, &[3, 5, 6], &[("highway", "service")]),
        way(102, &[6, 11, 12, 13, 6], &[("building", "yes")]),
        way(103, &[20, 21, 22, 23, 20], &[]),
        way(104, &[24, 25, 26, 24], &[]),
        way(105, &[4, 15], &[("highway", "footway")]),
        way(106, &[3, 14], &[("highway", "path")]),
    ];
    let relations = vec![
        OsmRelation {
            id: RelationId(200),
            version: 2,
            tags: tags(&[("type", "multipolygon"), ("natural", "water")]),
            members: vec![
                member(MemberType::Way, 103, "outer"),
                member(MemberType::Way, 104, "inner"),
            ],
        },
        OsmRelation {
            id: RelationId(201),
            version: 1,
            tags: tags(&[("type", "route"), ("route", "bus"), ("ref", "7")]),
            members: vec![
                member(MemberType::Way, 100, ""),
                member(MemberType::Way, 101, ""),
            ],
        },
        OsmRelation {
            id: RelationId(202),
            version: 1,
            tags: tags(&[("type", "restriction"), ("restriction", "no_left_turn")]),
            members: vec![
                member(MemberType::Way, 100, "from"),
                member(MemberType::Node, 3, "via"),
                member(MemberType::Way, 101, "to"),
            ],
        },
    ];
    OsmData {
        nodes: nodes.into_iter().map(|n| (n.id, n)).collect(),
        ways: ways.into_iter().map(|w| (w.id, w)).collect(),
        relations,
        bounds: Vec::new(),
    }
}

pub(super) fn layer() -> OsmLayer {
    let mut l = OsmLayer::new_with_data(LayerId(1), "L", Arc::new(data()));
    l.set_stylesheet(Arc::new(crate::style::Stylesheet::parse(CSS).unwrap()));
    l
}

/// Every derived table, normalised so that two layers holding the same data
/// compare equal whatever order their parallel arrays happen to be in.
fn tables(l: &OsmLayer) -> Vec<(&'static str, String)> {
    let data = l.store.osm_data.as_ref().expect("data");
    let n = l.derived.way_ids.len();
    assert_eq!(n, data.ways.len(), "way_ids against the data's ways");
    assert_eq!(l.derived.way_bboxes.len(), n, "way_bboxes length");
    assert_eq!(l.derived.way_vertices.len(), n, "way_vertices length");
    assert_eq!(l.render.way_styles.len(), n, "way_styles length");
    assert_eq!(l.render.way_fill_tris.len(), n, "way_fill_tris length");
    assert_eq!(l.derived.way_id_to_index.len(), n, "way_id_to_index length");
    for (id, &i) in &l.derived.way_id_to_index {
        assert_eq!(l.derived.way_ids[i], *id, "way_id_to_index of way {id}");
    }
    let ways: BTreeMap<WayId, _> = l
        .derived
        .way_ids
        .iter()
        .enumerate()
        .map(|(i, id)| {
            (
                *id,
                (
                    l.derived.way_bboxes[i],
                    &l.derived.way_vertices[i],
                    l.render.way_styles[i],
                    &l.render.way_fill_tris[i],
                ),
            )
        })
        .collect();
    assert_eq!(ways.len(), n, "a way id appears twice in way_ids");

    let cache = &l.derived.node_cache;
    assert_eq!(cache.flat.len(), cache.styles.len(), "node cache arrays");
    assert_eq!(
        cache.flat.len(),
        cache.index_by_id.len(),
        "node cache index"
    );
    for (id, &i) in &cache.index_by_id {
        assert_eq!(cache.flat[i].0, *id, "node cache index of node {id}");
    }
    let nodes: BTreeMap<NodeId, _> = cache
        .flat
        .iter()
        .zip(&cache.styles)
        .map(|(&(id, x, y), style)| (id, (x, y, *style)))
        .collect();

    let mut node_index: Vec<_> = l
        .derived
        .node_index
        .iter()
        .map(|g| (g.data, g.geom()[0], g.geom()[1]))
        .collect();
    node_index.sort_by_key(|e| e.0);
    let mut way_index: Vec<_> = l
        .derived
        .way_index
        .iter()
        .map(|g| (g.data, g.geom().lower(), g.geom().upper()))
        .collect();
    way_index.sort_by_key(|e| e.0);

    let node_to_ways: BTreeMap<NodeId, BTreeSet<WayId>> = l
        .derived
        .node_to_ways
        .iter()
        .filter(|(_, idx)| !idx.is_empty())
        .map(|(node, idx)| (*node, idx.iter().map(|&i| l.derived.way_ids[i]).collect()))
        .collect();

    let member_ways: BTreeSet<WayId> = l.render.member_ways.iter().copied().collect();

    let mp = &l.derived.mp;
    let entries: BTreeMap<RelationId, _> = mp
        .entries
        .iter()
        .map(|(id, e)| {
            let polygons: Vec<_> = e
                .polygons
                .iter()
                .map(|p| (&p.verts, &p.ring_starts, &p.tris, p.bbox))
                .collect();
            let t: BTreeMap<_, _> = e.tags.iter().collect();
            (*id, (e.style, polygons, e.bbox, e.area, e.tagged, t))
        })
        .collect();
    fn sorted<K: Ord + Copy + std::hash::Hash, V: Ord + Clone>(
        m: &HashMap<K, Vec<V>>,
    ) -> BTreeMap<K, Vec<V>> {
        m.iter()
            .filter(|(_, v)| !v.is_empty())
            .map(|(k, v)| {
                let mut v = v.clone();
                v.sort_unstable();
                (*k, v)
            })
            .collect()
    }

    vec![
        ("ways", format!("{ways:?}")),
        ("node cache", format!("{nodes:?}")),
        ("node_index", format!("{node_index:?}")),
        ("way_index", format!("{way_index:?}")),
        ("node_to_ways", format!("{node_to_ways:?}")),
        ("member_ways", format!("{member_ways:?}")),
        ("download_rects", format!("{:?}", l.render.download_rects)),
        ("multipolygons", format!("{entries:?}")),
        ("invalid multipolygons", format!("{:?}", mp.invalid)),
        (
            "multipolygon way_to_rels",
            format!("{:?}", sorted(&mp.way_to_rels)),
        ),
        (
            "multipolygon rel_ways",
            format!("{:?}", sorted(&mp.rel_ways)),
        ),
        ("routes", format!("{:?}", mp.routes)),
        ("route_ways", format!("{:?}", sorted(&mp.route_ways))),
        ("restrictions", format!("{:?}", mp.restrictions)),
        (
            "restriction node_to_rels",
            format!("{:?}", sorted(&mp.node_to_rels)),
        ),
        (
            "restriction rel_nodes",
            format!("{:?}", sorted(&mp.rel_nodes)),
        ),
    ]
}

/// The layer's derived tables equal those of a layer rebuilt from its data.
pub(super) fn assert_fresh(l: &OsmLayer, step: &str) {
    let data = l.store.osm_data.clone().expect("data");
    let mut fresh = OsmLayer::new_with_data(LayerId(99), "fresh", data);
    fresh.set_stylesheet(l.store.stylesheet.clone());
    let (got, want) = (tables(l), tables(&fresh));
    for ((name, got), (_, want)) in got.iter().zip(&want) {
        assert_eq!(got, want, "{step}: {name} differs from a fresh rebuild");
    }
    // The layer's bounding box is only ever extended, so after edits it may
    // be larger than a fresh one, never smaller.
    if let Some(f) = fresh.derived.layer_bbox {
        let b = l
            .derived
            .layer_bbox
            .unwrap_or_else(|| panic!("{step}: layer_bbox is missing"));
        assert!(
            b.min_x <= f.min_x && b.min_y <= f.min_y && b.max_x >= f.max_x && b.max_y >= f.max_y,
            "{step}: layer_bbox {b:?} does not cover the fresh {f:?}"
        );
    }
}

#[test]
#[should_panic(expected = "differs from a fresh rebuild")]
fn the_comparison_notices_a_stale_table() {
    let mut l = layer();
    l.derived.way_bboxes[0] = None;
    assert_fresh(&l, "a table patched wrongly");
}

fn start() -> OsmLayer {
    let l = layer();
    assert_fresh(&l, "the fixture");
    l
}

fn all_kinds_of_tag_edit_target() -> [(FeatureKind, i64); 8] {
    [
        (FeatureKind::Way, 100),
        (FeatureKind::Way, 102),
        (FeatureKind::Way, 103),
        (FeatureKind::Node, 7),
        (FeatureKind::Node, 8),
        (FeatureKind::Node, 3),
        (FeatureKind::Relation, 200),
        (FeatureKind::Relation, 201),
    ]
}

#[test]
fn commit_node_moves_matches_a_fresh_rebuild() {
    let mut l = start();
    let there = [
        (NodeId(3), LatLon::new(40.0004, -73.9975)),
        (NodeId(22), LatLon::new(40.0125, -73.9875)),
        (NodeId(7), LatLon::new(40.0011, -74.0003)),
        (NodeId(8), LatLon::new(40.0013, -73.9990)),
        (NodeId(1), LatLon::new(39.9996, -74.0004)),
    ];
    l.commit_node_moves(&there).unwrap();
    assert_fresh(&l, "after moving five nodes");
    let back = [
        (NodeId(3), LatLon::new(40.0, -73.998)),
        (NodeId(22), LatLon::new(40.012, -73.988)),
        (NodeId(7), LatLon::new(40.001, -74.0)),
        (NodeId(8), LatLon::new(40.001, -73.999)),
        (NodeId(1), LatLon::new(40.0, -74.0)),
    ];
    l.commit_node_moves(&back).unwrap();
    assert_fresh(&l, "after moving them back");
}

#[test]
fn set_tag_matches_a_fresh_rebuild() {
    let mut l = start();
    l.set_tag(FeatureKind::Way, 100, "highway", "primary")
        .unwrap();
    assert_fresh(&l, "retyping the road");
    l.set_tag(FeatureKind::Way, 102, "landuse", "forest")
        .unwrap();
    assert_fresh(&l, "tagging the building ring as a wood too");
    l.set_tag(FeatureKind::Way, 103, "building", "yes").unwrap();
    assert_fresh(&l, "tagging the multipolygon's outer way");
    l.set_tag(FeatureKind::Node, 7, "amenity", "cafe").unwrap();
    assert_fresh(&l, "retagging the point");
    l.set_tag(FeatureKind::Node, 8, "name", "x").unwrap();
    assert_fresh(&l, "tagging a loose node");
    l.set_tag(FeatureKind::Node, 3, "highway", "traffic_signals")
        .unwrap();
    assert_fresh(&l, "tagging the junction");
    l.set_tag(FeatureKind::Relation, 200, "natural", "wood")
        .unwrap();
    assert_fresh(&l, "retagging the multipolygon");
    l.set_tag(FeatureKind::Relation, 201, "route", "bicycle")
        .unwrap();
    assert_fresh(&l, "retagging the route");
    l.set_tag(
        FeatureKind::Relation,
        202,
        "restriction",
        "only_straight_on",
    )
    .unwrap();
    assert_fresh(&l, "retagging the restriction");
    assert_eq!(
        l.set_tag(FeatureKind::Way, 999, "a", "b"),
        Err(EditError::UnknownWay(WayId(999)))
    );
    assert_fresh(&l, "tagging a way that is not there");
}

#[test]
fn remove_tag_matches_a_fresh_rebuild() {
    let mut l = start();
    for (kind, id, key) in [
        (FeatureKind::Way, 100, "highway"),
        (FeatureKind::Way, 102, "building"),
        (FeatureKind::Node, 7, "amenity"),
        (FeatureKind::Relation, 200, "natural"),
        (FeatureKind::Relation, 200, "type"),
        (FeatureKind::Relation, 201, "route"),
        (FeatureKind::Relation, 202, "restriction"),
        (FeatureKind::Node, 3, "no_such_key"),
    ] {
        l.remove_tag(kind, id, key).unwrap();
        assert_fresh(&l, &format!("removing {key} from {kind:?} {id}"));
    }
}

#[test]
fn tag_edits_match_a_fresh_rebuild_on_every_kind_of_target() {
    let mut l = start();
    for (kind, id) in all_kinds_of_tag_edit_target() {
        l.set_tag(kind, id, "note", "n").unwrap();
        assert_fresh(&l, &format!("noting {kind:?} {id}"));
        l.remove_tag(kind, id, "note").unwrap();
        assert_fresh(&l, &format!("un-noting {kind:?} {id}"));
    }
}

#[test]
fn create_node_matches_a_fresh_rebuild() {
    let mut l = start();
    let a = l.create_node(LatLon::new(40.002, -73.999), None).unwrap();
    assert_fresh(&l, "after a node with a fresh id");
    let b = l
        .create_node(LatLon::new(40.003, -73.997), Some(NodeId(-500)))
        .unwrap();
    assert_eq!(b, NodeId(-500));
    assert_fresh(&l, "after a node with a forced id");
    assert_eq!(
        l.create_node(LatLon::new(40.0, -74.0), Some(a)),
        Err(EditError::IdInUse(FeatureKind::Node, a.get()))
    );
    assert_fresh(&l, "after refusing an id that is taken");
}

#[test]
fn add_node_matches_a_fresh_rebuild() {
    let mut l = start();
    l.add_node(LatLon::new(40.002, -73.999));
    assert_fresh(&l, "after one node");
    l.add_node(LatLon::new(40.2, -73.5));
    assert_fresh(&l, "after a node far outside the data");
}

#[test]
fn add_way_matches_a_fresh_rebuild() {
    let mut l = start();
    let a = l.add_node(LatLon::new(40.002, -73.999));
    let b = l.add_node(LatLon::new(40.002, -73.996));
    let c = l.add_node(LatLon::new(40.004, -73.996));
    l.add_way(vec![NodeId(1), a], Tags::new());
    assert_fresh(&l, "after an untagged open way off the road");
    let ring = l.add_way(vec![a, b, c, a], Tags::from([("building", "yes")]));
    assert_fresh(&l, "after a closed building");
    l.add_way(
        vec![NodeId(8), NodeId(9)],
        Tags::from([("highway", "path")]),
    );
    assert_fresh(&l, "after a way over two loose nodes");
    l.add_way(vec![NodeId(ring.get())], Tags::new());
    assert_fresh(&l, "after a way naming a way id as a node");
}

#[test]
fn extend_way_matches_a_fresh_rebuild() {
    let mut l = start();
    l.extend_way(WayId(106), NodeId(8)).unwrap();
    assert_fresh(&l, "extending a path onto a loose node");
    l.extend_way(WayId(100), NodeId(9)).unwrap();
    assert_fresh(&l, "extending a route member road");
    l.extend_way(WayId(105), NodeId(3)).unwrap();
    assert_fresh(&l, "extending onto the three-way junction");
    assert_eq!(
        l.extend_way(WayId(999), NodeId(3)),
        Err(EditError::UnknownWay(WayId(999)))
    );
    assert_fresh(&l, "extending a way that is not there");
}

#[test]
fn insert_node_into_way_matches_a_fresh_rebuild() {
    let mut l = start();
    l.insert_node_into_way(WayId(100), 1, LatLon::new(40.0003, -73.9985))
        .unwrap();
    assert_fresh(&l, "into the middle of a road");
    l.insert_node_into_way(WayId(102), 2, LatLon::new(40.0025, -73.9965))
        .unwrap();
    assert_fresh(&l, "into a closed ring");
    l.insert_node_into_way(WayId(103), 1, LatLon::new(40.0101, -73.9990))
        .unwrap();
    assert_fresh(&l, "into a multipolygon member");
    l.insert_node_into_way(WayId(101), 3, LatLon::new(40.003, -73.998))
        .unwrap();
    assert_fresh(&l, "at the end of a road");
}

#[test]
fn remove_node_matches_a_fresh_rebuild() {
    let mut l = start();
    l.remove_node(NodeId(8)).unwrap();
    assert_fresh(&l, "removing a loose node");
    l.remove_node(NodeId(9)).unwrap();
    assert_fresh(&l, "removing another");
    l.remove_node(NodeId(7)).unwrap();
    assert_fresh(&l, "removing the tagged point");
}

/// Take node or way `id` out of every relation that lists it, as an editor
/// must before the layer lets it delete the feature.
fn leave_relations(l: &mut OsmLayer, kind: FeatureKind, id: i64) {
    let (member_type, relations) = match kind {
        FeatureKind::Node => (MemberType::Node, l.relations_containing_node(NodeId(id))),
        FeatureKind::Way => (MemberType::Way, l.relations_containing_way(WayId(id))),
        FeatureKind::Relation => return,
    };
    for relation_id in relations {
        let mut members = l.relation(relation_id).unwrap().members;
        members.retain(|m| !(m.member_type == member_type && m.reference == id));
        l.set_relation_members(relation_id, members).unwrap();
    }
    assert_fresh(l, "leaving the relations");
}

#[test]
fn remove_way_matches_a_fresh_rebuild() {
    let mut l = start();
    l.remove_way(WayId(105)).unwrap();
    assert_fresh(&l, "removing a leaf footway");
    assert!(matches!(
        l.remove_way(WayId(100)),
        Err(EditError::InRelation { id: 100, .. })
    ));
    assert_fresh(&l, "refusing a way that a relation still lists");
    leave_relations(&mut l, FeatureKind::Way, 100);
    l.remove_way(WayId(100)).unwrap();
    assert_fresh(&l, "removing the route and restriction member road");
    leave_relations(&mut l, FeatureKind::Way, 103);
    l.remove_way(WayId(103)).unwrap();
    assert_fresh(&l, "removing the multipolygon's outer way");
    l.remove_way(WayId(102)).unwrap();
    assert_fresh(&l, "removing the building");
}

#[test]
fn remove_node_from_way_matches_a_fresh_rebuild() {
    let mut l = start();
    l.remove_node_from_way(WayId(100), 3).unwrap();
    assert_fresh(&l, "dropping a road's end node");
    l.remove_node_from_way(WayId(102), 1).unwrap();
    assert_fresh(&l, "dropping a ring vertex");
    l.remove_node_from_way(WayId(101), 0).unwrap();
    assert_fresh(&l, "dropping a road's start node, a junction");
    l.remove_node_from_way(WayId(103), 1).unwrap();
    assert_fresh(&l, "dropping a multipolygon outer vertex");
}

#[test]
fn reverse_way_matches_a_fresh_rebuild() {
    let mut l = start();
    for id in [100, 102, 103, 104] {
        assert!(l.reverse_way(WayId(id)).is_ok());
        assert_fresh(&l, &format!("reversing way {id}"));
    }
    assert_eq!(
        l.reverse_way(WayId(999)),
        Err(EditError::UnknownWay(WayId(999)))
    );
    assert_fresh(&l, "reversing a way that is not there");
}

#[test]
fn set_way_nodes_matches_a_fresh_rebuild() {
    let mut l = start();
    assert!(l
        .set_way_nodes(WayId(100), vec![NodeId(1), NodeId(2), NodeId(3)])
        .is_ok());
    assert_fresh(&l, "shortening a road");
    assert!(l
        .set_way_nodes(
            WayId(102),
            vec![NodeId(6), NodeId(13), NodeId(12), NodeId(11), NodeId(6)]
        )
        .is_ok());
    assert_fresh(&l, "re-winding a ring");
    assert!(l
        .set_way_nodes(
            WayId(103),
            vec![NodeId(21), NodeId(22), NodeId(23), NodeId(20), NodeId(21)]
        )
        .is_ok());
    assert_fresh(&l, "rotating a multipolygon's outer ring");
    assert!(l
        .set_way_nodes(
            WayId(101),
            vec![NodeId(3), NodeId(5), NodeId(13), NodeId(6)]
        )
        .is_ok());
    assert_fresh(&l, "re-routing a road through a ring node");
    assert!(l
        .set_way_nodes(WayId(106), vec![NodeId(8), NodeId(9)])
        .is_ok());
    assert_fresh(&l, "moving a path onto loose nodes");
    assert_eq!(
        l.set_way_nodes(WayId(999), vec![NodeId(1), NodeId(2)]),
        Err(EditError::UnknownWay(WayId(999)))
    );
    assert_fresh(&l, "setting the nodes of a way that is not there");
}

#[test]
fn delete_and_restore_feature_match_a_fresh_rebuild() {
    let mut l = start();
    let loose = l.delete_feature(FeatureKind::Node, 8).unwrap();
    assert_fresh(&l, "deleting a loose node");
    let footway = l.delete_feature(FeatureKind::Way, 105).unwrap();
    assert_fresh(&l, "deleting a footway");
    let path = l.delete_feature(FeatureKind::Way, 106).unwrap();
    assert_fresh(&l, "deleting a path");
    let end = l.delete_feature(FeatureKind::Node, 14).unwrap();
    assert_fresh(&l, "deleting the path's now unused end node");
    leave_relations(&mut l, FeatureKind::Way, 103);
    let outer = l.delete_feature(FeatureKind::Way, 103).unwrap();
    assert_fresh(&l, "deleting a multipolygon's outer way");
    leave_relations(&mut l, FeatureKind::Way, 100);
    let road = l.delete_feature(FeatureKind::Way, 100).unwrap();
    assert_fresh(&l, "deleting the route and restriction member road");

    assert_eq!(
        l.delete_feature(FeatureKind::Node, 3).unwrap_err(),
        EditError::NodeInWay(NodeId(3))
    );
    assert_fresh(&l, "refusing a node that a way still uses");

    for (what, snapshot) in [
        ("the road", road),
        ("the outer way", outer),
        ("the path's end node", end),
        ("the path", path),
        ("the footway", footway),
        ("the loose node", loose),
    ] {
        l.restore_feature(snapshot).unwrap();
        assert_fresh(&l, &format!("restoring {what}"));
    }
}

#[test]
fn set_relation_members_matches_a_fresh_rebuild() {
    let mut l = start();
    l.set_relation_members(RelationId(200), vec![member(MemberType::Way, 103, "outer")])
        .unwrap();
    assert_fresh(&l, "dropping the hole");
    l.set_relation_members(
        RelationId(200),
        vec![
            member(MemberType::Way, 103, "outer"),
            member(MemberType::Way, 104, "inner"),
            member(MemberType::Way, 102, "inner"),
        ],
    )
    .unwrap();
    assert_fresh(&l, "adding a second hole outside the outer ring");
    l.set_relation_members(
        RelationId(201),
        vec![
            member(MemberType::Way, 101, ""),
            member(MemberType::Way, 105, ""),
        ],
    )
    .unwrap();
    assert_fresh(&l, "re-routing the route");
    l.set_relation_members(
        RelationId(202),
        vec![
            member(MemberType::Way, 100, "from"),
            member(MemberType::Node, 5, "via"),
            member(MemberType::Way, 101, "to"),
        ],
    )
    .unwrap();
    assert_fresh(&l, "moving the restriction's via node");
    assert_eq!(
        l.set_relation_members(RelationId(999), vec![]),
        Err(EditError::UnknownRelation(RelationId(999)))
    );
    assert_fresh(&l, "setting the members of a relation that is not there");
}

#[test]
fn create_relation_matches_a_fresh_rebuild() {
    let mut l = start();
    let wood = l
        .create_relation(
            Tags::from([("type", "multipolygon"), ("natural", "wood")]),
            vec![member(MemberType::Way, 102, "outer")],
        )
        .unwrap();
    assert_fresh(&l, "after a multipolygon over the building ring");
    let route = l
        .create_relation(
            Tags::from([("type", "route"), ("route", "foot")]),
            vec![
                member(MemberType::Way, 105, ""),
                member(MemberType::Way, 106, ""),
            ],
        )
        .unwrap();
    assert_fresh(&l, "after a route over two leaf ways");
    l.create_relation(
        Tags::from([("type", "site")]),
        vec![
            member(MemberType::Relation, wood.get(), ""),
            member(MemberType::Relation, route.get(), ""),
        ],
    )
    .unwrap();
    assert_fresh(&l, "after a relation of relations");
}

#[test]
fn delete_and_restore_relation_match_a_fresh_rebuild() {
    let mut l = start();
    let mut snapshots = Vec::new();
    for id in [202, 201, 200] {
        snapshots.push(l.delete_relation(RelationId(id)).unwrap());
        assert_fresh(&l, &format!("deleting relation {id}"));
    }
    for snapshot in snapshots.into_iter().rev() {
        let id = snapshot.relation.id;
        assert!(l.restore_relation(snapshot).is_ok());
        assert_fresh(&l, &format!("restoring relation {id}"));
    }
}

#[test]
fn purge_and_restore_purged_match_a_fresh_rebuild() {
    let mut l = start();
    let purged = l.purge_features(&[NodeId(14), NodeId(8)], &[WayId(106)], &[RelationId(201)]);
    assert!(!purged.is_empty());
    assert_fresh(&l, "after purging a path, its end node and the route");
    let multipolygon = l.purge_features(
        &[NodeId(24), NodeId(25), NodeId(26)],
        &[WayId(104)],
        &[RelationId(200)],
    );
    assert_fresh(&l, "after purging the hole and the multipolygon");
    l.restore_purged(multipolygon);
    assert_fresh(&l, "after restoring the multipolygon");
    l.restore_purged(purged);
    assert_fresh(&l, "after restoring the path and the route");
}

#[test]
fn merge_download_matches_a_fresh_rebuild() {
    let mut l = start();
    l.commit_node_moves(&[(NodeId(3), LatLon::new(40.0004, -73.9975))])
        .unwrap();
    l.set_tag(FeatureKind::Way, 102, "name", "mine").unwrap();

    let mut incoming = data();
    incoming.nodes.get_mut(&NodeId(7)).unwrap().version = 2;
    incoming
        .nodes
        .insert(NodeId(40), node(40, 20.0, 20.0, &[("shop", "bakery")]));
    incoming.nodes.insert(NodeId(41), node(41, 20.0, 21.0, &[]));
    incoming.nodes.insert(NodeId(42), node(42, 21.0, 21.0, &[]));
    incoming.nodes.insert(NodeId(43), node(43, 21.0, 20.0, &[]));
    incoming.ways.insert(
        WayId(300),
        way(300, &[41, 42, 43, 41], &[("building", "yes")]),
    );
    incoming.ways.get_mut(&WayId(101)).unwrap().version = 2;
    incoming
        .ways
        .get_mut(&WayId(101))
        .unwrap()
        .tags
        .insert("highway".to_string(), "tertiary".to_string());
    incoming.relations.push(OsmRelation {
        id: RelationId(301),
        version: 1,
        tags: tags(&[("type", "multipolygon"), ("landuse", "grass")]),
        members: vec![member(MemberType::Way, 300, "outer")],
    });
    l.merge_download(incoming);
    assert_fresh(&l, "after merging a download over local edits");
}

#[test]
fn a_download_merged_off_the_layer_matches_a_fresh_rebuild() {
    let mut l = start();
    l.set_tag(FeatureKind::Way, 102, "name", "mine").unwrap();
    let mut incoming = data();
    incoming
        .nodes
        .insert(NodeId(40), node(40, 20.0, 20.0, &[("shop", "bakery")]));

    let job = l.begin_download_merge();
    let merged = job.run(incoming);
    assert!(l.finish_download_merge(merged).is_ok());
    assert_fresh(&l, "after installing a merge built off the layer");
    assert!(l.is_modified(), "pending edits stay pending");
}

#[test]
fn a_merge_made_stale_by_an_edit_is_refused_and_redone() {
    let mut l = start();
    let mut incoming = data();
    incoming
        .nodes
        .insert(NodeId(40), node(40, 20.0, 20.0, &[("shop", "bakery")]));

    let job = l.begin_download_merge();
    l.set_tag(FeatureKind::Way, 102, "name", "mine").unwrap();
    let stale = job.run(incoming.clone());
    assert!(l.finish_download_merge(stale).is_err());

    let merged = l.begin_download_merge().run(incoming);
    assert!(l.finish_download_merge(merged).is_ok());
    assert_fresh(&l, "after redoing the stale merge");
    assert_eq!(
        l.feature_counts().map(|(nodes, _)| nodes),
        Some(data().nodes.len() + 1)
    );
}

const OTHER_CSS: &str = "way { width: 4; color: #204060; } \
    way[highway] { width: 5; } \
    way[building] { fill-color: #55aa55; fill-opacity: 0.3; } \
    way:in-relation { color: #ff0000; } \
    node { symbol-size: 5; } \
    node:connection { symbol-shape: cross; }";

fn same_tables(a: &OsmLayer, b: &OsmLayer, step: &str) {
    for ((name, got), (_, want)) in tables(a).iter().zip(&tables(b)) {
        assert_eq!(got, want, "{step}: {name} differs");
    }
}

#[test]
fn set_stylesheet_matches_a_full_rebuild_under_that_stylesheet() {
    let sheet = Arc::new(crate::style::Stylesheet::parse(OTHER_CSS).unwrap());
    let mut l = start();
    l.create_node(LatLon::new(40.002, -73.999), None).unwrap();
    l.set_tag(FeatureKind::Way, 101, "building", "yes").unwrap();
    l.delete_feature(FeatureKind::Way, 106).unwrap();
    l.set_stylesheet(sheet.clone());

    let mut rebuilt = OsmLayer::new_with_data(LayerId(98), "rebuilt", l.get_osm_data().unwrap());
    rebuilt.store.stylesheet = sheet;
    rebuilt.rebuild_caches(&l.get_osm_data().unwrap());
    same_tables(&l, &rebuilt, "set_stylesheet against a full rebuild");
    assert_fresh(&l, "after set_stylesheet on an edited layer");
}

mod apply_change {
    use super::*;
    use crate::layers::osm_layer::Change;

    fn data_mut(l: &mut OsmLayer) -> &mut OsmData {
        Arc::make_mut(l.store.osm_data.as_mut().unwrap())
    }

    #[test]
    fn an_empty_change_bumps_nothing() {
        let mut l = start();
        let revision = l.edit_revision();
        assert!(!l.is_modified());
        l.apply_change(&Change::default());
        assert_eq!(l.edit_revision(), revision);
        assert!(!l.is_modified());
    }

    #[test]
    fn a_change_bumps_the_revision_once_and_marks_modified() {
        let mut l = start();
        let revision = l.edit_revision();
        data_mut(&mut l)
            .nodes
            .insert(NodeId(30), node(30, 5.0, 5.0, &[]));
        l.apply_change(&Change {
            nodes_added: vec![NodeId(30)],
            ..Change::default()
        });
        assert_eq!(l.edit_revision(), revision + 1);
        assert!(l.is_modified());
    }

    #[test]
    fn nodes_added_and_restored() {
        let mut l = start();
        data_mut(&mut l)
            .nodes
            .insert(NodeId(30), node(30, 5.0, 5.0, &[]));
        l.apply_change(&Change {
            nodes_added: vec![NodeId(30)],
            ..Change::default()
        });
        assert_fresh(&l, "a node added");
        data_mut(&mut l)
            .nodes
            .insert(NodeId(31), node(31, 6.0, 5.0, &[("amenity", "cafe")]));
        l.apply_change(&Change {
            nodes_restored: vec![NodeId(31)],
            ..Change::default()
        });
        assert_fresh(&l, "a node restored");
    }

    #[test]
    fn nodes_moved_with_and_without_their_ways() {
        let mut l = start();
        let moved = node(3, 0.5, 2.5, &[]);
        data_mut(&mut l).nodes.insert(NodeId(3), moved);
        l.apply_change(&Change {
            nodes_moved: vec![NodeId(3)],
            ways_reprojected: vec![WayId(100), WayId(101), WayId(106)],
            ..Change::default()
        });
        assert_fresh(&l, "the junction moved");
        data_mut(&mut l)
            .nodes
            .insert(NodeId(8), node(8, 1.5, 1.5, &[]));
        l.apply_change(&Change {
            nodes_moved: vec![NodeId(8)],
            ..Change::default()
        });
        assert_fresh(&l, "a loose node moved");
    }

    #[test]
    fn nodes_removed() {
        let mut l = start();
        data_mut(&mut l).nodes.remove(&NodeId(8));
        l.apply_change(&Change {
            nodes_removed: vec![NodeId(8)],
            ..Change::default()
        });
        assert_fresh(&l, "a loose node removed");
    }

    #[test]
    fn ways_added_and_removed() {
        let mut l = start();
        data_mut(&mut l)
            .ways
            .insert(WayId(110), way(110, &[8, 9], &[("highway", "path")]));
        l.apply_change(&Change {
            ways_added: vec![WayId(110)],
            ..Change::default()
        });
        assert_fresh(&l, "a way added");
        data_mut(&mut l).ways.remove(&WayId(102));
        l.apply_change(&Change {
            ways_removed: vec![WayId(102)],
            ..Change::default()
        });
        assert_fresh(&l, "a building removed");
        data_mut(&mut l).ways.remove(&WayId(103));
        l.apply_change(&Change {
            ways_removed: vec![WayId(103)],
            ..Change::default()
        });
        assert_fresh(&l, "a multipolygon's outer way removed");
    }

    #[test]
    fn way_nodes_replaced() {
        let mut l = start();
        let old = vec![1, 2, 3, 4];
        data_mut(&mut l).ways.get_mut(&WayId(100)).unwrap().nodes =
            vec![NodeId(1), NodeId(2), NodeId(8), NodeId(4)];
        l.apply_change(&Change {
            way_nodes: vec![(WayId(100), old.into_iter().map(NodeId).collect::<Vec<_>>())],
            ..Change::default()
        });
        assert_fresh(&l, "a road's node list replaced");
    }

    #[test]
    fn features_retagged() {
        let mut l = start();
        let d = data_mut(&mut l);
        d.ways
            .get_mut(&WayId(100))
            .unwrap()
            .tags
            .insert("highway".to_string(), "primary".to_string());
        d.nodes
            .get_mut(&NodeId(7))
            .unwrap()
            .tags
            .insert("amenity".to_string(), "cafe".to_string());
        d.relations
            .iter_mut()
            .find(|r| r.id == RelationId(201))
            .unwrap()
            .tags
            .insert("route".to_string(), "bicycle".to_string());
        l.apply_change(&Change {
            retagged: vec![
                (FeatureKind::Way, 100),
                (FeatureKind::Node, 7),
                (FeatureKind::Relation, 201),
            ],
            ..Change::default()
        });
        assert_fresh(&l, "a way, a node and a relation retagged");
    }

    #[test]
    fn relations_created_changed_and_deleted() {
        let mut l = start();
        data_mut(&mut l).relations.push(OsmRelation {
            id: RelationId(203),
            version: 0,
            tags: tags(&[("type", "multipolygon"), ("building", "yes")]),
            members: vec![member(MemberType::Way, 102, "outer")],
        });
        l.apply_change(&Change {
            relations: vec![RelationId(203)],
            ..Change::default()
        });
        assert_fresh(&l, "a relation created");
        data_mut(&mut l)
            .relations
            .iter_mut()
            .find(|r| r.id == RelationId(200))
            .unwrap()
            .members
            .pop();
        l.apply_change(&Change {
            relations: vec![RelationId(200)],
            ..Change::default()
        });
        assert_fresh(&l, "a relation's members replaced");
        data_mut(&mut l)
            .relations
            .retain(|r| r.id != RelationId(201));
        l.apply_change(&Change {
            relations: vec![RelationId(201)],
            ..Change::default()
        });
        assert_fresh(&l, "a relation deleted");
    }
}
