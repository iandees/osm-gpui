//! Which ways pass through each node, kept compact.
//!
//! A country-sized extract has millions of way vertices, so a map of sets
//! (one allocation per node) costs hundreds of megabytes. This stores the
//! relation as sorted arrays (compressed sparse rows: a sorted list of node
//! ids, an offset per id, and the way indices they point at) built once from
//! the loaded ways, and keeps the few nodes an edit touches in a small
//! overlay that takes precedence.

use crate::ids::NodeId;
use crate::osm::OsmWay;
use rayon::prelude::*;
use std::collections::HashMap;

/// A way slot that was removed since the arrays were built.
const GONE: u32 = u32::MAX;

/// node id -> indices (into the layer's way tables) of the ways using it.
#[derive(Debug, Clone, Default)]
pub(super) struct NodeWays {
    /// Sorted, without duplicates.
    ids: Vec<NodeId>,
    /// `ways[starts[i]..starts[i + 1]]` belong to `ids[i]`.
    starts: Vec<u32>,
    ways: Vec<u32>,
    /// Nodes whose list was changed after the build, replacing the arrays'
    /// entry for them (an empty list: the node is in no way).
    overlay: HashMap<NodeId, Vec<u32>>,
}

impl NodeWays {
    /// The relation for `ways`, where a way's index is its position in the
    /// slice.
    pub(super) fn build(ways: &[&OsmWay]) -> Self {
        let mut pairs: Vec<(NodeId, u32)> = ways
            .par_iter()
            .enumerate()
            .flat_map_iter(|(idx, way)| way.nodes.iter().map(move |&n| (n, idx as u32)))
            .collect();
        pairs.par_sort_unstable();
        pairs.dedup();
        let mut ids = Vec::new();
        let mut starts = Vec::new();
        let mut out = Vec::with_capacity(pairs.len());
        for (n, w) in pairs {
            if ids.last() != Some(&n) {
                ids.push(n);
                starts.push(out.len() as u32);
            }
            out.push(w);
        }
        starts.push(out.len() as u32);
        ids.shrink_to_fit();
        Self {
            ids,
            starts,
            ways: out,
            overlay: HashMap::new(),
        }
    }

    /// The raw list for `id`, which may hold removed slots.
    fn list(&self, id: NodeId) -> &[u32] {
        if let Some(list) = self.overlay.get(&id) {
            return list;
        }
        match self.ids.binary_search(&id) {
            Ok(i) => &self.ways[self.starts[i] as usize..self.starts[i + 1] as usize],
            Err(_) => &[],
        }
    }

