//! Which of the layer's features the feature filters hide (see
//! [`crate::feature_filters`]).
//!
//! The flags are worked out in one pass whenever the filters change or the
//! caches are rebuilt from scratch. Edits never change them: a feature added
//! or retagged stays visible (it was, or it could not have been edited) until
//! the filters next change, so nothing vanishes from under the pointer.
//! `filter_role` describes one feature by the same rules, for code that asks
//! beforehand which filter a retag would move it into.

use super::*;
use crate::feature_filters::{FeatureFilterSet, FilterRole};
use crate::osm::MemberType;

/// The hidden flags, index-aligned with the layer's way and node tables.
/// Empty vectors mean nothing is hidden, so the render loops pay one bounds
/// check when no filter is on.
#[derive(Debug, Default)]
pub(super) struct FilterState {
    pub(super) filters: Arc<FeatureFilterSet>,
    /// Aligned with `derived.way_ids`.
    pub(super) way_hidden: Vec<bool>,
    /// Aligned with `derived.node_cache.flat`.
    pub(super) node_hidden: Vec<bool>,
    /// Hidden area relations (multipolygons), drawn as fills.
    pub(super) relations: HashSet<RelationId>,
    /// Per filter: how many of this layer's features belong to it (ways,
    /// nodes on no way, multipolygons).
    pub(super) counts: Vec<usize>,
    /// How many features are hidden.
    pub(super) hidden_total: usize,
    /// Bumped whenever the flags are worked out or dropped. Anything cached
    /// across frames that depends on what is hidden (label placement) keys on
    /// it, the way it keys on the data revision, so a filter change shows at
    /// once and not at the next pan or zoom.
    pub(super) generation: u64,
}

impl OsmLayer {
    /// Use `filters` to decide which features to hide, and work the flags
    /// out again.
    pub fn set_feature_filters(&mut self, filters: Arc<FeatureFilterSet>) {
        self.filter.filters = filters;
        self.refresh_hidden();
    }

    /// The filters this layer hides features by; each layer has its own.
    pub fn feature_filters(&self) -> &Arc<FeatureFilterSet> {
        &self.filter.filters
    }

    /// Per filter of the current set, how many features of this layer belong
    /// to it.
    pub fn feature_filter_counts(&self) -> &[usize] {
        &self.filter.counts
    }

    /// How many of this layer's features the filters hide.
    pub fn hidden_feature_count(&self) -> usize {
        self.filter.hidden_total
    }

    /// What `feature` is to the filters, by the rules of `refresh_hidden_with`;
    /// `None` when this layer does not hold it.
    pub fn filter_role(&self, feature: &FeatureRef) -> Option<FilterRole> {
        if feature.layer_id != self.id {
            return None;
        }
        let data = self.store.osm_data.as_ref()?;
        match feature.kind {
            FeatureKind::Node => {
                let id = NodeId(feature.id);
                data.nodes.get(&id)?;
                Some(if self.derived.node_to_ways.in_any_way(id) {
                    FilterRole::Unfiltered
                } else {
                    FilterRole::LoneNode
                })
            }
            FeatureKind::Way => {
                let way = data.ways.get(&WayId(feature.id))?;
                // The first relation in the data's order is the one the
                // refresh lets the way go with.
                let area_relation = data
                    .relations
                    .iter()
                    .find(|r| {
                        self.derived.mp.entries.contains_key(&r.id)
                            && r.members.iter().any(|m| {
                                m.member_type == MemberType::Way && m.reference == feature.id
                            })
                    })
                    .map(|r| r.tags.clone());
                Some(FilterRole::Way {
                    closed: way.is_closed(),
                    area_relation,
                })
            }
            FeatureKind::Relation => {
                let id = RelationId(feature.id);
                data.relations.iter().find(|r| r.id == id)?;
                Some(if self.derived.mp.entries.contains_key(&id) {
                    FilterRole::AreaRelation
                } else {
                    FilterRole::Unfiltered
                })
            }
        }
    }

    #[inline]
    pub(super) fn way_hidden_at(&self, way_idx: usize) -> bool {
        self.filter
            .way_hidden
            .get(way_idx)
            .copied()
            .unwrap_or(false)
    }

    #[inline]
    pub(super) fn node_hidden_at(&self, node_idx: usize) -> bool {
        self.filter
            .node_hidden
            .get(node_idx)
            .copied()
            .unwrap_or(false)
    }

    /// Whether the way `id` is hidden.
    pub fn is_way_hidden(&self, id: WayId) -> bool {
        !self.filter.way_hidden.is_empty()
            && self
                .derived
                .way_id_to_index
                .get(&id)
                .is_some_and(|&i| self.way_hidden_at(i))
    }

    /// Whether the node `id` is hidden.
    pub fn is_node_hidden(&self, id: NodeId) -> bool {
        !self.filter.node_hidden.is_empty()
            && self
                .derived
                .node_cache
                .index_by_id
                .get(&id)
                .is_some_and(|&i| self.node_hidden_at(i))
    }

    /// Whether the area relation `id` is hidden.
    pub(super) fn is_relation_hidden(&self, id: RelationId) -> bool {
        self.filter.relations.contains(&id)
    }

