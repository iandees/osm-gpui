//! Edits that create or restructure building parts, as the `building-3d`
//! extension makes them: cutting a part (or a building without parts) in
//! two across its roof or at a height, and adding a new part. Each runs on
//! a [`Recording`], so the caller makes it one undo step and a failure
//! rolls back whatever was done.
//!
//! Positions are Web Mercator x, y; heights are metres.

use crate::coordinates::{lat_lon_to_mercator, mercator_to_lat_lon, Mercator};
use crate::edit_ops::Recording;
use crate::ids::{NodeId, WayId};
use crate::map3d::edit::{
    format_height, part_tags_from, retag_heights, split_at_height, split_ring, Heights, Pt,
    RingVertex, SplitError,
};
use crate::osm::{MemberType, OsmMember};
use crate::selection::{FeatureKind, FeatureRef};
use crate::tags::Tags;

/// Height of a part drawn new, above its base (metres).
pub const NEW_PART_HEIGHT_M: f64 = 3.0;

/// Why a part edit could not be made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PartError {
    /// The way is gone or is not a closed ring.
    NotAClosedWay,
    /// The cut line misses the footprint.
    SplitMisses,
    /// The cut line crosses the footprint more than twice.
    SplitTooMany,
    /// The height is not inside the part's walls.
    HeightOutside,
    /// The layer refused an edit.
    Refused(String),
}

fn refused(e: impl std::fmt::Display) -> PartError {
    PartError::Refused(e.to_string())
}

fn way_tags(rec: &Recording<'_>, way: WayId) -> Option<Tags> {
    rec.layer().feature_tags(&FeatureRef {
        layer_id: rec.layer_id(),
        kind: FeatureKind::Way,
        id: way.get(),
    })
}

/// Whether `tags` are a building outline rather than a part.
pub fn is_outline(tags: &Tags) -> bool {
    tags.get("building:part").is_none_or(|v| v == "no")
        && tags.get("building").is_some_and(|v| v != "no")
}

/// The way's node list (closed) and its ring of Mercator points (open).
fn ring_of(rec: &Recording<'_>, way: WayId) -> Result<(Vec<NodeId>, Vec<Pt>), PartError> {
    let ids = rec
        .layer()
        .way_node_ids(way)
        .ok_or(PartError::NotAClosedWay)?;
    if ids.len() < 4 || ids.first() != ids.last() {
        return Err(PartError::NotAClosedWay);
    }
    let mut ring = Vec::with_capacity(ids.len() - 1);
    for id in &ids[..ids.len() - 1] {
        let ll = rec
            .layer()
            .node_lat_lon(*id)
            .ok_or(PartError::NotAClosedWay)?;
        let m = lat_lon_to_mercator(ll);
        ring.push((m.x, m.y));
    }
    Ok((ids, ring))
}

/// Add `ways` as `part` members of every `type=building` relation `of` is
/// in, so a building modelled as a relation keeps its parts listed.
fn add_to_building_relations(
    rec: &mut Recording<'_>,
    of: WayId,
    ways: &[WayId],
) -> Result<(), PartError> {
    if ways.is_empty() {
        return Ok(());
    }
    for rel_id in rec.layer().relations_containing_way(of) {
        let Some(rel) = rec.layer().relation(rel_id) else {
            continue;
        };
        if rel.tags.get("type") != Some("building") {
            continue;
        }
        let mut members = rel.members.clone();
        for w in ways {
            members.push(OsmMember {
                member_type: MemberType::Way,
                reference: w.get(),
                role: "part".to_string(),
            });
        }
        rec.set_relation_members(rel_id, members).map_err(refused)?;
    }
    Ok(())
}