    /// Indices of the ways using `id`.
    pub(super) fn ways(&self, id: NodeId) -> impl Iterator<Item = usize> + '_ {
        self.list(id)
            .iter()
            .filter(|&&w| w != GONE)
            .map(|&w| w as usize)
    }

    /// Whether the way at `way_idx` uses `id`.
    pub(super) fn contains(&self, id: NodeId, way_idx: usize) -> bool {
        self.list(id).contains(&(way_idx as u32))
    }

    /// Whether any way uses `id`.
    pub(super) fn in_any_way(&self, id: NodeId) -> bool {
        self.list(id).iter().any(|&w| w != GONE)
    }

    /// How many ways use `id`.
    pub(super) fn count(&self, id: NodeId) -> usize {
        self.ways(id).count()
    }

    /// The overlay list for `id`, starting from the arrays' entry.
    fn edit(&mut self, id: NodeId) -> &mut Vec<u32> {
        if !self.overlay.contains_key(&id) {
            let current: Vec<u32> = self.ways(id).map(|w| w as u32).collect();
            self.overlay.insert(id, current);
        }
        self.overlay.get_mut(&id).expect("just inserted")
    }

    /// Record that the way at `way_idx` uses `id`.
    pub(super) fn add(&mut self, id: NodeId, way_idx: usize) {
        let list = self.edit(id);
        if !list.contains(&(way_idx as u32)) {
            list.push(way_idx as u32);
        }
    }

    /// Record that the way at `way_idx` no longer uses `id`.
    pub(super) fn remove(&mut self, id: NodeId, way_idx: usize) {
        if self.contains(id, way_idx) {
            self.edit(id).retain(|&w| w != way_idx as u32);
        }
    }

    /// Forget every way of `id` (the node is gone).
    pub(super) fn forget(&mut self, id: NodeId) {
        if self.in_any_way(id) {
            self.overlay.insert(id, Vec::new());
        } else {
            self.overlay.remove(&id);
        }
    }

    /// The way at `way_idx` was removed from the tables: drop it from every
    /// node and renumber the ways after it.
    pub(super) fn way_removed(&mut self, way_idx: usize) {
        let at = way_idx as u32;
        let shift = |w: &mut u32| {
            if *w == at {
                *w = GONE;
            } else if *w != GONE && *w > at {
                *w -= 1;
            }
        };
        self.ways.par_iter_mut().for_each(shift);
        for list in self.overlay.values_mut() {
            list.iter_mut().for_each(shift);
            list.retain(|&w| w != GONE);
        }
    }

    /// Every node that has ways, with their indices sorted; for tests.
    #[cfg(test)]
    pub(super) fn entries(&self) -> std::collections::BTreeMap<NodeId, Vec<usize>> {
        let mut out = std::collections::BTreeMap::new();
        for &id in self.ids.iter().chain(self.overlay.keys()) {
            let mut list: Vec<usize> = self.ways(id).collect();
            if !list.is_empty() {
                list.sort_unstable();
                out.insert(id, list);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::WayId;
    use crate::tags::Tags;

    fn way(id: i64, nodes: &[i64]) -> OsmWay {
        OsmWay {
            id: WayId(id),
            nodes: nodes.iter().map(|&n| NodeId(n)).collect(),
            version: 1,
            tags: Tags::new(),
        }
    }

    fn built(ways: &[OsmWay]) -> NodeWays {
        let refs: Vec<&OsmWay> = ways.iter().collect();
        NodeWays::build(&refs)
    }

    fn of(nw: &NodeWays, id: i64) -> Vec<usize> {
        let mut v: Vec<usize> = nw.ways(NodeId(id)).collect();
        v.sort_unstable();
        v
    }

    #[test]
    fn build_lists_each_way_once_per_node_even_for_a_closed_ring() {
        let nw = built(&[way(1, &[1, 2, 3, 1]), way(2, &[3, 4]), way(3, &[])]);
        assert_eq!(of(&nw, 1), vec![0]);
        assert_eq!(of(&nw, 3), vec![0, 1]);
        assert_eq!(of(&nw, 4), vec![1]);
        assert_eq!(of(&nw, 9), Vec::<usize>::new());
        assert_eq!(nw.count(NodeId(3)), 2);
        assert!(nw.contains(NodeId(4), 1));
        assert!(!nw.contains(NodeId(4), 0));
        assert!(nw.in_any_way(NodeId(2)));
        assert!(!nw.in_any_way(NodeId(9)));
    }

    #[test]
    fn edits_go_through_the_overlay_and_leave_other_nodes_alone() {
        let mut nw = built(&[way(1, &[1, 2]), way(2, &[2, 3])]);
        nw.add(NodeId(1), 1);
        nw.add(NodeId(1), 1);
        assert_eq!(of(&nw, 1), vec![0, 1]);
        nw.remove(NodeId(2), 0);
        assert_eq!(of(&nw, 2), vec![1]);
        nw.remove(NodeId(2), 1);
        assert!(!nw.in_any_way(NodeId(2)));
        nw.add(NodeId(77), 0);
        assert_eq!(of(&nw, 77), vec![0]);
        assert_eq!(of(&nw, 3), vec![1], "untouched");
        nw.forget(NodeId(3));
        assert!(!nw.in_any_way(NodeId(3)));
        nw.forget(NodeId(77));
        assert!(!nw.in_any_way(NodeId(77)));
    }

    #[test]
    fn removing_a_way_renumbers_the_ones_after_it_in_arrays_and_overlay() {
        let mut nw = built(&[way(1, &[1, 2]), way(2, &[2, 3]), way(3, &[3, 4])]);
        nw.add(NodeId(9), 2);
        nw.way_removed(1);
        assert_eq!(of(&nw, 1), vec![0]);
        assert_eq!(of(&nw, 2), vec![0]);
        assert_eq!(of(&nw, 3), vec![1]);
        assert_eq!(of(&nw, 4), vec![1]);
        assert_eq!(of(&nw, 9), vec![1]);
        nw.way_removed(0);
        assert_eq!(of(&nw, 1), Vec::<usize>::new());
        assert_eq!(of(&nw, 3), vec![0]);
        assert_eq!(of(&nw, 9), vec![0]);
        assert_eq!(nw.entries().len(), 3);
    }
}
