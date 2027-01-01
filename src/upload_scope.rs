//! "Upload Selection": which pending changes go with the selected objects.
//!
//! Selecting an object takes its own change. A way also takes the changes to
//! its nodes (new, moved and deleted), the other pieces it was split into and
//! the ways joined into it; a relation takes its new members. On top of that
//! comes whatever the server needs to accept those: new objects that are
//! referred to, and the edits that let go of objects being deleted.
//! Everything else stays pending.

use std::collections::{HashMap, HashSet};

use crate::layers::diff::LayerDiff;
use crate::layers::LayerId;
use crate::osm::{MemberType, OsmData};
use crate::osm_upload::UploadResult;
use crate::selection::{FeatureKind, FeatureRef};

type Object = (FeatureKind, i64);

/// The objects of each layer that an upload of the selection may send.
/// An object stays listed after it is sent, so a diff filtered later (a
/// multi-changeset upload, or a retry) still finds the rest.
#[derive(Debug, Default, Clone)]
pub struct UploadScope {
    objects: HashMap<LayerId, HashSet<Object>>,
}

impl UploadScope {
    /// Add what `selected` (its entries for `layer`) pulls in from `diff`,
    /// the layer's pending changes of `current` against `original`.
    pub fn add_layer(
        &mut self,
        layer: LayerId,
        original: &OsmData,
        current: &OsmData,
        diff: &LayerDiff,
        selected: &[FeatureRef],
    ) {
        let start: Vec<Object> = selected
            .iter()
            .filter(|f| f.layer_id == layer)
            .map(|f| (f.kind, f.id))
            .collect();
        if start.is_empty() {
            return;
        }
        let included = Closure::new(original, current, diff).run(&start);
        if !included.is_empty() {
            self.objects.insert(layer, included);
        }
    }

    /// Whether anything in `layer` is to be uploaded.
    pub fn has_layer(&self, layer: LayerId) -> bool {
        self.objects.contains_key(&layer)
    }

    /// The part of `diff` (of `layer`) that is in scope.
    pub fn filter(&self, layer: LayerId, mut diff: LayerDiff) -> LayerDiff {
        let empty = HashSet::new();
        let keep = self.objects.get(&layer).unwrap_or(&empty);
        let node = |id: i64| keep.contains(&(FeatureKind::Node, id));
        let way = |id: i64| keep.contains(&(FeatureKind::Way, id));
        let relation = |id: i64| keep.contains(&(FeatureKind::Relation, id));
        diff.created_nodes.retain(|n| node(n.id.get()));
        diff.modified_nodes.retain(|n| node(n.id.get()));
        diff.deleted_node_ids.retain(|(id, _)| node(id.get()));
        diff.created_ways.retain(|w| way(w.id.get()));
        diff.modified_ways.retain(|w| way(w.id.get()));
        diff.deleted_way_ids.retain(|(id, _)| way(id.get()));
        diff.created_relations.retain(|r| relation(r.id.get()));
        diff.modified_relations.retain(|r| relation(r.id.get()));
        diff.deleted_relation_ids
            .retain(|(id, _)| relation(id.get()));
        diff
    }

    /// Follow new objects to the ids the server gave them.
    pub fn remap(&mut self, result: &UploadResult) {
        for objects in self.objects.values_mut() {
            let renamed: Vec<Object> = objects
                .iter()
                .filter_map(|&(kind, id)| {
                    let new = match kind {
                        FeatureKind::Node => result
                            .node_id_remap
                            .get(&crate::ids::NodeId(id))
                            .map(|(n, _)| n.get()),
                        FeatureKind::Way => result
                            .way_id_remap
                            .get(&crate::ids::WayId(id))
                            .map(|(n, _)| n.get()),
                        FeatureKind::Relation => result
                            .relation_id_remap
                            .get(&crate::ids::RelationId(id))
                            .map(|(n, _)| n.get()),
                    }?;
                    Some((kind, new))
                })
                .collect();
            objects.extend(renamed);
        }
    }
}

fn member_object(member_type: &MemberType, id: i64) -> Object {
    let kind = match member_type {
        MemberType::Node => FeatureKind::Node,
        MemberType::Way => FeatureKind::Way,
        MemberType::Relation => FeatureKind::Relation,
    };
    (kind, id)
}

struct Closure<'a> {
    original: &'a OsmData,
    current: &'a OsmData,
    diff: &'a LayerDiff,
    changed: HashSet<Object>,
    created: HashSet<Object>,
    deleted: HashSet<Object>,
    /// For each deleted object, the ways and relations that referred to it
    /// before the edits.
    referrers: HashMap<Object, Vec<Object>>,
}

