//! Offline tag suggestions from a bundled snapshot of the most used OSM keys
//! and their most used values (`assets/tagdata.json`), curated by Matt
//! (watmildon) in <https://github.com/watmildon/osm-tag-trie> (MIT licensed;
//! the data is derived from OpenStreetMap via taginfo, ODbL).
//!
//! Parsing and lookup of the file are done by that project's `osm-tag-trie`
//! crate, pinned to a data release tag in `Cargo.toml`. To update, bump the tag
//! there and replace `assets/tagdata.json` with the same release's
//! `tagdata-curated.json`; nothing else needs to change.
//!
//! The crate matches by prefix. The suggestion dropdowns match anywhere in the
//! name, like taginfo's `query=`, so the keys are listed once, in rank order,
//! and scanned linearly (a couple of thousand entries) with a substring match.
//!
//! This answers the key, value and popular-key lookups without any network
//! request, so nothing typed leaves the machine. The snapshot has ranks but no
//! counts, so every item's `count` is 0 (the dropdown shows no count for it).

use crate::taginfo::{TaginfoItem, TaginfoQuery};
use std::sync::OnceLock;

const DATA: &str = include_str!("../assets/tagdata.json");

/// Most items one lookup returns (taginfo's page size in `taginfo::TaginfoQuery::url`).
const LIMIT: usize = 20;
/// Most keys the popular-keys lookup returns.
const POPULAR_LIMIT: usize = 100;

/// The snapshot, with its keys listed in rank order.
pub struct TagTrie {
    trie: osm_tag_trie::TagTrie,
    /// Every key, most popular first.
    keys: Vec<String>,
}

impl TagTrie {
    /// Parse the JSON format of `tagdata.json`. `None` if it is not that.
    pub fn from_json(json: &str) -> Option<TagTrie> {
        let trie = osm_tag_trie::TagTrie::from_json_str(json).ok()?;
        let keys = trie.all_keys(usize::MAX);
        Some(TagTrie { trie, keys })
    }

    /// The bundled snapshot (empty if it somehow fails to parse).
    pub fn bundled() -> &'static TagTrie {
        static TRIE: OnceLock<TagTrie> = OnceLock::new();
        TRIE.get_or_init(|| {
            TagTrie::from_json(DATA).unwrap_or_else(|| {
                let empty = r#"{"m":{"k":0,"v":0,"t":""},"V":[],"T":{}}"#;
                TagTrie::from_json(empty).expect("empty snapshot parses")
            })
        })
    }

    /// Keys containing `typed` (case-insensitively), those that start with it
    /// first, each group most popular first.
    pub fn match_keys(&self, typed: &str, limit: usize) -> Vec<String> {
        match_text(self.keys.iter().map(String::as_str), typed, limit)
    }

    /// Values of `key` containing `typed` (case-insensitively), those that
    /// start with it first, each group most popular first. Empty for a key
    /// the snapshot does not have.
    pub fn match_values(&self, key: &str, typed: &str, limit: usize) -> Vec<String> {
        match_text(self.trie.values(key, usize::MAX).into_iter(), typed, limit)
    }

    /// The `limit` most popular keys.
    pub fn popular_keys(&self, limit: usize) -> Vec<String> {
        self.keys.iter().take(limit).cloned().collect()
    }

    /// Answer a taginfo query from the snapshot. `None` for the kinds it
    /// cannot answer (related keys need co-occurrence counts).
    pub fn answer(&self, query: &TaginfoQuery) -> Option<Vec<TaginfoItem>> {
        let texts = match query {
            TaginfoQuery::Keys { prefix } => self.match_keys(prefix, LIMIT),
            TaginfoQuery::Values { key, prefix, .. } => self.match_values(key, prefix, LIMIT),
            TaginfoQuery::Popular { .. } => self.popular_keys(POPULAR_LIMIT),
            TaginfoQuery::Related { .. } => return None,
        };
        Some(
            texts
                .into_iter()
                .map(|text| TaginfoItem { text, count: 0 })
                .collect(),
        )
    }
}

/// Items of `names` (already in popularity order) that contain `typed`,
/// prefix matches first. An empty `typed` matches everything.
fn match_text<'a>(names: impl Iterator<Item = &'a str>, typed: &str, limit: usize) -> Vec<String> {
    let q = typed.trim().to_lowercase();
    let mut prefix = Vec::new();
    let mut inner = Vec::new();
    for name in names {
        let lower = name.to_lowercase();
        if lower.starts_with(&q) {
            prefix.push(name.to_string());
        } else if lower.contains(&q) {
            inner.push(name.to_string());
        }
    }
    prefix.extend(inner);
    prefix.truncate(limit);
    prefix
}

#[cfg(test)]
mod tests {
    use super::*;

    const SMALL: &str = r#"{"m":{"k":3,"v":4,"t":"test"},"V":["yes","residential","service","no"],
        "T":{"c":{"high":{"c":{"way":{"e":2,"v":[1,2]}}},
                  "building":{"e":1,"v":[0,3]},
                  "bridge":{"e":3,"v":[0]}}}}"#;

    #[test]
    fn keys_come_back_in_rank_order_prefix_first() {
        let t = TagTrie::from_json(SMALL).unwrap();
        assert_eq!(t.match_keys("", 10), ["building", "highway", "bridge"]);
        assert_eq!(t.match_keys("b", 10), ["building", "bridge"]);
        // "way" is only inside "highway"
        assert_eq!(t.match_keys("WAY", 10), ["highway"]);
        assert_eq!(t.match_keys("b", 1), ["building"]);
        assert_eq!(t.popular_keys(2), ["building", "highway"]);
    }

    #[test]
    fn values_belong_to_their_key() {
        let t = TagTrie::from_json(SMALL).unwrap();
        assert_eq!(
            t.match_values("highway", "", 10),
            ["residential", "service"]
        );
        assert_eq!(t.match_values("highway", "res", 10), ["residential"]);
        assert!(t.match_values("nope", "", 10).is_empty());
    }

    #[test]
    fn answers_taginfo_queries_but_not_related() {
        let t = TagTrie::from_json(SMALL).unwrap();
        let q = TaginfoQuery::Values {
            key: "building".into(),
            prefix: "y".into(),
            object: None,
        };
        let got = t.answer(&q).unwrap();
        assert_eq!(
            got,
            [TaginfoItem {
                text: "yes".into(),
                count: 0
            }]
        );
        let related = TaginfoQuery::Related {
            key: "a".into(),
            value: "b".into(),
            object: None,
        };
        assert!(t.answer(&related).is_none());
    }

    #[test]
    fn the_bundled_snapshot_loads() {
        let t = TagTrie::bundled();
        assert_eq!(t.popular_keys(1), ["building"]);
        assert!(t
            .match_values("highway", "res", 5)
            .contains(&"residential".to_string()));
        assert!(t.match_keys("addr:", 50).len() > 3);
    }
}
