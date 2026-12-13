//! The walls of a multipolygon building, for pushing and pulling them on
//! the tilted map. A multipolygon's rings are assembled from its member
//! ways (several ways may make one ring, and a ring's corners may be nodes
//! two ways share), so a wall is a pair of nodes next to each other in a
//! ring and in exactly one member way. Pushing a wall only moves nodes
//! (see `crate::extrude::plan_push_face`), and a node moved is moved in
//! every way that lists it, so the ways never come apart.
//!
//! Positions are Web Mercator x, y.

use crate::coordinates::{lat_lon_to_mercator, mercator_to_lat_lon, Mercator};
use crate::edit_ops::Recording;
use crate::extrude::SegmentNode;
use crate::ids::{NodeId, RelationId, WayId};
use crate::layers::EditableLayer;
use crate::multipolygon::{assemble, WayMember};

/// One ring of a multipolygon building: its nodes, closed (the first node
/// again at the end), and whether it is a courtyard (an inner ring).
#[derive(Debug, Clone, PartialEq)]
pub struct WallRing {
    pub nodes: Vec<SegmentNode>,
    pub hole: bool,
}

/// The member way a ring segment (wall) lies in, and the index in that
/// way's node list of the first of the segment's two nodes (in the way's
/// own order, which may run against the ring's).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WallOwner {
    pub way: WayId,
    pub index: usize,
}

/// For each segment of the closed ring `ring` (segment `i` runs from
/// `ring[i]` to `ring[i + 1]`), the member way among `ways` that has its
/// two nodes next to each other, in either order. `None` for a segment no
/// way holds (the data changed under the ring).
pub fn ring_segment_ways(ring: &[NodeId], ways: &[(WayId, Vec<NodeId>)]) -> Vec<Option<WallOwner>> {
    let mut by_pair: std::collections::HashMap<(NodeId, NodeId), WallOwner> =
        std::collections::HashMap::new();
    for (way, nodes) in ways {
        for (index, w) in nodes.windows(2).enumerate() {
            let owner = WallOwner { way: *way, index };
            by_pair.entry((w[0], w[1])).or_insert(owner);
            by_pair.entry((w[1], w[0])).or_insert(owner);
        }
    }
    ring.windows(2)
        .map(|w| by_pair.get(&(w[0], w[1])).copied())
        .collect()
}