    /// Whether a turn restriction's marker is hidden: when every one of its
    /// ways that is loaded is hidden, like a vertex goes with its ways.
    pub(super) fn is_restriction_hidden(
        &self,
        r: &crate::relation_overlay::RestrictionEntry,
    ) -> bool {
        !self.filter.way_hidden.is_empty()
            && r.ways
                .iter()
                .filter_map(|id| self.derived.way_id_to_index.get(id))
                .fold(None, |all, &i| {
                    Some(all.unwrap_or(true) && self.way_hidden_at(i))
                })
                .unwrap_or(false)
    }

    /// Drop every hidden flag (the tables they align with are being
    /// replaced); `refresh_hidden` works them out again.
    pub(super) fn clear_hidden(&mut self) {
        self.filter.generation += 1;
        self.filter.way_hidden.clear();
        self.filter.node_hidden.clear();
        self.filter.relations.clear();
        self.filter.hidden_total = 0;
    }

    /// Work every hidden flag out from the layer's data and the filters.
    pub(super) fn refresh_hidden(&mut self) {
        match self.store.osm_data.clone() {
            Some(data) => self.refresh_hidden_with(&data),
            None => {
                self.clear_hidden();
                self.filter.counts = vec![0; self.filter.filters.len()];
            }
        }
    }

    /// `refresh_hidden` for `data`, which the derived tables were just built
    /// from (it may not be in the store yet).
    pub(super) fn refresh_hidden_with(&mut self, data: &OsmData) {
        use rayon::prelude::*;
        let set = self.filter.filters.clone();
        let mut counts = vec![0usize; set.len()];
        self.clear_hidden();
        let others = set.others();

        // Multipolygons first: their untagged member ways go with them, and
        // their undated member ways go with their dates (hidden only when
        // every area relation they are in is out of the date range).
        let mut member_class: HashMap<WayId, usize> = HashMap::new();
        let mut member_out_of_dates: HashMap<WayId, bool> = HashMap::new();
        let mut relation_class: Vec<(RelationId, usize, bool)> = Vec::new();
        for r in &data.relations {
            if !self.derived.mp.entries.contains_key(&r.id) {
                continue;
            }
            let class = set.classify_area(&r.tags);
            let out = set.outside_dates(&r.tags);
            counts[class] += 1;
            relation_class.push((r.id, class, out));
            for m in r
                .members
                .iter()
                .filter(|m| m.member_type == MemberType::Way)
            {
                member_class.entry(WayId(m.reference)).or_insert(class);
                let all_out = member_out_of_dates
                    .entry(WayId(m.reference))
                    .or_insert(true);
                *all_out &= out;
            }
        }

        let dated = set.date_range().is_some();
        // Per way: its filter, and whether the date range hides it.
        let way_class: Vec<(usize, bool)> = self
            .derived
            .way_ids
            .par_iter()
            .map(|id| match data.ways.get(id) {
                Some(w) => {
                    let c = set.classify_way(&w.tags, w.is_closed());
                    let c = if c == others {
                        member_class.get(id).copied().unwrap_or(c)
                    } else {
                        c
                    };
                    let out = dated
                        && match crate::edtf::lifespan(&w.tags) {
                            Some(_) => set.outside_dates(&w.tags),
                            None => member_out_of_dates.get(id).copied().unwrap_or(false),
                        };
                    (c, out)
                }
                None => (others, false),
            })
            .collect();
        for &(c, _) in &way_class {
            counts[c] += 1;
        }

        // Nodes: on a way, hidden when all of its ways are; on none, by its
        // own filter.
        let node_class: Vec<Option<usize>> = self
            .derived
            .node_cache
            .flat
            .par_iter()
            .map(|&(id, _, _)| {
                if self.derived.node_to_ways.in_any_way(id) {
                    None
                } else {
                    Some(
                        data.nodes
                            .get(&id)
                            .map_or(others, |n| set.classify_node(&n.tags)),
                    )
                }
            })
            .collect();
        for c in node_class.iter().flatten() {
            counts[*c] += 1;
        }
        self.filter.counts = counts;

        if !set.hides_anything() {
            return;
        }
        let way_hidden: Vec<bool> = way_class
            .iter()
            .map(|&(c, out)| out || set.is_hidden(c))
            .collect();
        // A node out of the date range by its own tags is hidden even on a
        // way that is shown (a vertex follows its ways otherwise).
        let node_out_of_dates = |id: NodeId| {
            dated
                && data
                    .nodes
                    .get(&id)
                    .is_some_and(|n| set.outside_dates(&n.tags))
        };
        let node_hidden: Vec<bool> = node_class
            .par_iter()
            .zip(self.derived.node_cache.flat.par_iter())
            .map(|(class, &(id, _, _))| match class {
                Some(c) => set.is_hidden(*c) || node_out_of_dates(id),
                None => {
                    node_out_of_dates(id)
                        || self
                            .derived
                            .node_to_ways
                            .ways(id)
                            .all(|wi| way_hidden.get(wi).copied().unwrap_or(false))
                }
            })
            .collect();
        let relations: HashSet<RelationId> = relation_class
            .into_iter()
            .filter(|&(_, c, out)| out || set.is_hidden(c))
            .map(|(id, _, _)| id)
            .collect();
        let standalone_hidden = node_class
            .iter()
            .zip(&node_hidden)
            .filter(|(c, h)| c.is_some() && **h)
            .count();
        self.filter.hidden_total =
            way_hidden.iter().filter(|h| **h).count() + standalone_hidden + relations.len();
        self.filter.way_hidden = way_hidden;
        self.filter.node_hidden = node_hidden;
        self.filter.relations = relations;
    }
}
