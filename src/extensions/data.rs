//! What an extension may read of the editing layer: `query-area`,
//! `get-features` and `relations-of`, answered from a snapshot of the
//! layer's `OsmData`.

use std::collections::HashSet;

use crate::ids::{NodeId, WayId};
use crate::osm::{MemberType, OsmData, OsmNode, OsmRelation, OsmWay};
use crate::tags::Tags;

use super::runtime::{
    Bounds, FeatureKind, FeatureRef, Features, LatLon, Member, NodeData, RelationData, WayData,
};

/// The most features one answer holds, so a huge area cannot make an
/// extension (or the app's memory) pay for the whole planet.
pub const MAX_FEATURES: usize = 200_000;

fn tags(t: &Tags) -> Vec<(String, String)> {
    t.to_sorted_vec()
}

fn node(n: &OsmNode) -> NodeData {
    NodeData {
        id: n.id.get(),
        at: LatLon {
            lat: n.lat,
            lon: n.lon,
        },
        tags: tags(&n.tags),
    }
}

fn way(w: &OsmWay) -> WayData {
    WayData {
        id: w.id.get(),
        nodes: NodeId::to_raw_vec(&w.nodes),
        tags: tags(&w.tags),
    }
}

fn relation(r: &OsmRelation) -> RelationData {
    RelationData {
        id: r.id.get(),
        members: r
            .members
            .iter()
            .map(|m| Member {
                kind: match m.member_type {
                    MemberType::Node => FeatureKind::Node,
                    MemberType::Way => FeatureKind::Way,
                    MemberType::Relation => FeatureKind::Relation,
                },
                id: m.reference,
                role: m.role.clone(),
            })
            .collect(),
        tags: tags(&r.tags),
    }
}

/// Collects features without repeating one, up to [`MAX_FEATURES`].
#[derive(Default)]
struct Collector {
    nodes: Vec<NodeData>,
    ways: Vec<WayData>,
    relations: Vec<RelationData>,
    seen_nodes: HashSet<NodeId>,
    seen_ways: HashSet<WayId>,
    seen_relations: HashSet<i64>,
}

impl Collector {
    fn full(&self) -> bool {
        self.nodes.len() + self.ways.len() + self.relations.len() >= MAX_FEATURES
    }

    fn add_node(&mut self, n: &OsmNode) {
        if !self.full() && self.seen_nodes.insert(n.id) {
            self.nodes.push(node(n));
        }
    }

    /// A way and its nodes (the ones the layer holds).
    fn add_way(&mut self, data: &OsmData, w: &OsmWay) {
        if self.full() || !self.seen_ways.insert(w.id) {
            return;
        }
        self.ways.push(way(w));
        for id in &w.nodes {
            if let Some(n) = data.nodes.get(id) {
                self.add_node(n);
            }
        }
    }

    fn add_relation(&mut self, r: &OsmRelation) {
        if !self.full() && self.seen_relations.insert(r.id.get()) {
            self.relations.push(relation(r));
        }
    }

    fn finish(self) -> Features {
        Features {
            nodes: self.nodes,
            ways: self.ways,
            relations: self.relations,
        }
    }
}

fn inside(area: &Bounds, n: &OsmNode) -> bool {
    n.lat >= area.min_lat && n.lat <= area.max_lat && n.lon >= area.min_lon && n.lon <= area.max_lon
}

fn members_of_ways(r: &OsmRelation, ways: &HashSet<WayId>) -> bool {
    r.members
        .iter()
        .any(|m| m.member_type == MemberType::Way && ways.contains(&WayId(m.reference)))
}

/// Nodes inside `area`, ways with a node inside it (with all their nodes),
/// and relations with a member among those ways.
pub fn query_area(data: &OsmData, area: &Bounds) -> Features {
    let mut out = Collector::default();
    let mut inside_nodes: HashSet<NodeId> = HashSet::new();
    for n in data.nodes.values() {
        if inside(area, n) {
            inside_nodes.insert(n.id);
            out.add_node(n);
        }
    }
    for w in data.ways.values() {
        if w.nodes.iter().any(|id| inside_nodes.contains(id)) {
            out.add_way(data, w);
        }
    }
    let ways = out.seen_ways.clone();
    for r in &data.relations {
        if members_of_ways(r, &ways) {
            out.add_relation(r);
        }
    }
    out.finish()
}

