//! What an extension may change: its `edit` operations, applied to the
//! editing layer through a [`Recording`] so that they are one undo step, and
//! all-or-nothing.

use std::collections::HashMap;

use crate::coordinates::LatLon;
use crate::edit_ops::Recording;
use crate::ids::{NodeId, RelationId, WayId};
use crate::osm::{MemberType, OsmMember};
use crate::selection::{FeatureKind, FeatureRef};
use crate::tags::Tags;

use super::runtime::{EditOp, FeatureKind as ExtKind, FeatureRef as ExtRef, Member};

/// The most operations one edit may hold.
pub const MAX_OPS: usize = 100_000;

/// The real ids of the features an edit created, by the handles the
/// extension named them with.
pub type Handles = HashMap<i64, i64>;

fn kind(k: ExtKind) -> FeatureKind {
    match k {
        ExtKind::Node => FeatureKind::Node,
        ExtKind::Way => FeatureKind::Way,
        ExtKind::Relation => FeatureKind::Relation,
    }
}

fn member_type(k: ExtKind) -> MemberType {
    match k {
        ExtKind::Node => MemberType::Node,
        ExtKind::Way => MemberType::Way,
        ExtKind::Relation => MemberType::Relation,
    }
}

/// The id an extension means by `id`: the feature a handle of this edit
/// created, or else `id` itself.
pub fn resolve(handles: &Handles, id: i64) -> i64 {
    handles.get(&id).copied().unwrap_or(id)
}

/// `refs` with the handles of earlier edits replaced by real ids.
pub fn resolve_refs(handles: &Handles, refs: &[ExtRef]) -> Vec<(FeatureKind, i64)> {
    refs.iter()
        .map(|r| (kind(r.kind), resolve(handles, r.id)))
        .collect()
}

fn lat_lon(at: &super::runtime::LatLon) -> Result<LatLon, String> {
    if at.lat.is_finite()
        && at.lon.is_finite()
        && (-90.0..=90.0).contains(&at.lat)
        && (-180.0..=180.0).contains(&at.lon)
    {
        Ok(LatLon::new(at.lat, at.lon))
    } else {
        Err(format!(
            "position {}, {} is not on the Earth",
            at.lat, at.lon
        ))
    }
}

fn pairs(tags: &[(String, String)]) -> Tags {
    Tags::from_pairs(tags.iter().cloned())
}

