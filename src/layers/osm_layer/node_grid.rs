//! A compact spatial index of a layer's nodes, for box select and hit tests.
//!
//! An R-tree over every node of a country-sized extract takes hundreds of
//! megabytes and a second or more to build. This is a uniform grid over
//! Web Mercator meters stored as sorted arrays (cell keys, an offset per
//! cell, and the node ids grouped by cell), built with one parallel sort. It
//! holds ids only: positions are read from the layer's `NodeCache`, so the
//! grid never has its own copy to keep current. A node an edit moves, adds
//! or removes goes on a small `dirty` list instead, which every query also
//! checks against the cache.

use super::derived::NodeCache;
use crate::ids::NodeId;
use rayon::prelude::*;
use std::collections::HashSet;

/// Cell edge in Web Mercator meters.
const CELL: f64 = 64.0;
/// Added to a cell coordinate so it packs into 32 unsigned bits.
const OFFSET: i64 = 1 << 31;
/// Cell coordinates are clamped to this magnitude.
const LIMIT: f64 = 1e9;

fn cell_of(v: f64) -> i64 {
    (v / CELL).floor().clamp(-LIMIT, LIMIT) as i64
}

fn key(cx: i64, cy: i64) -> u64 {
    (((cy + OFFSET) as u64) << 32) | ((cx + OFFSET) as u64)
}

fn cell_x(key: u64) -> i64 {
    (key & 0xffff_ffff) as i64 - OFFSET
}

#[derive(Debug, Clone, Default)]
pub(super) struct NodeGrid {
    /// Sorted, without duplicates.
    keys: Vec<u64>,
    /// `ids[starts[i]..starts[i + 1]]` are the nodes of cell `keys[i]`.
    starts: Vec<u32>,
    ids: Vec<NodeId>,
    /// Smallest and largest occupied cell row, to bound a query.
    rows: Option<(i64, i64)>,
    /// Nodes whose entry in the arrays cannot be trusted (moved, added or
    /// removed since the build); their position comes from the cache.
    dirty: HashSet<NodeId>,
}

impl NodeGrid {
    /// The grid of every node in `cache`.
    pub(super) fn build(cache: &NodeCache) -> Self {
        let mut cells: Vec<(u64, NodeId)> = cache
            .flat
            .par_iter()
            .map(|&(id, x, y)| (key(cell_of(x), cell_of(y)), id))
            .collect();
        cells.par_sort_unstable_by_key(|&(k, _)| k);
        let mut keys = Vec::new();
        let mut starts = Vec::new();
        let mut ids = Vec::with_capacity(cells.len());
        for &(k, id) in &cells {
            if keys.last() != Some(&k) {
                keys.push(k);
                starts.push(ids.len() as u32);
            }
            ids.push(id);
        }
        starts.push(ids.len() as u32);
        let rows = match (keys.first(), keys.last()) {
            (Some(&first), Some(&last)) => {
                Some(((first >> 32) as i64 - OFFSET, (last >> 32) as i64 - OFFSET))
            }
            _ => None,
        };
        Self {
            keys,
            starts,
            ids,
            rows,
            dirty: HashSet::new(),
        }
    }

    /// `id` was moved, added or removed: stop trusting its grid entry.
    pub(super) fn touch(&mut self, id: NodeId) {
        self.dirty.insert(id);
    }

    /// The nodes of `cache` inside the rectangle `min..=max` (Web Mercator
    /// meters), in no particular order.
    pub(super) fn in_rect(&self, cache: &NodeCache, min: [f64; 2], max: [f64; 2]) -> Vec<NodeId> {
        let mut out = Vec::new();
        let inside = |id: NodeId| {
            cache.index_by_id.get(&id).is_some_and(|&idx| {
                let (_, x, y) = cache.flat[idx];
                x >= min[0] && x <= max[0] && y >= min[1] && y <= max[1]
            })
        };
        if let Some((first_row, last_row)) = self.rows {
            let (cx0, cx1) = (cell_of(min[0]), cell_of(max[0]));
            let (ry0, ry1) = (cell_of(min[1]), cell_of(max[1]));
            for cy in ry0.max(first_row)..=ry1.min(last_row) {
                let (lo, hi) = (key(cx0, cy), key(cx1, cy));
                let first = self.keys.partition_point(|&k| k < lo);
                for i in first..self.keys.len() {
                    let k = self.keys[i];
                    if k > hi {
                        break;
                    }
                    let cell = &self.ids[self.starts[i] as usize..self.starts[i + 1] as usize];
                    // A cell strictly inside the rectangle holds only nodes
                    // inside it; the cells on its edge need their nodes tested.
                    let cx = cell_x(k);
                    let whole = cx > cx0 && cx < cx1 && cy > ry0 && cy < ry1;
                    for &id in cell {
                        if self.dirty.contains(&id) {
                            continue;
                        }
                        if whole || inside(id) {
                            out.push(id);
                        }
                    }
                }
            }
        }
        out.extend(self.dirty.iter().copied().filter(|&id| inside(id)));
        out
    }

