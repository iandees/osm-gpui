//! The tilted map's buildings follow edits chunk by chunk: an edit re-meshes
//! only the chunks of the buildings it changed, and leaves them as a full
//! rebuild of the edited data would.

use crate::coordinates::LatLon;
use crate::ids::{NodeId, RelationId, WayId};
use crate::layers::osm_layer::OsmLayer;
use crate::layers::{EditableLayer, LayerId};
use crate::osm::{MemberType, OsmData, OsmMember, OsmNode, OsmRelation, OsmWay};
use crate::selection::FeatureKind;
use crate::tags::Tags;
use std::sync::Arc;

/// A chunk (z16 tile) is about 0.0055° wide here.
const LAT: f64 = 40.0;
const LON: f64 = -74.0;

/// Four nodes `first..first + 4`, a square 0.0003° wide at (`lat`, `lon`)
/// off the origin.
fn square(first: i64, lat: f64, lon: f64) -> Vec<OsmNode> {
    [(0.0, 0.0), (0.0, 0.0003), (0.0003, 0.0003), (0.0003, 0.0)]
        .iter()
        .enumerate()
        .map(|(k, (dlat, dlon))| OsmNode {
            id: NodeId(first + k as i64),
            lat: LAT + lat + dlat,
            lon: LON + lon + dlon,
            version: 1,
            tags: Tags::new(),
        })
        .collect()
}

fn ring_way(id: i64, first: i64, t: &[(&str, &str)]) -> OsmWay {
    OsmWay {
        id: WayId(id),
        nodes: NodeId::from_raw_vec(&[first, first + 1, first + 2, first + 3, first]),
        version: 1,
        tags: Tags::from(t),
    }
}

/// Building 1 and building 2 in chunks of their own; outline 3 drawn as
/// its part 4 (a smaller square inside it); multipolygon building 50 with
/// outer way 60.
fn data() -> OsmData {
    let mut d = OsmData::default();
    let mut part = square(41, 0.02, 0.0);
    for n in &mut part {
        n.lat = LAT + 0.02 + (n.lat - LAT - 0.02) / 3.0 + 0.0001;
        n.lon = LON + (n.lon - LON) / 3.0 + 0.0001;
    }
    let nodes = [
        square(1, 0.0, 0.0),
        square(11, 0.0, 0.02),
        square(31, 0.02, 0.0),
        part,
        square(61, -0.02, 0.0),
    ];
    for n in nodes.into_iter().flatten() {
        d.nodes.insert(n.id, n);
    }
    for w in [
        ring_way(1, 1, &[("building", "yes")]),
        ring_way(2, 11, &[("building", "house")]),
        ring_way(3, 31, &[("building", "yes")]),
        ring_way(4, 41, &[("building:part", "yes"), ("height", "30")]),
        ring_way(60, 61, &[]),
    ] {
        d.ways.insert(w.id, w);
    }
    d.relations.push(OsmRelation {
        id: RelationId(50),
        members: vec![OsmMember {
            member_type: MemberType::Way,
            reference: 60,
            role: "outer".into(),
        }],
        version: 1,
        tags: Tags::from(&[("type", "multipolygon"), ("building", "yes")][..]),
    });
    d
}

/// Bring the buildings up to date and check they are patched (not
/// rebuilt), that `chunks` chunks changed, and that they are what a full
/// rebuild gives.
#[track_caller]
fn patched(l: &OsmLayer, chunks: usize) {
    let (full, tiles) = l.refresh_buildings_for_test();
    assert!(!full, "patched, not rebuilt");
    assert_eq!(tiles.len(), chunks, "chunks changed: {tiles:?}");
    l.buildings_match_full_rebuild().unwrap();
}

#[test]
fn edits_re_mesh_only_the_chunks_of_the_buildings_they_change() {
    let mut l = OsmLayer::new_with_data(LayerId(1), "L", Arc::new(data()));
    let (full, tiles) = l.refresh_buildings_for_test();
    assert!(full, "the first build gathers everything");
    assert_eq!(tiles.len(), 4);
    let solid = |id| crate::map3d::buildings::SolidId::way(id);
    assert!(l.building_solids(solid(3)).is_empty(), "drawn as its part");

    // A tag edit: one building, one chunk.
    l.set_tag(FeatureKind::Way, 1, "height", "50").unwrap();
    patched(&l, 1);
    assert_eq!(l.building_heights(solid(1)).unwrap().top, 50.0);

    // A tag that does not change how it looks: nothing to re-mesh.
    l.set_tag(FeatureKind::Way, 1, "name", "Hall").unwrap();
    patched(&l, 0);

    // Building 2 dragged east into the next chunk: both chunks.
    let moves: Vec<(NodeId, LatLon)> = (11..15)
        .map(|id| {
            let n = &l.get_osm_data().unwrap().nodes[&NodeId(id)];
            (NodeId(id), LatLon::new(n.lat, n.lon + 0.01))
        })
        .collect();
    l.commit_node_moves(&moves).unwrap();
    patched(&l, 2);

    // The part deleted: the outline around it is drawn again; restored, it
    // is drawn as its part again.
    let snapshot = l.delete_feature(FeatureKind::Way, 4).unwrap();
    patched(&l, 1);
    assert_eq!(l.building_solids(solid(3)).len(), 1);
    l.restore_feature(snapshot).unwrap();
    patched(&l, 1);
    assert!(l.building_solids(solid(3)).is_empty());

    // A node of the multipolygon's outer way moved, then its tags.
    let n = l.get_osm_data().unwrap().nodes[&NodeId(63)].clone();
    l.commit_node_moves(&[(NodeId(63), LatLon::new(n.lat + 0.0001, n.lon))])
        .unwrap();
    patched(&l, 1);
    l.set_tag(FeatureKind::Relation, 50, "height", "40")
        .unwrap();
    patched(&l, 1);

    // Several edits between frames are patched together.
    l.set_tag(FeatureKind::Way, 1, "height", "20").unwrap();
    l.set_tag(FeatureKind::Way, 2, "height", "20").unwrap();
    patched(&l, 2);

    // Data loaded again: everything is gathered afresh.
    l.set_osm_data(Arc::new(data()));
    let (full, _) = l.refresh_buildings_for_test();
    assert!(full);
    l.buildings_match_full_rebuild().unwrap();
}
