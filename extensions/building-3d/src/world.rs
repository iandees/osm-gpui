//! The OSM data around a building, as plain maps, and the scene built from
//! it: which building a way belongs to, its parts, and the neighbours drawn
//! for context. Everything the host's `features` answers hold goes through
//! here, so the rest of the crate works on [`Scene`] and never on host types.

use std::collections::{HashMap, HashSet};

use crate::model::{
    bbox, centroid, point_in_ring, signed_area, Building, BuildingRoot, LocalProjection, Pt, Scene,
    Solid,
};
use crate::tags::{self, Heights};

pub type Tags = HashMap<String, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberKind {
    Node,
    Way,
    Relation,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Way {
    pub id: i64,
    pub nodes: Vec<i64>,
    pub tags: Tags,
}

impl Way {
    /// A way is closed (an area candidate) iff it has at least 4 node refs
    /// and the first and last refs are the same node.
    pub fn is_closed(&self) -> bool {
        self.nodes.len() >= 4 && self.nodes.first() == self.nodes.last()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Relation {
    pub id: i64,
    pub members: Vec<(MemberKind, i64, String)>,
    pub tags: Tags,
}

/// Nodes (latitude, longitude), ways and relations, by id.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct World {
    /// Nodes that carry tags.
    pub tagged_nodes: HashSet<i64>,
    pub nodes: HashMap<i64, (f64, f64)>,
    pub ways: HashMap<i64, Way>,
    pub relations: Vec<Relation>,
}

fn is_building(way: &Way) -> bool {
    way.tags.get("building").is_some_and(|v| v != "no")
}

fn is_part(way: &Way) -> bool {
    way.tags.get("building:part").is_some_and(|v| v != "no")
}

/// The node positions of a closed way, without the closing repeat. `None`
/// if it isn't closed or a node is missing.
fn way_ring_geo(world: &World, way: &Way) -> Option<Vec<(f64, f64)>> {
    if !way.is_closed() {
        return None;
    }
    way.nodes[..way.nodes.len() - 1]
        .iter()
        .map(|id| world.nodes.get(id).copied())
        .collect()
}

/// Which nodes are shared with ways or relations other than their own.
struct Sharing {
    users: HashMap<i64, Vec<i64>>,
    in_relations: HashSet<i64>,
}

impl Sharing {
    fn of(world: &World) -> Sharing {
        let mut users: HashMap<i64, Vec<i64>> = HashMap::new();
        for way in world.ways.values() {
            for n in &way.nodes {
                let list = users.entry(*n).or_default();
                if !list.contains(&way.id) {
                    list.push(way.id);
                }
            }
        }
        let in_relations = world
            .relations
            .iter()
            .flat_map(|r| r.members.iter())
            .filter(|(k, _, _)| *k == MemberKind::Node)
            .map(|(_, id, _)| *id)
            .collect();
        Sharing {
            users,
            in_relations,
        }
    }

    /// Whether node `id` of way `way` belongs to that way alone, untagged.
    fn movable(&self, world: &World, way: i64, id: i64) -> bool {
        !world.tagged_nodes.contains(&id)
            && !self.in_relations.contains(&id)
            && self
                .users
                .get(&id)
                .is_none_or(|u| u.iter().all(|&w| w == way))
    }
}

fn solid_from_way(
    world: &World,
    frame: &LocalProjection,
    way: &Way,
    is_outline: bool,
    sharing: Option<&Sharing>,
) -> Option<Solid> {
    let ring: Vec<Pt> = way_ring_geo(world, way)?
        .into_iter()
        .map(|p| frame.project(p))
        .collect();
    if ring.len() < 3 {
        return None;
    }
    Some(Solid {
        way_id: way.id,
        node_ids: way.nodes.clone(),
        movable: sharing.map_or_else(Vec::new, |s| {
            way.nodes
                .iter()
                .map(|&id| s.movable(world, way.id, id))
                .collect()
        }),
        ring,
        heights: tags::heights(&way.tags),
        roof: tags::roof_shape(&way.tags),
        tags: way.tags.clone(),
        wall_colour: way
            .tags
            .get("building:colour")
            .and_then(|c| tags::parse_colour(c)),
        roof_colour: way
            .tags
            .get("roof:colour")
            .and_then(|c| tags::parse_colour(c)),
        is_outline,
    })
}

/// The relations of `kind` (`type=<kind>`) that have way `way_id` as a member.
fn relations_with_way<'a>(
    world: &'a World,
    way_id: i64,
    kind: &'a str,
) -> impl Iterator<Item = &'a Relation> + 'a {
    world.relations.iter().filter(move |r| {
        r.tags.get("type").is_some_and(|t| t == kind)
            && r.members
                .iter()
                .any(|(k, id, _)| *k == MemberKind::Way && *id == way_id)
    })
}

/// Which building a click on way `way_id` means: the `type=building`
/// relation it belongs to, else the outline it is (or, for a part, the
/// smallest outline containing it), else the part itself. `None` for a way
/// that is neither a building nor a part.
pub fn resolve_root(world: &World, way_id: i64) -> Option<BuildingRoot> {
    let way = world.ways.get(&way_id)?;
    if let Some(rel) = relations_with_way(world, way_id, "building").next() {
        return Some(BuildingRoot::Relation(rel.id));
    }
    if is_building(way) && way.is_closed() {
        return Some(BuildingRoot::Way(way_id));
    }
    if !is_part(way) || !way.is_closed() {
        return None;
    }
    // A part: the smallest building outline around its centroid.
    let ring = way_ring_geo(world, way)?;
    let frame = LocalProjection::new(ring[0]);
    let local: Vec<Pt> = ring.iter().map(|&p| frame.project(p)).collect();
    let c = centroid(&local);
    let (bb_min, bb_max) = bbox(&local);
    let mut best: Option<(f64, i64)> = None;
    for other in world.ways.values() {
        if other.id == way_id || !is_building(other) || !other.is_closed() {
            continue;
        }
        let Some(other_ring) = way_ring_geo(world, other) else {
            continue;
        };
        let other_local: Vec<Pt> = other_ring.iter().map(|&p| frame.project(p)).collect();
        let (o_min, o_max) = bbox(&other_local);
        if o_min.0 > bb_max.0 || o_max.0 < bb_min.0 || o_min.1 > bb_max.1 || o_max.1 < bb_min.1 {
            continue;
        }
        if point_in_ring(c, &other_local) {
            let area = signed_area(&other_local).abs();
            if best.is_none_or(|(a, _)| area < a) {
                best = Some((area, other.id));
            }
        }
    }
    match best {
        Some((_, outline)) => match relations_with_way(world, outline, "building").next() {
            Some(rel) => Some(BuildingRoot::Relation(rel.id)),
            None => Some(BuildingRoot::Way(outline)),
        },
        None => Some(BuildingRoot::Way(way_id)),
    }
}

/// How far around the building neighbours are shown: a few building-widths,
/// within sensible bounds.
pub fn ground_radius_for(building_radius: f64) -> f64 {
    (building_radius * 4.0).clamp(80.0, 400.0)
}

/// Build the scene for `root`. `None` if the root no longer exists or has
/// no drawable geometry.
pub fn build_scene(world: &World, root: BuildingRoot) -> Option<Scene> {
    // Collect the root's outline and part ways (by id) first.
    let (outline_id, mut part_ids): (Option<i64>, Vec<i64>) = match root {
        BuildingRoot::Relation(rel_id) => {
            let rel = world.relations.iter().find(|r| r.id == rel_id)?;
            let mut outline = None;
            let mut parts = Vec::new();
            for (kind, id, role) in &rel.members {
                if *kind != MemberKind::Way {
                    continue;
                }
                match role.as_str() {
                    "outline" => outline = outline.or(Some(*id)),
                    "part" => parts.push(*id),
                    _ => {}
                }
            }
            (outline, parts)
        }
        BuildingRoot::Way(way_id) => {
            let way = world.ways.get(&way_id)?;
            if is_building(way) {
                (Some(way_id), Vec::new())
            } else {
                (None, vec![way_id])
            }
        }
    };

    // Origin: the first node of the outline or first part.
    let anchor_way = outline_id
        .or_else(|| part_ids.first().copied())
        .and_then(|id| world.ways.get(&id))?;
    let anchor = world.nodes.get(anchor_way.nodes.first()?)?;
    let frame = LocalProjection::new(*anchor);

    let sharing = Sharing::of(world);
    let outline = outline_id
        .and_then(|id| world.ways.get(&id))
        .and_then(|w| solid_from_way(world, &frame, w, true, Some(&sharing)));

    // An outline way with no relation: its parts are the building:part ways
    // inside it.
    if matches!(root, BuildingRoot::Way(_)) {
        if let Some(outline) = &outline {
            let (o_min, o_max) = bbox(&outline.ring);
            for way in world.ways.values() {
                if !is_part(way) || !way.is_closed() || way.id == outline.way_id {
                    continue;
                }
                let Some(ring) = way_ring_geo(world, way) else {
                    continue;
                };
                let local: Vec<Pt> = ring.iter().map(|&p| frame.project(p)).collect();
                let c = centroid(&local);
                if c.0 < o_min.0 || c.0 > o_max.0 || c.1 < o_min.1 || c.1 > o_max.1 {
                    continue;
                }
                if point_in_ring(c, &outline.ring) {
                    part_ids.push(way.id);
                }
            }
            part_ids.sort_unstable();
        }
    }

    let mut parts: Vec<Solid> = part_ids
        .iter()
        .filter_map(|id| world.ways.get(id))
        .filter_map(|w| solid_from_way(world, &frame, w, false, Some(&sharing)))
        .collect();
    if parts.is_empty() {
        parts.push(outline.clone()?);
    }

    let all_pts: Vec<Pt> = outline
        .iter()
        .chain(parts.iter())
        .flat_map(|s| s.ring.iter().copied())
        .collect();
    let (min, max) = bbox(&all_pts);
    let building_radius = ((max.0 - min.0).max(max.1 - min.1) / 2.0).max(5.0);
    let ground_radius = ground_radius_for(building_radius);
    let center = ((min.0 + max.0) / 2.0, (min.1 + max.1) / 2.0);

    let mut own: HashSet<i64> = parts.iter().map(|p| p.way_id).collect();
    if let Some(o) = &outline {
        own.insert(o.way_id);
    }
    let context = context_solids(world, &frame, center, ground_radius, &own);

    let own_nodes: HashSet<i64> = outline
        .iter()
        .chain(parts.iter())
        .flat_map(|s| s.node_ids.iter().copied())
        .collect();
    let mut touching: Vec<(i64, Vec<i64>)> = world
        .ways
        .values()
        .filter(|w| w.nodes.iter().any(|n| own_nodes.contains(n)))
        .map(|w| (w.id, w.nodes.clone()))
        .collect();
    touching.sort_by_key(|(id, _)| *id);
    let relation_members = match root {
        BuildingRoot::Relation(id) => world
            .relations
            .iter()
            .find(|r| r.id == id)
            .map(|r| r.members.clone()),
        BuildingRoot::Way(_) => None,
    };

    Some(Scene {
        frame,
        building: Building {
            root,
            outline,
            parts,
        },
        context,
        ground_radius,
        building_radius,
        touching,
        relation_members,
    })
}

/// Neighbouring buildings and parts within `radius` of `center`, excluding
/// `own` ways. As in 3D renderers, an outline that has parts inside it is
/// left out (its parts are drawn instead).
fn context_solids(
    world: &World,
    frame: &LocalProjection,
    center: Pt,
    radius: f64,
    own: &HashSet<i64>,
) -> Vec<Solid> {
    // Rough degree bounds for a cheap first filter.
    let lo = frame.unproject((center.0 - radius, center.1 - radius));
    let hi = frame.unproject((center.0 + radius, center.1 + radius));
    let (min_lat, max_lat) = (lo.0.min(hi.0), lo.0.max(hi.0));
    let (min_lon, max_lon) = (lo.1.min(hi.1), lo.1.max(hi.1));

    let mut outlines = Vec::new();
    let mut parts = Vec::new();
    for way in world.ways.values() {
        if own.contains(&way.id) || !way.is_closed() {
            continue;
        }
        let part = is_part(way);
        if !part && !is_building(way) {
            continue;
        }
        let Some(first) = way.nodes.first().and_then(|id| world.nodes.get(id)) else {
            continue;
        };
        // A building reaching into the area from far away is rare; testing
        // its first node keeps this pass cheap.
        if first.0 < min_lat || first.0 > max_lat || first.1 < min_lon || first.1 > max_lon {
            continue;
        }
        if let Some(solid) = solid_from_way(world, frame, way, !part, None) {
            if part {
                parts.push(solid);
            } else {
                outlines.push(solid);
            }
        }
    }
    let part_centroids: Vec<Pt> = parts.iter().map(|p| p.centroid()).collect();
    outlines.retain(|o| {
        let (min, max) = bbox(&o.ring);
        !part_centroids.iter().any(|&c| {
            c.0 >= min.0
                && c.0 <= max.0
                && c.1 >= min.1
                && c.1 <= max.1
                && point_in_ring(c, &o.ring)
        })
    });
    outlines.extend(parts);
    outlines.sort_by_key(|s| s.way_id);
    outlines
}

/// The tags of a way of the world, if it has it.
pub fn way_tags(world: &World, id: i64) -> Option<&Tags> {
    world.ways.get(&id).map(|w| &w.tags)
}

/// The heights a solid's tags give (re-exported for the session).
pub fn heights_of(world: &World, id: i64) -> Option<Heights> {
    way_tags(world, id).map(tags::heights)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(pairs: &[(&str, &str)]) -> Tags {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    /// A square way of `size` degrees from (lat, lon), nodes numbered from `id * 10`.
    fn square(world: &mut World, id: i64, lat: f64, lon: f64, size: f64, t: &[(&str, &str)]) {
        let pts = [
            (lat, lon),
            (lat, lon + size),
            (lat + size, lon + size),
            (lat + size, lon),
        ];
        let mut nodes: Vec<i64> = (0..4).map(|i| id * 10 + i).collect();
        for (n, p) in nodes.iter().zip(pts) {
            world.nodes.insert(*n, p);
        }
        nodes.push(nodes[0]);
        world.ways.insert(
            id,
            Way {
                id,
                nodes,
                tags: tags(t),
            },
        );
    }

    #[test]
    fn a_part_resolves_to_the_relation_or_the_outline_around_it() {
        let mut w = World::default();
        square(&mut w, 1, 0.0, 0.0, 0.001, &[("building", "yes")]);
        square(
            &mut w,
            2,
            0.0002,
            0.0002,
            0.0002,
            &[("building:part", "yes")],
        );
        assert_eq!(resolve_root(&w, 1), Some(BuildingRoot::Way(1)));
        assert_eq!(resolve_root(&w, 2), Some(BuildingRoot::Way(1)));
        w.relations.push(Relation {
            id: 9,
            members: vec![
                (MemberKind::Way, 1, "outline".into()),
                (MemberKind::Way, 2, "part".into()),
            ],
            tags: tags(&[("type", "building")]),
        });
        assert_eq!(resolve_root(&w, 2), Some(BuildingRoot::Relation(9)));
        assert_eq!(resolve_root(&w, 99), None);
    }

    #[test]
    fn a_scene_has_the_buildings_parts_and_its_neighbours() {
        let mut w = World::default();
        square(&mut w, 1, 0.0, 0.0, 0.0004, &[("building", "yes")]);
        square(
            &mut w,
            2,
            0.0001,
            0.0001,
            0.0001,
            &[("building:part", "yes"), ("height", "20")],
        );
        square(&mut w, 3, 0.0, 0.0008, 0.0002, &[("building", "yes")]);
        let scene = build_scene(&w, BuildingRoot::Way(1)).unwrap();
        assert_eq!(scene.building.parts.len(), 1);
        assert_eq!(scene.building.parts[0].way_id, 2);
        assert_eq!(scene.building.parts[0].heights.height, 20.0);
        assert!(scene.building.outline.is_some());
        assert_eq!(
            scene.context.iter().map(|s| s.way_id).collect::<Vec<_>>(),
            vec![3]
        );
        // The projection puts the first node of the outline at the origin.
        assert!(scene.building.outline.unwrap().ring[0].0.abs() < 1e-6);
    }

    #[test]
    fn only_nodes_used_by_nothing_else_may_move() {
        let mut w = World::default();
        square(&mut w, 1, 0.0, 0.0, 0.0004, &[("building", "yes")]);
        // A road sharing the building's second corner, a tag on the third
        // and a relation holding the fourth.
        w.ways.insert(
            9,
            Way {
                id: 9,
                nodes: vec![11, 99],
                tags: tags(&[("highway", "path")]),
            },
        );
        w.nodes.insert(99, (1.0, 1.0));
        w.tagged_nodes.insert(12);
        w.relations.push(Relation {
            id: 5,
            members: vec![(MemberKind::Node, 13, String::new())],
            tags: Tags::new(),
        });
        let scene = build_scene(&w, BuildingRoot::Way(1)).unwrap();
        let movable = &scene.building.parts[0].movable;
        // Nodes 10, 11, 12, 13 and the closing 10.
        assert_eq!(movable, &vec![true, false, false, false, true]);
        // Neighbours are never reshaped.
        assert!(scene.context.iter().all(|s| s.movable.is_empty()));
    }

    #[test]
    fn a_building_without_parts_is_its_own_part() {
        let mut w = World::default();
        square(&mut w, 1, 0.0, 0.0, 0.0004, &[("building", "yes")]);
        let scene = build_scene(&w, BuildingRoot::Way(1)).unwrap();
        assert_eq!(scene.building.parts.len(), 1);
        assert!(scene.building.parts[0].is_outline);
        assert!(!scene.building.has_parts());
    }
}
