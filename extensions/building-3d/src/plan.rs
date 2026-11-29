//! Edits that create or restructure parts: cutting a part in two across its
//! roof or at a height, and drawing a new part. Each is planned as a list of
//! [`Op`]s on the scene's data, in the order they apply, one undo step.
//!
//! New nodes and ways are named by *handles*, negative ids counting down
//! from [`HANDLE_BASE`], which later operations of the same plan use in
//! place of an id.

use crate::edit::{
    diff_tags, part_tags_from, split_at_height, split_ring, RingVertex, SplitError, Tags,
};
use crate::model::{Pt, Scene, Solid};
use crate::tags::format_height;
use crate::world::MemberKind;

/// Handles count down from minus this, far from any real local id.
pub const HANDLE_BASE: i64 = 1 << 40;

/// Height of a part drawn new, above its base.
pub const NEW_PART_HEIGHT_M: f64 = 3.0;

#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    CreateNode {
        handle: i64,
        /// (latitude, longitude)
        at: (f64, f64),
    },
    CreateWay {
        handle: i64,
        nodes: Vec<i64>,
        tags: Vec<(String, String)>,
    },
    SetWayNodes {
        way: i64,
        nodes: Vec<i64>,
    },
    SetTags {
        way: i64,
        tags: Vec<(String, String)>,
    },
    SetRelationMembers {
        relation: i64,
        members: Vec<(MemberKind, i64, String)>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    /// The undo step's name (a key under `history.` in the locales).
    pub label: &'static str,
    pub ops: Vec<Op>,
    /// What to select afterwards: a way id or a handle.
    pub select: Option<i64>,
}

/// Why a plan could not be made (a key under `status.` in the locales).
pub type Refusal = &'static str;

struct Handles(i64);

impl Handles {
    fn new() -> Handles {
        Handles(-HANDLE_BASE)
    }

    fn next(&mut self) -> i64 {
        self.0 -= 1;
        self.0
    }
}

fn pairs(t: &Tags) -> Vec<(String, String)> {
    let mut v: Vec<_> = t.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    v.sort();
    v
}

/// The relation members after adding `new_parts` as role `part`, if the
/// building is a relation.
fn add_to_relation(scene: &Scene, new_parts: &[i64]) -> Option<Op> {
    let crate::model::BuildingRoot::Relation(relation) = scene.building.root else {
        return None;
    };
    if new_parts.is_empty() {
        return None;
    }
    let mut members = scene.relation_members.clone()?;
    for &id in new_parts {
        members.push((MemberKind::Way, id, "part".to_string()));
    }
    Some(Op::SetRelationMembers { relation, members })
}