/// The rings of the multipolygon `relation` in `layer`, assembled from
/// its member ways, outer rings and courtyards alike; `None` when the
/// relation is gone or does not assemble.
pub fn relation_rings(layer: &dyn EditableLayer, relation: RelationId) -> Option<Vec<WallRing>> {
    let rel = layer.relation(relation)?;
    let ways: Vec<(WayId, String, Option<Vec<NodeId>>)> = rel
        .members
        .iter()
        .filter(|m| m.member_type == crate::osm::MemberType::Way)
        .map(|m| {
            let way = WayId(m.reference);
            (way, m.role.clone(), layer.way_node_ids(way))
        })
        .collect();
    let members: Vec<WayMember> = ways
        .iter()
        .map(|(way, role, nodes)| WayMember {
            way_id: *way,
            role,
            nodes: nodes.as_deref(),
        })
        .collect();
    let position = |id: NodeId| {
        layer.node_lat_lon(id).map(|ll| {
            let m = lat_lon_to_mercator(ll);
            (m.x, m.y)
        })
    };
    let mp = assemble(&members, &position).ok()?;
    let ring = |ids: &[NodeId], hole: bool| -> Option<WallRing> {
        let nodes = ids
            .iter()
            .map(|&id| {
                Some(SegmentNode {
                    id: id.get(),
                    pos: position(id)?,
                    movable: true,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(WallRing { nodes, hole })
    };
    let mut out = Vec::new();
    for p in &mp.polygons {
        out.push(ring(&p.outer, false)?);
        for inner in &p.inners {
            out.push(ring(inner, true)?);
        }
    }
    Some(out)
}

/// The member ways of `relation` with their node lists, for
/// [`ring_segment_ways`].
pub fn member_ways(layer: &dyn EditableLayer, relation: RelationId) -> Vec<(WayId, Vec<NodeId>)> {
    layer
        .relation(relation)
        .map(|r| {
            r.members
                .iter()
                .filter(|m| m.member_type == crate::osm::MemberType::Way)
                .filter_map(|m| {
                    let way = WayId(m.reference);
                    Some((way, layer.way_node_ids(way)?))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The ring and segment (index of its first node) of `rings` nearest the
/// point `p`.
pub fn nearest_wall(rings: &[WallRing], p: (f64, f64)) -> Option<(usize, usize)> {
    let dist = |a: (f64, f64), b: (f64, f64)| {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len_sq = dx * dx + dy * dy;
        let t = if len_sq <= f64::EPSILON {
            0.0
        } else {
            (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len_sq).clamp(0.0, 1.0)
        };
        (p.0 - a.0 - t * dx).hypot(p.1 - a.1 - t * dy)
    };
    rings
        .iter()
        .enumerate()
        .flat_map(|(r, ring)| {
            ring.nodes
                .windows(2)
                .enumerate()
                .filter(|(_, w)| w[0].id != w[1].id)
                .map(move |(i, w)| ((r, i), dist(w[0].pos, w[1].pos)))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(at, _)| at)
}

/// Move the nodes of a pushed wall (`moved`: node ids and new Mercator
/// positions) in the layer `rec` records on. Every member way listing a
/// moved node follows it.
pub fn move_wall_nodes(
    rec: &mut Recording<'_>,
    moved: &[(i64, (f64, f64))],
) -> Result<(), crate::layers::EditError> {
    let moves: Vec<(NodeId, crate::coordinates::LatLon)> = moved
        .iter()
        .map(|&(id, (x, y))| (NodeId(id), mercator_to_lat_lon(Mercator::new(x, y))))
        .filter(|&(id, _)| rec.layer().node_lat_lon(id).is_some())
        .collect();
    if moves.is_empty() {
        return Ok(());
    }
    rec.commit_node_moves(&moves)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinates::LatLon;
    use crate::edit_ops::replay;
    use crate::extrude::{plan_extrude, plan_push_face, ExtrudeKind};
    use crate::layers::osm_layer::OsmLayer;
    use crate::layers::LayerId;
    use crate::osm::{MemberType, OsmData, OsmMember, OsmNode, OsmRelation, OsmWay};
    use crate::tags::Tags;
    use std::sync::Arc;

    fn ids(v: &[i64]) -> Vec<NodeId> {
        v.iter().copied().map(NodeId).collect()
    }

    #[test]
    fn ring_segments_map_to_the_member_way_holding_them_across_way_boundaries() {
        // A ring 1-2-3-4-5-6 made of way 10 (1,2,3,4) and way 11 stored
        // backwards (1,6,5,4); nodes 1 and 4 are shared by both.
        let ways = vec![
            (WayId(10), ids(&[1, 2, 3, 4])),
            (WayId(11), ids(&[1, 6, 5, 4])),
        ];
        let ring = ids(&[1, 2, 3, 4, 5, 6, 1]);
        let owners = ring_segment_ways(&ring, &ways);
        let got: Vec<(i64, usize)> = owners
            .iter()
            .map(|o| o.map(|o| (o.way.get(), o.index)).unwrap())
            .collect();
        // 3→4 ends at the shared node in way 10; 4→5 starts there in way 11
        // (at index 2 of its own, reversed, list); 6→1 closes the ring.
        assert_eq!(
            got,
            vec![(10, 0), (10, 1), (10, 2), (11, 2), (11, 1), (11, 0)]
        );
        // A segment no way holds.
        assert_eq!(ring_segment_ways(&ids(&[1, 3]), &ways), vec![None]);
    }

    fn node(data: &mut OsmData, id: i64, lat: f64, lon: f64) {
        data.nodes.insert(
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

    fn way(data: &mut OsmData, id: i64, nodes: &[i64]) {
        data.ways.insert(
            WayId(id),
            OsmWay {
                id: WayId(id),
                nodes: ids(nodes),
                version: 1,
                tags: Tags::new(),
            },
        );
    }

    /// A building with a courtyard, relation 50: the outer ring 1-2-3-4 is
    /// two open ways, 10 (1,2,3) and 11 (3,4,1), and the courtyard
    /// 21-22-23-24 is way 12.
    fn courtyard() -> OsmLayer {
        let mut data = OsmData::default();
        for (id, lat, lon) in [
            (1, 45.0, -93.0),
            (2, 45.0, -92.999),
            (3, 45.001, -92.999),
            (4, 45.001, -93.0),
            (21, 45.0003, -92.9997),
            (22, 45.0003, -92.9993),
            (23, 45.0007, -92.9993),
            (24, 45.0007, -92.9997),
        ] {
            node(&mut data, id, lat, lon);
        }
        way(&mut data, 10, &[1, 2, 3]);
        way(&mut data, 11, &[3, 4, 1]);
        way(&mut data, 12, &[21, 22, 23, 24, 21]);
        let member = |r: i64, role: &str| OsmMember {
            member_type: MemberType::Way,
            reference: r,
            role: role.into(),
        };
        let mut tags = Tags::new();
        tags.insert("type", "multipolygon");
        tags.insert("building", "yes");
        data.relations.push(OsmRelation {
            id: RelationId(50),
            members: vec![
                member(10, "outer"),
                member(11, "outer"),
                member(12, "inner"),
            ],
            version: 1,
            tags,
        });
        OsmLayer::new_with_data(LayerId(1), "L", Arc::new(data))
    }

    fn merc(layer: &OsmLayer, id: i64) -> (f64, f64) {
        let m = lat_lon_to_mercator(layer.node_lat_lon(NodeId(id)).unwrap());
        (m.x, m.y)
    }

    fn close(p: (f64, f64), q: (f64, f64)) -> bool {
        (p.0 - q.0).abs() < 1e-6 && (p.1 - q.1).abs() < 1e-6
    }

    /// The segment of `ring` from node `a` to node `b`, either way round.
    fn segment(ring: &WallRing, a: i64, b: i64) -> usize {
        ring.nodes
            .windows(2)
            .position(|w| (w[0].id, w[1].id) == (a, b) || (w[0].id, w[1].id) == (b, a))
            .unwrap()
    }

    #[test]
    fn the_rings_are_assembled_from_the_member_ways_with_the_courtyard_a_hole() {
        let l = courtyard();
        let rings = relation_rings(&l, RelationId(50)).unwrap();
        assert_eq!(rings.len(), 2);
        assert!(!rings[0].hole && rings[1].hole);
        assert_eq!(rings[0].nodes.len(), 5);
        // Each wall of the outer ring, including the two that meet at the
        // shared node 3, lies in one of the two ways.
        let ring: Vec<NodeId> = rings[0].nodes.iter().map(|n| NodeId(n.id)).collect();
        let owners = ring_segment_ways(&ring, &member_ways(&l, RelationId(50)));
        assert!(owners.iter().all(Option::is_some), "{owners:?}");
        let mut ways: Vec<i64> = owners.iter().map(|o| o.unwrap().way.get()).collect();
        ways.sort();
        assert_eq!(ways, vec![10, 10, 11, 11]);
        // The courtyard's nearest wall is found from a point beside it.
        let x = merc(&l, 22).0;
        let y = (merc(&l, 22).1 + merc(&l, 23).1) / 2.0;
        let (r, s) = nearest_wall(&rings, (x + 0.01, y)).unwrap();
        assert_eq!(r, 1);
        assert_eq!(s, segment(&rings[1], 22, 23));
    }

    #[test]
    fn pushing_an_outer_wall_across_two_ways_moves_its_corners_and_undo_restores_them() {
        let mut l = courtyard();
        let rings = relation_rings(&l, RelationId(50)).unwrap();
        let outer = &rings[0];
        // The east wall 2→3 is in way 10, ending at node 3 which way 11
        // shares. Push it 10 Mercator units east.
        let s = segment(outer, 2, 3);
        let plan = plan_push_face(&outer.nodes, s, (10.0, 0.0)).unwrap();
        let (p2, p3) = (merc(&l, 2), merc(&l, 3));
        let before: Vec<LatLon> = [2, 3].map(|n| l.node_lat_lon(NodeId(n)).unwrap()).into();
        let mut rec = Recording::new(LayerId(1), &mut l);
        move_wall_nodes(&mut rec, &plan.moved).unwrap();
        let ops = rec.into_ops();
        assert!(close(merc(&l, 2), (p2.0 + 10.0, p2.1)));
        assert!(close(merc(&l, 3), (p3.0 + 10.0, p3.1)));
        // Both ways follow the shared node; the ring still assembles.
        let after = relation_rings(&l, RelationId(50)).unwrap();
        assert_eq!(after[0].nodes.len(), 5);
        // Undo puts the corners back.
        let mut failures = Vec::new();
        replay(&ops, false, &mut l, &mut failures);
        assert!(failures.is_empty(), "{failures:?}");
        assert_eq!(l.node_lat_lon(NodeId(2)), Some(before[0]));
        assert_eq!(l.node_lat_lon(NodeId(3)), Some(before[1]));
    }

    #[test]
    fn pushing_a_courtyard_wall_back_grows_the_courtyard() {
        let mut l = courtyard();
        let rings = relation_rings(&l, RelationId(50)).unwrap();
        let yard = &rings[1];
        // The courtyard's east wall 22→23, pushed 5 units further east
        // (away from the courtyard): its corners slide along the north and
        // south courtyard walls.
        let s = segment(yard, 22, 23);
        let (p22, p23) = (merc(&l, 22), merc(&l, 23));
        let plan = plan_push_face(&yard.nodes, s, (5.0, 0.0)).unwrap();
        let mut rec = Recording::new(LayerId(1), &mut l);
        move_wall_nodes(&mut rec, &plan.moved).unwrap();
        let ops = rec.into_ops();
        assert!(close(merc(&l, 22), (p22.0 + 5.0, p22.1)), "{plan:?}");
        assert!(close(merc(&l, 23), (p23.0 + 5.0, p23.1)), "{plan:?}");
        let area = |l: &OsmLayer| {
            let r = &relation_rings(l, RelationId(50)).unwrap()[1];
            let pts: Vec<(f64, f64)> = r.nodes[..r.nodes.len() - 1].iter().map(|n| n.pos).collect();
            crate::multipolygon::ring_area(&pts)
        };
        let grown = area(&l);
        // Cmd moves it straight: the same here, as the neighbours are square
        // to it.
        let moved = plan_extrude(&yard.nodes, s, (5.0, 0.0), ExtrudeKind::Move).unwrap();
        assert_eq!(moved.moved.len(), 2);
        let mut failures = Vec::new();
        replay(&ops, false, &mut l, &mut failures);
        assert!(failures.is_empty());
        assert!(grown > area(&l));
        assert!(close(merc(&l, 22), p22));
    }
}