/// Make the tags of `target` exactly `tags`.
fn set_tags(
    rec: &mut Recording<'_>,
    target: (FeatureKind, i64),
    tags: &[(String, String)],
) -> Result<(), String> {
    let (k, id) = target;
    let feature = FeatureRef {
        layer_id: rec.layer_id(),
        kind: k,
        id,
    };
    let Some(current) = rec.layer().feature_tags(&feature) else {
        return Err(format!("{k:?} {id} is not in the editing layer"));
    };
    let wanted = pairs(tags);
    for key in current.keys() {
        if wanted.get(key).is_none() {
            rec.remove_tag(k, id, key).map_err(|e| e.to_string())?;
        }
    }
    for (key, value) in wanted.iter() {
        if current.get(key) != Some(value.as_str()) {
            rec.set_tag(k, id, key, value).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn nodes(handles: &Handles, ids: &[i64]) -> Vec<NodeId> {
    ids.iter().map(|&id| NodeId(resolve(handles, id))).collect()
}

fn check_way_size(len: usize) -> Result<(), String> {
    match crate::limits::way_over_limit(len, crate::limits::way_full_message) {
        Some(message) => Err(message),
        None => Ok(()),
    }
}

fn check_nodes_exist(rec: &Recording<'_>, ids: &[NodeId]) -> Result<(), String> {
    for id in ids {
        if rec.layer().node_lat_lon(*id).is_none() {
            return Err(format!("node {id} is not in the editing layer"));
        }
    }
    Ok(())
}

fn new_handle(rec: &Recording<'_>, handles: &Handles, handle: i64) -> Result<(), String> {
    if handle >= 0 {
        return Err(format!("handle {handle} must be negative"));
    }
    let layer = rec.layer();
    if [FeatureKind::Node, FeatureKind::Way, FeatureKind::Relation]
        .into_iter()
        .any(|k| layer.has_feature(k, handle))
    {
        return Err(format!(
            "handle {handle} is already the id of a feature in the editing layer"
        ));
    }
    if handles.contains_key(&handle) {
        return Err(format!("handle {handle} is used twice"));
    }
    Ok(())
}

const MAX_TAG_CHARS: usize = crate::validator::MAX_TAG_CHARS;

fn check_tags(tags: &[(String, String)]) -> Result<(), String> {
    for (key, value) in tags {
        if key.is_empty() {
            return Err("a tag key may not be empty".into());
        }
        if key.chars().count() > MAX_TAG_CHARS || value.chars().count() > MAX_TAG_CHARS {
            return Err(format!(
                "tag \"{}\" is too long (keys and values hold at most {MAX_TAG_CHARS} characters)",
                key.chars().take(40).collect::<String>()
            ));
        }
    }
    Ok(())
}

/// Refuse `members` for relation `relation`: every member must exist (in the
/// layer, or created earlier in this edit), roles are at most 255 characters,
/// and a relation may not contain itself, directly or through other
/// relations. Repeated members are allowed (the validator only warns).
fn check_relation_members(
    rec: &Recording<'_>,
    relation: i64,
    members: &[OsmMember],
) -> Result<(), String> {
    let layer = rec.layer();
    if !layer.has_feature(FeatureKind::Relation, relation) {
        return Err(format!("relation {relation} is not in the editing layer"));
    }
    for m in members {
        if m.role.chars().count() > MAX_TAG_CHARS {
            return Err(format!(
                "a member role is too long (at most {MAX_TAG_CHARS} characters)"
            ));
        }
        let id = m.reference;
        let (name, feature_kind) = match m.member_type {
            MemberType::Node => ("node", FeatureKind::Node),
            MemberType::Way => ("way", FeatureKind::Way),
            MemberType::Relation => ("relation", FeatureKind::Relation),
        };
        if !layer.has_feature(feature_kind, id) {
            return Err(format!("{name} {id} is not in the editing layer"));
        }
        if m.member_type == MemberType::Relation && id == relation {
            return Err(format!("relation {relation} may not contain itself"));
        }
    }
    // A cycle: some member relation already contains `relation` further down.
    let mut seen = std::collections::HashSet::new();
    let mut stack: Vec<i64> = members
        .iter()
        .filter(|m| m.member_type == MemberType::Relation)
        .map(|m| m.reference)
        .collect();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        let Some(r) = layer.relation(RelationId(id)) else {
            continue;
        };
        for m in &r.members {
            if m.member_type != MemberType::Relation {
                continue;
            }
            if m.reference == relation {
                return Err(format!(
                    "relation {relation} may not contain relation {id}, which contains it"
                ));
            }
            stack.push(m.reference);
        }
    }
    Ok(())
}

/// Apply `ops` in order. On the first refusal the caller rolls the
/// recording back; `handles` holds what was created until then.
pub fn apply_ops(
    rec: &mut Recording<'_>,
    ops: &[EditOp],
    handles: &mut Handles,
) -> Result<(), String> {
    if ops.len() > MAX_OPS {
        return Err(format!(
            "{} operations in one edit (at most {MAX_OPS})",
            ops.len()
        ));
    }
    for op in ops {
        match op {
            EditOp::SetTags(e) => {
                check_tags(&e.tags)?;
                let target = (kind(e.target.kind), resolve(handles, e.target.id));
                set_tags(rec, target, &e.tags)?;
            }
            EditOp::MoveNodes(moves) => {
                let moves = moves
                    .iter()
                    .map(|m| Ok((NodeId(resolve(handles, m.id)), lat_lon(&m.at)?)))
                    .collect::<Result<Vec<_>, String>>()?;
                let ids: Vec<NodeId> = moves.iter().map(|(id, _)| *id).collect();
                check_nodes_exist(rec, &ids)?;
                rec.commit_node_moves(&moves).map_err(|e| e.to_string())?;
            }
            EditOp::CreateNode(n) => {
                new_handle(rec, handles, n.handle)?;
                check_tags(&n.tags)?;
                let id = rec.add_node(lat_lon(&n.at)?);
                handles.insert(n.handle, id.get());
                for (k, v) in &n.tags {
                    rec.set_tag(FeatureKind::Node, id.get(), k, v)
                        .map_err(|e| e.to_string())?;
                }
            }
            EditOp::CreateWay(w) => {
                new_handle(rec, handles, w.handle)?;
                check_tags(&w.tags)?;
                let ids = nodes(handles, &w.nodes);
                if ids.len() < 2 {
                    return Err("a way needs at least two nodes".into());
                }
                check_nodes_exist(rec, &ids)?;
                check_way_size(ids.len())?;
                let id = rec.add_way(ids, pairs(&w.tags));
                handles.insert(w.handle, id.get());
            }
            EditOp::SetWayNodes(w) => {
                let ids = nodes(handles, &w.nodes);
                if ids.len() < 2 {
                    return Err("a way needs at least two nodes".into());
                }
                check_nodes_exist(rec, &ids)?;
                check_way_size(ids.len())?;
                rec.set_way_nodes(WayId(resolve(handles, w.id)), ids)
                    .map_err(|e| e.to_string())?;
            }
            EditOp::SetRelationMembers(r) => {
                let members: Vec<OsmMember> = r
                    .members
                    .iter()
                    .map(|m: &Member| OsmMember {
                        member_type: member_type(m.kind),
                        reference: resolve(handles, m.id),
                        role: m.role.clone(),
                    })
                    .collect();
                let relation = resolve(handles, r.id);
                check_relation_members(rec, relation, &members)?;
                rec.set_relation_members(RelationId(relation), members)
                    .map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(())
}