/// Insert each new node into every way (other than `skip`) that has the
/// segment it was cut into, so neighbouring parts and the outline stay
/// joined where they share that wall.
fn insert_on_shared_edges(
    scene: &Scene,
    inserts: &[(i64, i64, i64)],
    skip: Option<i64>,
) -> Vec<Op> {
    let mut changed: Vec<(i64, Vec<i64>, Vec<i64>)> = Vec::new();
    for &(u, v, new_id) in inserts {
        for (way, nodes) in &scene.touching {
            if Some(*way) == skip {
                continue;
            }
            let idx = match changed.iter().position(|c| c.0 == *way) {
                Some(i) => i,
                None => {
                    changed.push((*way, nodes.clone(), nodes.clone()));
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
    changed
        .into_iter()
        .filter(|(_, before, after)| before != after)
        .map(|(way, _, nodes)| Op::SetWayNodes { way, nodes })
        .collect()
}

fn part(scene: &Scene, i: usize) -> Result<&Solid, Refusal> {
    scene.building.parts.get(i).ok_or("gone")
}

/// Cut part `part` in two along the line through `p` and `q` (on its roof
/// plane). A part keeps one half and a new part takes the other; the
/// outline of a building without parts turns into two new parts.
pub fn split_line(scene: &Scene, part_index: usize, p: Pt, q: Pt) -> Result<Plan, Refusal> {
    let solid = part(scene, part_index)?;
    let split = match split_ring(&solid.ring, p, q) {
        Ok(s) => s,
        Err(SplitError::NoCrossing) => return Err("split_misses"),
        Err(SplitError::TooManyCrossings) => return Err("split_too_many"),
    };
    let mut handles = Handles::new();
    let mut ops = Vec::new();
    let mut new_ids = Vec::new();
    let mut inserts = Vec::new();
    for &(pt, seg) in &split.new_points {
        let handle = handles.next();
        ops.push(Op::CreateNode {
            handle,
            at: scene.frame.unproject(pt),
        });
        new_ids.push(handle);
        inserts.push((solid.node_ids[seg], solid.node_ids[seg + 1], handle));
    }
    let ids = |piece: &[RingVertex]| -> Vec<i64> {
        let mut v: Vec<i64> = piece
            .iter()
            .map(|r| match *r {
                RingVertex::Existing(i) => solid.node_ids[i],
                RingVertex::New(k) => new_ids[k],
            })
            .collect();
        v.push(v[0]);
        v
    };
    let (a, b) = (ids(&split.a), ids(&split.b));
    let mut created = Vec::new();
    let select = if solid.is_outline {
        // A building without parts: the outline gets the cut nodes and the
        // two halves become its first parts.
        ops.extend(insert_on_shared_edges(scene, &inserts, None));
        let part_tags = pairs(&part_tags_from(&solid.tags, true));
        for nodes in [a, b] {
            let handle = handles.next();
            ops.push(Op::CreateWay {
                handle,
                nodes,
                tags: part_tags.clone(),
            });
            created.push(handle);
        }
        created.first().copied()
    } else {
        ops.extend(insert_on_shared_edges(scene, &inserts, Some(solid.way_id)));
        ops.push(Op::SetWayNodes {
            way: solid.way_id,
            nodes: a,
        });
        let handle = handles.next();
        ops.push(Op::CreateWay {
            handle,
            nodes: b,
            tags: pairs(&solid.tags),
        });
        created.push(handle);
        Some(solid.way_id)
    };
    ops.extend(add_to_relation(scene, &created));
    Ok(Plan {
        label: "split",
        ops,
        select,
    })
}

/// Cut part `part` at height `at` into a lower and an upper part.
pub fn split_height(scene: &Scene, part_index: usize, at: f64) -> Result<Plan, Refusal> {
    let solid = part(scene, part_index)?;
    let base = part_tags_from(&solid.tags, solid.is_outline);
    let Some((lower, upper)) = split_at_height(&base, &solid.heights, at) else {
        return Err("split_height_outside");
    };
    let mut handles = Handles::new();
    let mut ops = Vec::new();
    let mut created = Vec::new();
    if solid.is_outline {
        for t in [&lower, &upper] {
            let handle = handles.next();
            ops.push(Op::CreateWay {
                handle,
                nodes: solid.node_ids.clone(),
                tags: pairs(t),
            });
            created.push(handle);
        }
    } else {
        if !diff_tags(&solid.tags, &lower).is_empty() {
            ops.push(Op::SetTags {
                way: solid.way_id,
                tags: pairs(&lower),
            });
        }
        let handle = handles.next();
        ops.push(Op::CreateWay {
            handle,
            nodes: solid.node_ids.clone(),
            tags: pairs(&upper),
        });
        created.push(handle);
    }
    ops.extend(add_to_relation(scene, &created));
    Ok(Plan {
        label: "split_height",
        ops,
        select: created.last().copied(),
    })
}

/// A new part over `corners`, standing on `base_z`.
pub fn new_part(scene: &Scene, corners: [Pt; 4], base_z: f64) -> Plan {
    let mut handles = Handles::new();
    let mut ops = Vec::new();
    let mut created = Vec::new();
    // The first part of a building without parts: the rest of the building
    // becomes a part too, or it would stop being drawn.
    if !scene.building.has_parts() {
        if let Some(outline) = &scene.building.outline {
            let handle = handles.next();
            ops.push(Op::CreateWay {
                handle,
                nodes: outline.node_ids.clone(),
                tags: pairs(&part_tags_from(&outline.tags, true)),
            });
            created.push(handle);
        }
    }
    let mut nodes = Vec::new();
    for c in corners {
        let handle = handles.next();
        ops.push(Op::CreateNode {
            handle,
            at: scene.frame.unproject(c),
        });
        nodes.push(handle);
    }
    nodes.push(nodes[0]);
    let mut t = Tags::new();
    t.insert("building:part".into(), "yes".into());
    t.insert("height".into(), format_height(base_z + NEW_PART_HEIGHT_M));
    if base_z > 0.05 {
        t.insert("min_height".into(), format_height(base_z));
    }
    let way = handles.next();
    ops.push(Op::CreateWay {
        handle: way,
        nodes,
        tags: pairs(&t),
    });
    created.push(way);
    ops.extend(add_to_relation(scene, &created));
    Plan {
        label: "new_part",
        ops,
        select: Some(way),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::BuildingRoot;
    use crate::world::{build_scene, Relation, Way, World};

    fn tags(pairs: &[(&str, &str)]) -> Tags {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn square(w: &mut World, id: i64, lat: f64, lon: f64, size: f64, t: &[(&str, &str)]) {
        let pts = [
            (lat, lon),
            (lat, lon + size),
            (lat + size, lon + size),
            (lat + size, lon),
        ];
        let mut nodes: Vec<i64> = (0..4).map(|i| id * 10 + i).collect();
        for (n, p) in nodes.iter().zip(pts) {
            w.nodes.insert(*n, p);
        }
        nodes.push(nodes[0]);
        w.ways.insert(
            id,
            Way {
                id,
                nodes,
                tags: tags(t),
            },
        );
    }

    fn part_scene() -> Scene {
        let mut w = World::default();
        square(&mut w, 1, 0.0, 0.0, 0.0004, &[("building", "yes")]);
        square(
            &mut w,
            2,
            0.0001,
            0.0001,
            0.0002,
            &[("building:part", "yes"), ("height", "20")],
        );
        build_scene(&w, BuildingRoot::Way(1)).unwrap()
    }

    fn creates(plan: &Plan) -> (usize, usize) {
        (
            plan.ops
                .iter()
                .filter(|o| matches!(o, Op::CreateNode { .. }))
                .count(),
            plan.ops
                .iter()
                .filter(|o| matches!(o, Op::CreateWay { .. }))
                .count(),
        )
    }

    #[test]
    fn cutting_a_part_keeps_one_half_and_makes_the_other_a_new_part() {
        let scene = part_scene();
        let c = scene.building.parts[0].centroid();
        let plan = split_line(&scene, 0, (c.0, c.1 - 10.0), (c.0, c.1 + 10.0)).unwrap();
        assert_eq!(plan.label, "split");
        assert_eq!(creates(&plan), (2, 1), "two cut nodes, one new way");
        assert_eq!(plan.select, Some(2), "the part stays selected");
        assert!(plan
            .ops
            .iter()
            .any(|o| matches!(o, Op::SetWayNodes { way: 2, .. })));
        // The new way has the part's tags.
        let new_tags = plan
            .ops
            .iter()
            .find_map(|o| match o {
                Op::CreateWay { tags, .. } => Some(tags.clone()),
                _ => None,
            })
            .unwrap();
        assert!(new_tags.contains(&("height".to_string(), "20".to_string())));
        // A cut that misses the part is refused.
        assert_eq!(
            split_line(&scene, 0, (c.0 + 500.0, 0.0), (c.0 + 500.0, 10.0)),
            Err("split_misses")
        );
    }

    #[test]
    fn cutting_the_outline_of_a_building_without_parts_makes_two_parts() {
        let mut w = World::default();
        square(
            &mut w,
            1,
            0.0,
            0.0,
            0.0004,
            &[("building", "yes"), ("building:levels", "4")],
        );
        let scene = build_scene(&w, BuildingRoot::Way(1)).unwrap();
        let c = scene.building.parts[0].centroid();
        let plan = split_line(&scene, 0, (c.0, c.1 - 10.0), (c.0, c.1 + 10.0)).unwrap();
        assert_eq!(creates(&plan), (2, 2), "two parts; the outline is kept");
        // The outline gets the two cut nodes in its own edges.
        assert!(plan
            .ops
            .iter()
            .any(|o| matches!(o, Op::SetWayNodes { way: 1, nodes } if nodes.len() == 7)));
        assert!(plan.ops.iter().all(|o| !matches!(o, Op::SetTags { .. })));
        let first = plan
            .ops
            .iter()
            .find_map(|o| match o {
                Op::CreateWay { tags, .. } => Some(tags.clone()),
                _ => None,
            })
            .unwrap();
        assert!(first.contains(&("building:part".to_string(), "yes".to_string())));
        assert!(first.contains(&("building:levels".to_string(), "4".to_string())));
    }

    #[test]
    fn a_cut_through_a_wall_shared_with_another_way_joins_it_too() {
        let mut w = World::default();
        square(&mut w, 1, 0.0, 0.0, 0.0004, &[("building:part", "yes")]);
        // A neighbouring part on the same two corner nodes (the wall
        // 10-11 along the south edge).
        w.ways.insert(
            7,
            Way {
                id: 7,
                nodes: vec![10, 11, 70, 71, 10],
                tags: tags(&[("building:part", "yes")]),
            },
        );
        w.nodes.insert(70, (-0.0004, 0.0004));
        w.nodes.insert(71, (-0.0004, 0.0));
        let scene = build_scene(&w, BuildingRoot::Way(1)).unwrap();
        let c = scene.building.parts[0].centroid();
        let plan = split_line(&scene, 0, (c.0, c.1 - 10.0), (c.0, c.1 + 10.0)).unwrap();
        let joined = plan
            .ops
            .iter()
            .find_map(|o| match o {
                Op::SetWayNodes { way: 7, nodes } => Some(nodes.clone()),
                _ => None,
            })
            .expect("the neighbour gets the cut node");
        assert_eq!(joined.len(), 6);
    }

    #[test]
    fn stacking_cuts_a_part_into_a_lower_and_an_upper() {
        let scene = part_scene();
        let plan = split_height(&scene, 0, 8.0).unwrap();
        assert_eq!(plan.label, "split_height");
        assert_eq!(creates(&plan), (0, 1));
        let lower = plan
            .ops
            .iter()
            .find_map(|o| match o {
                Op::SetTags { way: 2, tags } => Some(tags.clone()),
                _ => None,
            })
            .expect("the part becomes the lower piece");
        assert!(lower.contains(&("height".to_string(), "8".to_string())));
        let upper = plan
            .ops
            .iter()
            .find_map(|o| match o {
                Op::CreateWay { tags, nodes, .. } => Some((tags.clone(), nodes.len())),
                _ => None,
            })
            .unwrap();
        assert!(upper
            .0
            .contains(&("min_height".to_string(), "8".to_string())));
        assert_eq!(upper.1, 5, "the same footprint");
        // At the very top or bottom there is nothing to cut.
        assert_eq!(split_height(&scene, 0, 20.0), Err("split_height_outside"));
        assert_eq!(split_height(&scene, 0, 0.0), Err("split_height_outside"));
    }

    #[test]
    fn a_new_part_is_added_to_the_building_relation() {
        let mut w = World::default();
        square(&mut w, 1, 0.0, 0.0, 0.0004, &[("building", "yes")]);
        w.relations.push(Relation {
            id: 9,
            members: vec![(MemberKind::Way, 1, "outline".into())],
            tags: tags(&[("type", "building")]),
        });
        let scene = build_scene(&w, BuildingRoot::Relation(9)).unwrap();
        let corners = [(2.0, 2.0), (8.0, 2.0), (8.0, 6.0), (2.0, 6.0)];
        let plan = new_part(&scene, corners, 0.0);
        // The rest of the building becomes a part too, then the new one.
        assert_eq!(creates(&plan), (4, 2));
        let Some(Op::SetRelationMembers { members, .. }) = plan.ops.last() else {
            panic!("the relation gets its new parts: {:?}", plan.ops.last());
        };
        assert_eq!(
            members.iter().filter(|m| m.2 == "part").count(),
            2,
            "{members:?}"
        );
        let tags = plan
            .ops
            .iter()
            .rev()
            .find_map(|o| match o {
                Op::CreateWay { tags, .. } => Some(tags.clone()),
                _ => None,
            })
            .unwrap();
        assert!(tags.contains(&("height".to_string(), "3".to_string())));
        assert!(tags.iter().all(|(k, _)| k != "min_height"));
        // On a roof it stands on it.
        let raised = new_part(&scene, corners, 12.0);
        assert!(raised.ops.iter().any(|o| matches!(o,
            Op::CreateWay { tags, .. } if tags.contains(&("min_height".to_string(), "12".to_string())))));
    }
}
