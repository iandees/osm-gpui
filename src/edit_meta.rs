//! Who last edited each object, as the server recorded it.
//!
//! Every version of an OSM object carries the user, changeset and time of the
//! edit that made it. `OsmNode`/`OsmWay`/`OsmRelation` do not hold those (they
//! are built in too many places to carry fields nothing but the Selection
//! panel reads), so the parsers and the upload path record them here, keyed by
//! `(kind, id, version)`. A version of an object never changes once the server
//! has it, so this is a cache of immutable facts: a stale entry cannot
//! exist, only a missing one. Ids repeat across API servers (production, dev),
//! so the store keeps each server's entries apart.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::selection::FeatureKind;

/// Entries kept at most. A huge extract would otherwise hold a user name
/// and three numbers for every object of the planet; beyond this the
/// objects read in later simply have no "last edited by".
const MAX_ENTRIES: usize = 3_000_000;

/// The edit that produced one version of an object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementEdit {
    pub user: Option<Arc<str>>,
    /// The user's numeric id.
    pub uid: Option<i64>,
    pub changeset: Option<i64>,
    /// Seconds since the Unix epoch.
    pub timestamp: Option<i64>,
}

impl ElementEdit {
    pub fn is_empty(&self) -> bool {
        self.user.is_none()
            && self.uid.is_none()
            && self.changeset.is_none()
            && self.timestamp.is_none()
    }
}

type Edits = HashMap<(FeatureKind, i64, u32), ElementEdit>;

/// Per API server, then per object version.
static STORE: Mutex<Option<HashMap<String, Edits>>> = Mutex::new(None);

fn with_store<T>(server: &str, f: impl FnOnce(&mut Edits, usize) -> T) -> T {
    let mut guard = STORE.lock().unwrap_or_else(|e| e.into_inner());
    let servers = guard.get_or_insert_with(HashMap::new);
    let others: usize = servers
        .iter()
        .filter(|(s, _)| s.as_str() != server)
        .map(|(_, e)| e.len())
        .sum();
    f(servers.entry(server.to_string()).or_default(), others)
}

/// Remember `edit` as the one that made `version` of `(kind, id)` on the
/// API server `server`. New (negative-id), unversioned and empty entries are
/// not kept.
pub fn record_all(
    server: &str,
    entries: impl IntoIterator<Item = (FeatureKind, i64, i64, ElementEdit)>,
) {
    with_store(server, |store, others| {
        for (kind, id, version, mut edit) in entries {
            let Ok(version) = u32::try_from(version) else {
                continue;
            };
            if id <= 0 || version == 0 || edit.is_empty() {
                continue;
            }
            if store.len() + others >= MAX_ENTRIES && !store.contains_key(&(kind, id, version)) {
                continue;
            }
            // Some sources name the user without the uid; keep the one a
            // fuller source gave.
            if let Some(old) = store.get(&(kind, id, version)) {
                if edit.uid.is_none() && old.user == edit.user {
                    edit.uid = old.uid;
                }
            }
            store.insert((kind, id, version), edit);
        }
    });
}

/// The edit that made `version` of `(kind, id)` on `server`, if known.
pub fn get(server: &str, kind: FeatureKind, id: i64, version: u32) -> Option<ElementEdit> {
    with_store(server, |store, _| store.get(&(kind, id, version)).cloned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(user: &str, changeset: i64) -> ElementEdit {
        ElementEdit {
            user: Some(user.into()),
            uid: None,
            changeset: Some(changeset),
            timestamp: Some(10),
        }
    }

    #[test]
    fn a_later_record_without_the_uid_keeps_it() {
        let s = "https://edit-meta-test-uid.example";
        let full = ElementEdit {
            uid: Some(7),
            ..edit("alice", 1)
        };
        record_all(s, [(FeatureKind::Node, 1, 1, full.clone())]);
        record_all(s, [(FeatureKind::Node, 1, 1, edit("alice", 1))]);
        assert_eq!(get(s, FeatureKind::Node, 1, 1), Some(full));
    }

    #[test]
    fn remembers_per_version_and_per_server() {
        let s = "https://edit-meta-test-a.example";
        record_all(
            s,
            [
                (FeatureKind::Way, 5, 2, edit("alice", 1)),
                (FeatureKind::Way, 5, 3, edit("bob", 2)),
                // Not worth keeping.
                (FeatureKind::Way, -1, 1, edit("carol", 3)),
                (FeatureKind::Way, 6, 0, edit("carol", 3)),
                (
                    FeatureKind::Way,
                    7,
                    1,
                    ElementEdit {
                        user: None,
                        uid: None,
                        changeset: None,
                        timestamp: None,
                    },
                ),
            ],
        );
        assert_eq!(
            get(s, FeatureKind::Way, 5, 3).unwrap().user.as_deref(),
            Some("bob")
        );
        assert_eq!(
            get(s, FeatureKind::Way, 5, 2).unwrap().user.as_deref(),
            Some("alice")
        );
        assert_eq!(get(s, FeatureKind::Way, 5, 1), None);
        assert_eq!(get(s, FeatureKind::Way, -1, 1), None);
        assert_eq!(get(s, FeatureKind::Way, 6, 0), None);
        assert_eq!(get(s, FeatureKind::Way, 7, 1), None);
        assert_eq!(get(s, FeatureKind::Node, 5, 3), None);
        // Another server starts empty.
        assert_eq!(
            get("https://edit-meta-test-b.example", FeatureKind::Way, 5, 3),
            None
        );
    }
}