/// Insert each new node into every way (other than `skip`) that runs
/// directly between the two nodes of the segment it was cut into, so
/// neighbouring parts and the outline stay joined along that wall.
fn insert_on_shared_edges(
    rec: &mut Recording<'_>,
    inserts: &[(NodeId, NodeId, NodeId)],
    skip: Option<WayId>,
) -> Result<(), PartError> {
    let mut changed: Vec<(WayId, Vec<NodeId>, Vec<NodeId>)> = Vec::new();
    for &(u, v, new_id) in inserts {
        let ways_u = rec.layer().ways_using_node(u);
        let ways_v = rec.layer().ways_using_node(v);
        for way in ways_u.into_iter().filter(|w| ways_v.contains(w)) {
            if Some(way) == skip {
                continue;
            }
            let idx = match changed.iter().position(|c| c.0 == way) {
                Some(i) => i,
                None => {
                    let Some(nodes) = rec.layer().way_node_ids(way) else {
                        continue;
                    };
                    changed.push((way, nodes.clone(), nodes));
                    changed.len() - 1
                }
            };
            let list = &mut changed[idx].2;
            if let Some(pos) = list
                .windows(2)
                .position(|p| (p[0] == u && p[1] == v) || (p[0] == v && p[1] == u))
            {
                list.insert(pos + 1, new_id);
            }
        }
    }
    for (way, before, after) in changed {
        if before != after {
            rec.set_way_nodes(way, after).map_err(refused)?;
        }
    }
    Ok(())
}

/// Set `way`'s tags to `after`, key by key.
fn set_tags(rec: &mut Recording<'_>, way: WayId, after: &Tags) -> Result<(), PartError> {
    let before = way_tags(rec, way).unwrap_or_default();
    let mut keys: Vec<String> = before.keys().chain(after.keys()).cloned().collect();
    keys.sort();
    keys.dedup();
    for key in keys {
        match (before.get(&key), after.get(&key)) {
            (b, Some(a)) if b != Some(a) => rec
                .set_tag(FeatureKind::Way, way.get(), &key, a)
                .map_err(refused)?,
            (Some(_), None) => rec
                .remove_tag(FeatureKind::Way, way.get(), &key)
                .map_err(refused)?,
            _ => {}
        }
    }
    Ok(())
}

fn to_lat_lon(p: Pt) -> crate::coordinates::LatLon {
    mercator_to_lat_lon(Mercator::new(p.0, p.1))
}

/// Cut `way` in two along the line through `p` and `q`. A part keeps one
/// half and a new part, with the same tags, takes the other; a building
/// outline without parts gets the cut nodes and its two halves become its
/// first parts. `snap` is how near the line (Mercator units) a corner is
/// used as a cut point. Returns the way to select.
pub fn split_across(
    rec: &mut Recording<'_>,
    way: WayId,
    p: Pt,
    q: Pt,
    snap: f64,
) -> Result<WayId, PartError> {
    let (ids, ring) = ring_of(rec, way)?;
    let tags = way_tags(rec, way).ok_or(PartError::NotAClosedWay)?;
    let split = split_ring(&ring, p, q, snap).map_err(|e| match e {
        SplitError::NoCrossing => PartError::SplitMisses,
        SplitError::TooManyCrossings => PartError::SplitTooMany,
    })?;
    let m = ring.len();
    let mut new_ids = Vec::with_capacity(split.new_points.len());
    let mut inserts = Vec::new();
    for &(pt, seg) in &split.new_points {
        let id = rec.create_node(to_lat_lon(pt), None).map_err(refused)?;
        new_ids.push(id);
        inserts.push((ids[seg], ids[(seg + 1) % m], id));
    }
    let piece = |vs: &[RingVertex]| -> Vec<NodeId> {
        let mut v: Vec<NodeId> = vs
            .iter()
            .map(|r| match *r {
                RingVertex::Existing(i) => ids[i],
                RingVertex::New(k) => new_ids[k],
            })
            .collect();
        v.push(v[0]);
        v
    };
    let (a, b) = (piece(&split.a), piece(&split.b));
    if is_outline(&tags) {
        insert_on_shared_edges(rec, &inserts, None)?;
        let part = part_tags_from(&tags, true);
        let first = rec.add_way(a, part.clone());
        let second = rec.add_way(b, part);
        add_to_building_relations(rec, way, &[first, second])?;
        Ok(first)
    } else {
        insert_on_shared_edges(rec, &inserts, Some(way))?;
        rec.set_way_nodes(way, a).map_err(refused)?;
        let other = rec.add_way(b, tags);
        add_to_building_relations(rec, way, &[other])?;
        Ok(way)
    }
}

