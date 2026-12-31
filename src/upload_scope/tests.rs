use super::*;
use crate::ids::{NodeId, RelationId, WayId};
use crate::layers::diff::diff_osm_data;
use crate::osm::{OsmMember, OsmNode, OsmRelation, OsmWay};
use crate::tags::Tags;
use FeatureKind::{Node, Relation, Way};

const LAYER: LayerId = LayerId(1);

fn node(id: i64) -> OsmNode {
    OsmNode {
        id: NodeId(id),
        lat: 40.0 + id as f64 / 1000.0,
        lon: -74.0,
        version: 1,
        tags: Tags::new(),
    }
}

fn way(id: i64, nodes: &[i64]) -> OsmWay {
    OsmWay {
        id: WayId(id),
        nodes: nodes.iter().map(|&n| NodeId(n)).collect(),
        version: 1,
        tags: Tags::new(),
    }
}

fn relation(id: i64, ways: &[i64]) -> OsmRelation {
    OsmRelation {
        id: RelationId(id),
        members: ways
            .iter()
            .map(|&reference| OsmMember {
                member_type: MemberType::Way,
                reference,
                role: String::new(),
            })
            .collect(),
        version: 1,
        tags: Tags::new(),
    }
}

fn data(nodes: &[i64], ways: &[(i64, &[i64])], relations: &[(i64, &[i64])]) -> OsmData {
    OsmData {
        nodes: nodes.iter().map(|&n| (NodeId(n), node(n))).collect(),
        ways: ways
            .iter()
            .map(|&(id, n)| (WayId(id), way(id, n)))
            .collect(),
        relations: relations.iter().map(|&(id, w)| relation(id, w)).collect(),
        bounds: Vec::new(),
    }
}

fn moved(data: &mut OsmData, id: i64) {
    data.nodes.get_mut(&NodeId(id)).unwrap().lat += 0.5;
}

/// The ids left in the upload when `selected` is uploaded, as `n1`, `w10`,
/// `r100`, sorted; a `-` prefix on the kind marks a deletion.
fn sent(original: &OsmData, current: &OsmData, selected: &[(FeatureKind, i64)]) -> Vec<String> {
    let diff = diff_osm_data(original, current);
    let selected: Vec<FeatureRef> = selected
        .iter()
        .map(|&(kind, id)| FeatureRef {
            layer_id: LAYER,
            kind,
            id,
        })
        .collect();
    let mut scope = UploadScope::default();
    scope.add_layer(LAYER, original, current, &diff, &selected);
    let d = scope.filter(LAYER, diff);
    let mut out: Vec<String> = Vec::new();
    out.extend(d.created_nodes.iter().map(|n| format!("n{}", n.id.get())));
    out.extend(d.modified_nodes.iter().map(|n| format!("n{}", n.id.get())));
    out.extend(
        d.deleted_node_ids
            .iter()
            .map(|(i, _)| format!("-n{}", i.get())),
    );
    out.extend(d.created_ways.iter().map(|w| format!("w{}", w.id.get())));
    out.extend(d.modified_ways.iter().map(|w| format!("w{}", w.id.get())));
    out.extend(
        d.deleted_way_ids
            .iter()
            .map(|(i, _)| format!("-w{}", i.get())),
    );
    out.extend(
        d.created_relations
            .iter()
            .map(|r| format!("r{}", r.id.get())),
    );
    out.extend(
        d.modified_relations
            .iter()
            .map(|r| format!("r{}", r.id.get())),
    );
    out.sort();
    out
}

#[test]
fn a_selected_node_takes_only_its_own_change() {
    let original = data(&[1, 2], &[], &[]);
    let mut current = original.clone();
    moved(&mut current, 1);
    moved(&mut current, 2);
    assert_eq!(sent(&original, &current, &[(Node, 1)]), ["n1"]);
}

#[test]
fn an_unchanged_selection_sends_nothing() {
    let original = data(&[1, 2], &[], &[]);
    let mut current = original.clone();
    moved(&mut current, 2);
    assert!(sent(&original, &current, &[(Node, 1)]).is_empty());
    assert!(sent(&original, &current, &[]).is_empty());
}