    /// Every node of `cache`, as `in_rect` finds them; for tests.
    #[cfg(test)]
    pub(super) fn all(&self, cache: &NodeCache) -> Vec<NodeId> {
        self.in_rect(cache, [-1e12, -1e12], [1e12, 1e12])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cache_of(points: &[(i64, f64, f64)]) -> NodeCache {
        let mut cache = NodeCache::new();
        for &(id, x, y) in points {
            cache.index_by_id.insert(NodeId(id), cache.flat.len());
            cache.flat.push((NodeId(id), x, y));
        }
        cache
    }

    fn sorted(mut v: Vec<NodeId>) -> Vec<NodeId> {
        v.sort_unstable();
        v
    }

    fn brute(cache: &NodeCache, min: [f64; 2], max: [f64; 2]) -> Vec<NodeId> {
        sorted(
            cache
                .flat
                .iter()
                .filter(|&&(_, x, y)| x >= min[0] && x <= max[0] && y >= min[1] && y <= max[1])
                .map(|&(id, _, _)| id)
                .collect(),
        )
    }

    /// A deterministic scatter over a few kilometres, around the origin and
    /// including negative coordinates.
    fn scatter(n: i64) -> Vec<(i64, f64, f64)> {
        let mut s = 0x2545_f491_4f6c_dd1du64;
        let mut next = move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s % 1_000_000) as f64 / 1_000_000.0
        };
        (1..=n)
            .map(|id| (id, (next() - 0.5) * 6000.0, (next() - 0.5) * 6000.0))
            .collect()
    }

    #[test]
    fn queries_match_a_brute_force_scan() {
        let cache = cache_of(&scatter(3000));
        let grid = NodeGrid::build(&cache);
        for (min, max) in [
            ([-100.0, -100.0], [100.0, 100.0]),
            ([-3000.0, -3000.0], [3000.0, 3000.0]),
            ([10.0, 10.0], [11.0, 11.0]),
            ([-1500.0, 200.0], [-700.0, 2900.0]),
            ([5000.0, 5000.0], [6000.0, 6000.0]),
            ([-1e12, -1e12], [1e12, 1e12]),
            ([0.0, 0.0], [0.0, 0.0]),
        ] {
            assert_eq!(
                sorted(grid.in_rect(&cache, min, max)),
                brute(&cache, min, max),
                "{min:?}..{max:?}"
            );
        }
    }

    #[test]
    fn a_node_on_a_cell_border_is_found_from_either_side() {
        let cache = cache_of(&[(1, 64.0, 64.0), (2, 63.999, 64.0), (3, -64.0, -0.0)]);
        let grid = NodeGrid::build(&cache);
        for (min, max) in [
            ([64.0, 64.0], [64.0, 64.0]),
            ([0.0, 0.0], [64.0, 64.0]),
            ([64.0, 64.0], [128.0, 128.0]),
            ([-64.0, -1.0], [-64.0, 1.0]),
        ] {
            assert_eq!(
                sorted(grid.in_rect(&cache, min, max)),
                brute(&cache, min, max),
                "{min:?}..{max:?}"
            );
        }
    }

    #[test]
    fn moved_added_and_removed_nodes_are_found_where_they_are_now() {
        let mut cache = cache_of(&scatter(500));
        let mut grid = NodeGrid::build(&cache);
        // Move node 7 far away.
        let idx = cache.index_by_id[&NodeId(7)];
        cache.flat[idx] = (NodeId(7), 9000.0, 9000.0);
        grid.touch(NodeId(7));
        // Add node 1000.
        cache.index_by_id.insert(NodeId(1000), cache.flat.len());
        cache.flat.push((NodeId(1000), 1.0, 2.0));
        grid.touch(NodeId(1000));
        // Remove node 8 (the last entry moves into its slot, like a swap).
        let idx = cache.index_by_id.remove(&NodeId(8)).unwrap();
        cache.flat.swap_remove(idx);
        if let Some(&(moved, _, _)) = cache.flat.get(idx) {
            cache.index_by_id.insert(moved, idx);
        }
        grid.touch(NodeId(8));
        for (min, max) in [
            ([8000.0, 8000.0], [10000.0, 10000.0]),
            ([-10.0, -10.0], [10.0, 10.0]),
            ([-3000.0, -3000.0], [3000.0, 3000.0]),
            ([-1e12, -1e12], [1e12, 1e12]),
        ] {
            assert_eq!(
                sorted(grid.in_rect(&cache, min, max)),
                brute(&cache, min, max),
                "{min:?}..{max:?}"
            );
        }
        assert!(!grid.all(&cache).contains(&NodeId(8)));
    }

    #[test]
    fn an_empty_grid_finds_nothing() {
        let cache = NodeCache::new();
        let grid = NodeGrid::build(&cache);
        assert!(grid.in_rect(&cache, [-1e9, -1e9], [1e9, 1e9]).is_empty());
    }
}