impl<'a> Closure<'a> {
    fn new(original: &'a OsmData, current: &'a OsmData, diff: &'a LayerDiff) -> Self {
        use FeatureKind::{Node, Relation, Way};
        let mut created = HashSet::new();
        created.extend(diff.created_nodes.iter().map(|n| (Node, n.id.get())));
        created.extend(diff.created_ways.iter().map(|w| (Way, w.id.get())));
        created.extend(
            diff.created_relations
                .iter()
                .map(|r| (Relation, r.id.get())),
        );
        let mut deleted = HashSet::new();
        deleted.extend(diff.deleted_node_ids.iter().map(|(i, _)| (Node, i.get())));
        deleted.extend(diff.deleted_way_ids.iter().map(|(i, _)| (Way, i.get())));
        deleted.extend(
            diff.deleted_relation_ids
                .iter()
                .map(|(i, _)| (Relation, i.get())),
        );
        let mut changed: HashSet<Object> = created.union(&deleted).copied().collect();
        changed.extend(diff.modified_nodes.iter().map(|n| (Node, n.id.get())));
        changed.extend(diff.modified_ways.iter().map(|w| (Way, w.id.get())));
        changed.extend(
            diff.modified_relations
                .iter()
                .map(|r| (Relation, r.id.get())),
        );

        let mut referrers: HashMap<Object, Vec<Object>> = HashMap::new();
        if !deleted.is_empty() {
            for way in original.ways.values() {
                for node in &way.nodes {
                    let node = (Node, node.get());
                    if deleted.contains(&node) {
                        referrers.entry(node).or_default().push((Way, way.id.get()));
                    }
                }
            }
            for relation in &original.relations {
                for member in &relation.members {
                    let object = member_object(&member.member_type, member.reference);
                    if deleted.contains(&object) {
                        referrers
                            .entry(object)
                            .or_default()
                            .push((Relation, relation.id.get()));
                    }
                }
            }
        }

        Self {
            original,
            current,
            diff,
            changed,
            created,
            deleted,
            referrers,
        }
    }

    /// Every changed object that goes with `selected`.
    fn run(&self, selected: &[Object]) -> HashSet<Object> {
        // `whole`: picked for itself, so its shape goes with it, not only
        // what the server needs.
        let mut work: Vec<(Object, bool)> = selected.iter().map(|&o| (o, true)).collect();
        let mut seen: HashSet<(Object, bool)> = HashSet::new();
        let mut included = HashSet::new();
        while let Some((object, whole)) = work.pop() {
            if !seen.insert((object, whole)) {
                continue;
            }
            if self.changed.contains(&object) {
                included.insert(object);
            }
            for &referrer in self.referrers.get(&object).into_iter().flatten() {
                if self.changed.contains(&referrer) {
                    work.push((referrer, false));
                }
            }
            match object.0 {
                FeatureKind::Node => {}
                FeatureKind::Way => self.way(object.1, whole, &mut work),
                FeatureKind::Relation => {
                    let relation = self
                        .current
                        .relations
                        .iter()
                        .find(|r| r.id.get() == object.1);
                    for member in relation.into_iter().flat_map(|r| &r.members) {
                        let member = member_object(&member.member_type, member.reference);
                        if self.created.contains(&member) {
                            work.push((member, false));
                        }
                    }
                }
            }
        }
        included
    }

    fn way(&self, id: i64, whole: bool, work: &mut Vec<(Object, bool)>) {
        let key = crate::ids::WayId(id);
        let Some(way) = self.current.ways.get(&key) else {
            return;
        };
        for node in &way.nodes {
            let node = (FeatureKind::Node, node.get());
            if whole || self.created.contains(&node) {
                work.push((node, false));
            }
        }
        if !whole {
            return;
        }
        let Some(before) = self.original.ways.get(&key) else {
            return;
        };
        for node in &before.nodes {
            let node = (FeatureKind::Node, node.get());
            if self.deleted.contains(&node) {
                work.push((node, false));
            }
        }
        let now: HashSet<_> = way.nodes.iter().copied().collect();
        let then: HashSet<_> = before.nodes.iter().copied().collect();
        // Split: a new way made only of nodes this one used to have.
        if !then.is_subset(&now) {
            for piece in &self.diff.created_ways {
                if piece.nodes.len() < 2 || !piece.nodes.iter().all(|n| then.contains(n)) {
                    continue;
                }
                let piece = (FeatureKind::Way, piece.id.get());
                work.push((piece, true));
                // Routes and restrictions that gained the new piece.
                for relation in &self.diff.modified_relations {
                    let has_piece = relation
                        .members
                        .iter()
                        .any(|m| member_object(&m.member_type, m.reference) == piece);
                    if has_piece {
                        work.push(((FeatureKind::Relation, relation.id.get()), false));
                    }
                }
            }
        }
        // Join: a deleted way whose remaining nodes this one took over.
        if !now.is_subset(&then) {
            for (gone, _) in &self.diff.deleted_way_ids {
                let Some(gone) = self.original.ways.get(gone) else {
                    continue;
                };
                let taken = gone.nodes.iter().filter(|n| now.contains(n)).count();
                let all = gone.nodes.iter().all(|n| {
                    now.contains(n) || self.deleted.contains(&(FeatureKind::Node, n.get()))
                });
                if all && taken >= 2 {
                    work.push(((FeatureKind::Way, gone.id.get()), false));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
