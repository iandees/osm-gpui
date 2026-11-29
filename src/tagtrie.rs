//! Offline tag suggestions from a bundled snapshot of taginfo's most used
//! keys and their most used values (`assets/tagdata.json`), an idea and data
//! format from Matt (watmildon) in TagDuelling, MIT licensed:
//! <https://github.com/watmildon/TagDuelling> (format: `docs/tagtrie-api.md`,
//! data: `js/tagdata.json`).
//!
//! To refresh the snapshot, replace `assets/tagdata.json` with a newer copy
//! of that file; nothing else needs to change.
//!
//! The file is a compressed trie of key names (each key's node carries its
//! popularity rank `e` and its values as indices `v` into the shared value
//! list `V`). It is flattened once, on first use, into a list of keys in rank
//! order, which is small enough (a few thousand entries) to scan linearly
//! with a substring match, the same matching taginfo's `query=` does.
//!
//! This answers the key, value and popular-key lookups without any network
//! request, so nothing typed leaves the machine. The snapshot has ranks but no
//! counts, so every item's `count` is 0 (the dropdown shows no count for it).

use crate::taginfo::{TaginfoItem, TaginfoQuery};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::OnceLock;

const DATA: &str = include_str!("../assets/tagdata.json");

/// Most items one lookup returns (taginfo's page size in `taginfo::TaginfoQuery::url`).
const LIMIT: usize = 20;
/// Most keys the popular-keys lookup returns.
const POPULAR_LIMIT: usize = 100;

#[derive(Deserialize)]
struct Raw {
    #[serde(rename = "V")]
    values: Vec<String>,
    #[serde(rename = "T")]
    trie: Node,
}

#[derive(Deserialize, Default)]
struct Node {
    /// Rank, present when a key ends here.
    #[serde(default)]
    e: Option<u32>,
    #[serde(default)]
    v: Vec<usize>,
    #[serde(default)]
    c: HashMap<String, Node>,
}

/// The flattened snapshot.
pub struct TagTrie {
    /// `(key, indices into values)`, most popular key first.
    keys: Vec<(String, Vec<usize>)>,
    values: Vec<String>,
}

fn flatten(node: &Node, prefix: &str, out: &mut Vec<(u32, String, Vec<usize>)>) {
    if let Some(rank) = node.e {
        out.push((rank, prefix.to_string(), node.v.clone()));
    }
    for (edge, child) in &node.c {
        flatten(child, &format!("{prefix}{edge}"), out);
    }
}

impl TagTrie {
    /// Parse the JSON format described in the module docs. `None` if it is not that.
    pub fn from_json(json: &str) -> Option<TagTrie> {
        let raw: Raw = serde_json::from_str(json).ok()?;
        let mut flat = Vec::new();
        flatten(&raw.trie, "", &mut flat);
        flat.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        Some(TagTrie {
            keys: flat.into_iter().map(|(_, k, v)| (k, v)).collect(),
            values: raw.values,
        })
    }

    /// The bundled snapshot (empty if it somehow fails to parse).
    pub fn bundled() -> &'static TagTrie {
        static TRIE: OnceLock<TagTrie> = OnceLock::new();
        TRIE.get_or_init(|| {
            TagTrie::from_json(DATA).unwrap_or(TagTrie {
                keys: Vec::new(),
                values: Vec::new(),
            })
        })
    }

    /// Keys containing `typed` (case-insensitively), those that start with it
    /// first, each group most popular first.
    pub fn match_keys(&self, typed: &str, limit: usize) -> Vec<String> {
        let names = self.keys.iter().map(|(k, _)| k.as_str());
        match_text(names, typed, limit)
    }

    /// Values of `key` containing `typed` (case-insensitively), those that
    /// start with it first, each group most popular first. Empty for a key
    /// the snapshot does not have.
    pub fn match_values(&self, key: &str, typed: &str, limit: usize) -> Vec<String> {
        let Some((_, indices)) = self.keys.iter().find(|(k, _)| k == key) else {
            return Vec::new();
        };
        let names = indices
            .iter()
            .filter_map(|&i| self.values.get(i))
            .map(String::as_str);
        match_text(names, typed, limit)
    }

    /// The `limit` most popular keys.
    pub fn popular_keys(&self, limit: usize) -> Vec<String> {
        self.keys
            .iter()
            .take(limit)
            .map(|(k, _)| k.clone())
            .collect()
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

    const SMALL: &str = r#"{"m":{},"V":["yes","residential","service","no"],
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