/// The features named, with what they need: a way's nodes; a relation's
/// members that the layer holds, with the ways' nodes.
pub fn get_features(data: &OsmData, refs: &[FeatureRef]) -> Features {
    let mut out = Collector::default();
    for r in refs {
        match r.kind {
            FeatureKind::Node => {
                if let Some(n) = data.nodes.get(&NodeId(r.id)) {
                    out.add_node(n);
                }
            }
            FeatureKind::Way => {
                if let Some(w) = data.ways.get(&WayId(r.id)) {
                    out.add_way(data, w);
                }
            }
            FeatureKind::Relation => {
                let Some(rel) = data.relations.iter().find(|x| x.id.get() == r.id) else {
                    continue;
                };
                out.add_relation(rel);
                for m in &rel.members {
                    match m.member_type {
                        MemberType::Node => {
                            if let Some(n) = data.nodes.get(&NodeId(m.reference)) {
                                out.add_node(n);
                            }
                        }
                        MemberType::Way => {
                            if let Some(w) = data.ways.get(&WayId(m.reference)) {
                                out.add_way(data, w);
                            }
                        }
                        MemberType::Relation => {}
                    }
                }
            }
        }
    }
    out.finish()
}

/// The relations that have `feature` as a member.
pub fn relations_of(data: &OsmData, feature: &FeatureRef) -> Vec<RelationData> {
    let kind = match feature.kind {
        FeatureKind::Node => MemberType::Node,
        FeatureKind::Way => MemberType::Way,
        FeatureKind::Relation => MemberType::Relation,
    };
    data.relations
        .iter()
        .filter(|r| {
            r.members
                .iter()
                .any(|m| m.member_type == kind && m.reference == feature.id)
        })
        .map(relation)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::RelationId;
    use crate::osm::OsmMember;

    fn n(id: i64, lat: f64, lon: f64) -> OsmNode {
        OsmNode {
            id: NodeId(id),
            lat,
            lon,
            version: 1,
            tags: Tags::new(),
        }
    }

    fn data() -> OsmData {
        let mut d = OsmData::default();
        for (id, lat, lon) in [(1, 0.0, 0.0), (2, 0.0, 1.0), (3, 1.0, 1.0), (4, 50.0, 50.0)] {
            d.nodes.insert(NodeId(id), n(id, lat, lon));
        }
        d.ways.insert(
            WayId(10),
            OsmWay {
                id: WayId(10),
                nodes: vec![NodeId(1), NodeId(2), NodeId(3), NodeId(1)],
                version: 1,
                tags: Tags::from_pairs([("building".to_string(), "yes".to_string())]),
            },
        );
        d.relations.push(OsmRelation {
            id: RelationId(100),
            members: vec![OsmMember {
                member_type: MemberType::Way,
                reference: 10,
                role: "outline".into(),
            }],
            version: 1,
            tags: Tags::new(),
        });
        d
    }

    fn area(min_lat: f64, min_lon: f64, max_lat: f64, max_lon: f64) -> Bounds {
        Bounds {
            min_lat,
            min_lon,
            max_lat,
            max_lon,
        }
    }

    #[test]
    fn an_area_gives_its_nodes_the_ways_through_them_and_their_relations() {
        let d = data();
        // Only node 1 is inside, but the way through it brings all its nodes.
        let f = query_area(&d, &area(-0.5, -0.5, 0.5, 0.5));
        assert_eq!(f.ways.len(), 1);
        assert_eq!(f.nodes.len(), 3, "the way's nodes come with it: {f:?}");
        assert_eq!(f.relations.len(), 1);
        assert_eq!(f.ways[0].tags, vec![("building".into(), "yes".into())]);
        // Far from everything: nothing.
        let none = query_area(&d, &area(10.0, 10.0, 20.0, 20.0));
        assert!(none.nodes.is_empty() && none.ways.is_empty() && none.relations.is_empty());
    }

    #[test]
    fn a_relation_comes_with_its_member_ways_and_their_nodes() {
        let d = data();
        let f = get_features(
            &d,
            &[FeatureRef {
                kind: FeatureKind::Relation,
                id: 100,
            }],
        );
        assert_eq!((f.relations.len(), f.ways.len(), f.nodes.len()), (1, 1, 3));
        // A feature the layer lacks is left out.
        let missing = get_features(
            &d,
            &[FeatureRef {
                kind: FeatureKind::Way,
                id: 99,
            }],
        );
        assert!(missing.ways.is_empty());
    }

    #[test]
    fn relations_of_finds_the_parents_of_a_way() {
        let d = data();
        let way = FeatureRef {
            kind: FeatureKind::Way,
            id: 10,
        };
        assert_eq!(relations_of(&d, &way).len(), 1);
        let node = FeatureRef {
            kind: FeatureKind::Node,
            id: 1,
        };
        assert!(relations_of(&d, &node).is_empty());
    }
}