/// Cut `way` (drawn with heights `h`) at height `at` into a lower part
/// (flat-roofed) and an upper part on the same footprint. A building
/// outline without parts keeps its tags and gets both as new parts.
/// Returns the upper part, to select.
pub fn split_at(
    rec: &mut Recording<'_>,
    way: WayId,
    h: Heights,
    at: f64,
) -> Result<WayId, PartError> {
    let (ids, _) = ring_of(rec, way)?;
    let tags = way_tags(rec, way).ok_or(PartError::NotAClosedWay)?;
    let outline = is_outline(&tags);
    let base = part_tags_from(&tags, outline);
    let (lower, upper) = split_at_height(&base, h, at).ok_or(PartError::HeightOutside)?;
    let created = if outline {
        let low = rec.add_way(ids.clone(), lower);
        let up = rec.add_way(ids, upper);
        vec![low, up]
    } else {
        set_tags(rec, way, &lower)?;
        vec![rec.add_way(ids, upper)]
    };
    add_to_building_relations(rec, way, &created)?;
    Ok(*created.last().expect("one part made at least"))
}

/// A new part over `corners`, standing at `base_m`, in the building whose
/// outline or part is `context`. The first part of a building without parts
/// makes the rest of the building a part too, or it would stop being drawn.
/// Returns the new part.
pub fn new_part(
    rec: &mut Recording<'_>,
    context: Option<WayId>,
    corners: [Pt; 4],
    base_m: f64,
) -> Result<WayId, PartError> {
    let mut created = Vec::new();
    if let Some(ctx) = context {
        let tags = way_tags(rec, ctx).ok_or(PartError::NotAClosedWay)?;
        if is_outline(&tags) {
            let (ids, _) = ring_of(rec, ctx)?;
            created.push(rec.add_way(ids, part_tags_from(&tags, true)));
        }
    }
    let mut nodes = Vec::with_capacity(5);
    for c in corners {
        nodes.push(rec.create_node(to_lat_lon(c), None).map_err(refused)?);
    }
    nodes.push(nodes[0]);
    let mut t = Tags::new();
    t.insert("building:part", "yes");
    t.insert("height", format_height(base_m + NEW_PART_HEIGHT_M));
    if base_m > 0.05 {
        t.insert("min_height", format_height(base_m));
    }
    let part = rec.add_way(nodes, t);
    created.push(part);
    if let Some(ctx) = context {
        add_to_building_relations(rec, ctx, &created)?;
    }
    Ok(part)
}

/// Stack a new part on top of `way` (drawn with heights `h`), on the same
/// footprint, reaching `top_m`: `way` stays as the lower part, flat-roofed,
/// and the new upper part takes its roof. A building outline without parts
/// gets both as new parts and is raised to `top_m`. Returns the upper part.
pub fn stack_part(
    rec: &mut Recording<'_>,
    way: WayId,
    h: Heights,
    top_m: f64,
) -> Result<WayId, PartError> {
    let (ids, _) = ring_of(rec, way)?;
    let tags = way_tags(rec, way).ok_or(PartError::NotAClosedWay)?;
    let outline = is_outline(&tags);
    let grown = Heights {
        min: h.min,
        top: top_m,
    };
    let base = retag_heights(&part_tags_from(&tags, outline), h, grown);
    let (lower, upper) = split_at_height(&base, grown, h.top).ok_or(PartError::HeightOutside)?;
    let created = if outline {
        set_tags(rec, way, &retag_heights(&tags, h, grown))?;
        let low = rec.add_way(ids.clone(), lower);
        let up = rec.add_way(ids, upper);
        vec![low, up]
    } else {
        set_tags(rec, way, &lower)?;
        vec![rec.add_way(ids, upper)]
    };
    add_to_building_relations(rec, way, &created)?;
    Ok(*created.last().expect("one part made at least"))
}