#[test]
fn a_way_takes_its_new_moved_and_deleted_nodes() {
    let original = data(&[1, 2, 3, 9], &[(10, &[1, 2, 3])], &[]);
    let current = {
        let mut d = data(&[1, 2, 9, -4], &[(10, &[1, 2, -4])], &[]);
        d.ways.get_mut(&WayId(10)).unwrap().version = 1;
        moved(&mut d, 1);
        moved(&mut d, 9);
        d
    };
    assert_eq!(
        sent(&original, &current, &[(Way, 10)]),
        ["-n3", "n-4", "n1", "w10"]
    );
}

#[test]
fn a_new_way_takes_its_new_nodes_but_not_an_unrelated_one() {
    let original = data(&[], &[], &[]);
    let current = data(&[-1, -2, -3], &[(-10, &[-1, -2])], &[]);
    assert_eq!(
        sent(&original, &current, &[(Way, -10)]),
        ["n-1", "n-2", "w-10"]
    );
}

#[test]
fn a_deletion_brings_every_edit_that_lets_go_of_the_object() {
    // Node 2 is shared by both ways and deleted; way 20 also gained a new
    // node, which its edit needs.
    let original = data(&[1, 2, 3, 4], &[(10, &[1, 2, 3]), (20, &[2, 4])], &[]);
    let current = data(&[1, 3, 4, -5], &[(10, &[1, 3]), (20, &[-5, 4])], &[]);
    assert_eq!(
        sent(&original, &current, &[(Way, 10)]),
        ["-n2", "n-5", "w10", "w20"]
    );
}

#[test]
fn a_split_way_takes_its_new_piece_and_the_relation_that_gained_it() {
    let original = data(&[1, 2, 3], &[(10, &[1, 2, 3])], &[(100, &[10])]);
    let current = data(
        &[1, 2, 3],
        &[(10, &[1, 2]), (-11, &[2, 3])],
        &[(100, &[10, -11])],
    );
    assert_eq!(
        sent(&original, &current, &[(Way, 10)]),
        ["r100", "w-11", "w10"]
    );
}

#[test]
fn a_joined_way_takes_the_way_it_absorbed() {
    let original = data(&[1, 2, 3], &[(10, &[1, 2]), (20, &[2, 3])], &[]);
    let current = data(&[1, 2, 3], &[(10, &[1, 2, 3])], &[]);
    assert_eq!(sent(&original, &current, &[(Way, 10)]), ["-w20", "w10"]);
}

#[test]
fn an_unrelated_deletion_and_new_way_stay_behind() {
    let original = data(&[1, 2, 3, 4], &[(10, &[1, 2]), (20, &[3, 4])], &[]);
    let mut current = data(&[1, 2, 3, 4, -5], &[(10, &[1, 2]), (-30, &[1, -5])], &[]);
    current.ways.get_mut(&WayId(10)).unwrap().tags = Tags::from([("name", "A")]);
    assert_eq!(sent(&original, &current, &[(Way, 10)]), ["w10"]);
}

#[test]
fn a_relation_takes_its_new_members_and_leaves_moved_ones() {
    let original = data(&[1, 2], &[(10, &[1, 2])], &[(100, &[10])]);
    let mut current = data(
        &[1, 2, -3, -4],
        &[(10, &[1, 2]), (-20, &[-3, -4])],
        &[(100, &[10, -20])],
    );
    moved(&mut current, 1);
    assert_eq!(
        sent(&original, &current, &[(Relation, 100)]),
        ["n-3", "n-4", "r100", "w-20"]
    );
}

#[test]
fn the_scope_follows_new_objects_to_their_server_ids() {
    let original = data(&[], &[], &[]);
    let current = data(&[-1], &[], &[]);
    let diff = diff_osm_data(&original, &current);
    let selected = [FeatureRef {
        layer_id: LAYER,
        kind: Node,
        id: -1,
    }];
    let mut scope = UploadScope::default();
    scope.add_layer(LAYER, &original, &current, &diff, &selected);

    let mut result = UploadResult::default();
    result.node_id_remap.insert(NodeId(-1), (NodeId(50), 1));
    scope.remap(&result);

    let original = data(&[50], &[], &[]);
    let mut current = original.clone();
    moved(&mut current, 50);
    let left = scope.filter(LAYER, diff_osm_data(&original, &current));
    assert_eq!(left.modified_nodes.len(), 1);
}