/// Pull a new part out of the wall along segment `segment` of `way` (from
/// its node `segment` to the next), `offset` (Mercator) outward: a box on
/// that wall, sharing its two nodes, with the same heights and look. A
/// building outline without parts grows around it (the wall pushed out), and
/// its old footprint becomes a part too. Returns the new part.
pub fn pull_out_wall(
    rec: &mut Recording<'_>,
    way: WayId,
    segment: usize,
    offset: Pt,
) -> Result<WayId, PartError> {
    let (ids, ring) = ring_of(rec, way)?;
    let n = ring.len();
    if segment >= n {
        return Err(PartError::NotAClosedWay);
    }
    let tags = way_tags(rec, way).ok_or(PartError::NotAClosedWay)?;
    let outline = is_outline(&tags);
    let (a, b) = (ids[segment], ids[segment + 1]);
    let (pa, pb) = (ring[segment], ring[(segment + 1) % n]);
    let a2 = rec
        .create_node(to_lat_lon((pa.0 + offset.0, pa.1 + offset.1)), None)
        .map_err(refused)?;
    let b2 = rec
        .create_node(to_lat_lon((pb.0 + offset.0, pb.1 + offset.1)), None)
        .map_err(refused)?;
    let wing_nodes = vec![a, a2, b2, b, a];
    let created = if outline {
        let look = part_tags_from(&tags, true);
        let old = rec.add_way(ids.clone(), look.clone());
        let wing = rec.add_way(wing_nodes, look);
        let mut grown = ids[..=segment].to_vec();
        grown.extend([a2, b2]);
        grown.extend_from_slice(&ids[segment + 1..]);
        rec.set_way_nodes(way, grown).map_err(refused)?;
        vec![old, wing]
    } else {
        vec![rec.add_way(wing_nodes, tags)]
    };
    add_to_building_relations(rec, way, &created)?;
    Ok(*created.last().expect("one part made at least"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinates::LatLon;
    use crate::ids::RelationId;
    use crate::layers::osm_layer::OsmLayer;
    use crate::layers::{EditableLayer, LayerId};
    use crate::osm::{OsmData, OsmNode, OsmRelation, OsmWay};
    use std::sync::Arc;

    fn tags(kv: &[(&str, &str)]) -> Tags {
        let mut t = Tags::new();
        for (k, v) in kv {
            t.insert(*k, *v);
        }
        t
    }

    /// A 0.0002° square building (way 10, nodes 1–4) and, when `relation`,
    /// a `type=building` relation 50 with it as the outline.
    fn layer(building: &[(&str, &str)], relation: bool) -> OsmLayer {
        let corners = [
            (45.0, -93.0),
            (45.0, -92.9998),
            (45.0002, -92.9998),
            (45.0002, -93.0),
        ];
        let mut data = OsmData::default();
        for (i, (lat, lon)) in corners.iter().enumerate() {
            let id = NodeId(i as i64 + 1);
            data.nodes.insert(
                id,
                OsmNode {
                    id,
                    lat: *lat,
                    lon: *lon,
                    version: 1,
                    tags: Tags::new(),
                },
            );
        }
        data.ways.insert(
            WayId(10),
            OsmWay {
                id: WayId(10),
                nodes: [1, 2, 3, 4, 1].map(NodeId).to_vec(),
                version: 1,
                tags: tags(building),
            },
        );
        if relation {
            data.relations.push(OsmRelation {
                id: RelationId(50),
                members: vec![OsmMember {
                    member_type: MemberType::Way,
                    reference: 10,
                    role: "outline".into(),
                }],
                version: 1,
                tags: tags(&[("type", "building")]),
            });
        }
        OsmLayer::new_with_data(LayerId(1), "L", Arc::new(data))
    }

    fn merc(lat: f64, lon: f64) -> Pt {
        let m = lat_lon_to_mercator(LatLon::new(lat, lon));
        (m.x, m.y)
    }

    fn way_tag(layer: &OsmLayer, way: WayId, key: &str) -> Option<String> {
        layer
            .feature_tags(&FeatureRef {
                layer_id: LayerId(1),
                kind: FeatureKind::Way,
                id: way.get(),
            })
            .and_then(|t| t.get(key).map(str::to_string))
    }

    #[test]
    fn splitting_an_outline_makes_two_parts_and_keeps_the_outline_whole() {
        let mut l = layer(
            &[("building", "yes"), ("height", "12"), ("name", "X")],
            true,
        );
        let mut rec = Recording::new(LayerId(1), &mut l);
        // A north–south line through the middle.
        let (p, q) = (merc(44.9999, -92.9999), merc(45.0003, -92.9999));
        let first = split_across(&mut rec, WayId(10), p, q, 0.05).unwrap();
        drop(rec);
        // The outline got the two cut nodes and keeps its tags.
        assert_eq!(l.way_node_ids(WayId(10)).unwrap().len(), 7);
        assert_eq!(way_tag(&l, WayId(10), "name").as_deref(), Some("X"));
        // Two new parts with the outline's shape tags only.
        assert_eq!(way_tag(&l, first, "building:part").as_deref(), Some("yes"));
        assert_eq!(way_tag(&l, first, "height").as_deref(), Some("12"));
        assert_eq!(way_tag(&l, first, "name"), None);
        assert_eq!(l.way_node_ids(first).unwrap().len(), 5);
        // Listed in the building relation as parts.
        let rel = l.relation(RelationId(50)).unwrap();
        assert_eq!(rel.members.iter().filter(|m| m.role == "part").count(), 2);
    }

    #[test]
    fn splitting_a_part_keeps_one_half_and_copies_its_tags() {
        let mut l = layer(&[("building:part", "yes"), ("height", "9")], false);
        let mut rec = Recording::new(LayerId(1), &mut l);
        let (p, q) = (merc(44.9999, -92.9999), merc(45.0003, -92.9999));
        assert_eq!(
            split_across(&mut rec, WayId(10), p, q, 0.05).unwrap(),
            WayId(10)
        );
        let ops = rec.into_ops();
        assert!(!ops.is_empty());
        assert_eq!(l.way_node_ids(WayId(10)).unwrap().len(), 5);
        // A line that misses is refused.
        let mut rec = Recording::new(LayerId(1), &mut l);
        let far = (merc(46.0, -92.0), merc(46.1, -92.0));
        assert_eq!(
            split_across(&mut rec, WayId(10), far.0, far.1, 0.05),
            Err(PartError::SplitMisses)
        );
    }

    #[test]
    fn splitting_at_a_height_and_adding_a_part() {
        let mut l = layer(&[("building", "yes"), ("height", "12")], false);
        let mut rec = Recording::new(LayerId(1), &mut l);
        let h = Heights {
            min: 0.0,
            top: 12.0,
        };
        let upper = split_at(&mut rec, WayId(10), h, 4.0).unwrap();
        assert_eq!(
            split_at(&mut rec, WayId(10), h, 11.9),
            Err(PartError::HeightOutside)
        );
        drop(rec);
        assert_eq!(way_tag(&l, upper, "min_height").as_deref(), Some("4"));
        assert_eq!(way_tag(&l, upper, "height").as_deref(), Some("12"));

        let mut l = layer(&[("building", "yes"), ("height", "12")], false);
        let mut rec = Recording::new(LayerId(1), &mut l);
        let c = [
            merc(45.00005, -92.99995),
            merc(45.00005, -92.99985),
            merc(45.00015, -92.99985),
            merc(45.00015, -92.99995),
        ];
        let part = new_part(&mut rec, Some(WayId(10)), c, 12.0).unwrap();
        drop(rec);
        assert_eq!(way_tag(&l, part, "min_height").as_deref(), Some("12"));
        assert_eq!(way_tag(&l, part, "height").as_deref(), Some("15"));
        // The outline, which had no parts, got one of its own shape so it
        // is still drawn.
        assert_eq!(l.ways_using_node(NodeId(1)).len(), 2);
    }

    #[test]
    fn stacking_a_part_on_an_outline_and_on_a_part() {
        let h = Heights {
            min: 0.0,
            top: 12.0,
        };
        let mut l = layer(
            &[
                ("building", "yes"),
                ("height", "12"),
                ("roof:shape", "gabled"),
            ],
            true,
        );
        let mut rec = Recording::new(LayerId(1), &mut l);
        let upper = stack_part(&mut rec, WayId(10), h, 18.0).unwrap();
        drop(rec);
        assert_eq!(way_tag(&l, upper, "min_height").as_deref(), Some("12"));
        assert_eq!(way_tag(&l, upper, "height").as_deref(), Some("18"));
        assert_eq!(way_tag(&l, upper, "roof:shape").as_deref(), Some("gabled"));
        // The outline is as tall as its parts now, and lists both.
        assert_eq!(way_tag(&l, WayId(10), "height").as_deref(), Some("18"));
        let rel = l.relation(RelationId(50)).unwrap();
        assert_eq!(rel.members.iter().filter(|m| m.role == "part").count(), 2);

        let mut l = layer(&[("building:part", "yes"), ("height", "12")], false);
        let mut rec = Recording::new(LayerId(1), &mut l);
        let upper = stack_part(&mut rec, WayId(10), h, 15.0).unwrap();
        assert_eq!(
            stack_part(
                &mut rec,
                upper,
                Heights {
                    min: 12.0,
                    top: 15.0
                },
                15.1
            ),
            Err(PartError::HeightOutside)
        );
        drop(rec);
        assert_eq!(way_tag(&l, WayId(10), "height").as_deref(), Some("12"));
        assert_eq!(way_tag(&l, upper, "height").as_deref(), Some("15"));
    }

    #[test]
    fn pulling_a_wall_out_of_an_outline_grows_it_around_a_new_wing() {
        let mut l = layer(
            &[("building", "yes"), ("height", "12"), ("name", "X")],
            false,
        );
        let mut rec = Recording::new(LayerId(1), &mut l);
        // The south wall (nodes 1 → 2), pulled 10 m (Mercator) south.
        let wing = pull_out_wall(&mut rec, WayId(10), 0, (0.0, -10.0)).unwrap();
        drop(rec);
        let wing_nodes = l.way_node_ids(wing).unwrap();
        assert_eq!(wing_nodes.len(), 5);
        assert_eq!((wing_nodes[0], wing_nodes[3]), (NodeId(1), NodeId(2)));
        assert_eq!(way_tag(&l, wing, "building:part").as_deref(), Some("yes"));
        assert_eq!(way_tag(&l, wing, "height").as_deref(), Some("12"));
        assert_eq!(way_tag(&l, wing, "name"), None);
        // The outline runs round the wing: 1, new, new, 2, 3, 4, 1.
        let outline = l.way_node_ids(WayId(10)).unwrap();
        assert_eq!(outline.len(), 7);
        assert_eq!(outline[1], wing_nodes[1]);
        assert_eq!(outline[2], wing_nodes[2]);
        // And its old footprint is a part of its own.
        assert_eq!(l.ways_using_node(NodeId(3)).len(), 2);

        // A part just gets the wing, with its tags.
        let mut l = layer(&[("building:part", "yes"), ("height", "9")], false);
        let mut rec = Recording::new(LayerId(1), &mut l);
        let wing = pull_out_wall(&mut rec, WayId(10), 3, (-10.0, 0.0)).unwrap();
        drop(rec);
        assert_eq!(l.way_node_ids(WayId(10)).unwrap().len(), 5);
        assert_eq!(way_tag(&l, wing, "height").as_deref(), Some("9"));
    }
}
