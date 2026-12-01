//! Loading one historical version of an object (`load_object` with `n123v2`).
//!
//! The API serves `GET /api/0.6/{node,way,relation}/{id}/{version}`, which
//! returns that object alone. What a way or relation refers to is resolved as
//! follows, and the result says when it was not exact:
//!
//! - A node is the node at that version.
//! - A way's nodes are each taken at the newest version that was not newer
//!   than the way version (by timestamp, from the node's history). That is two
//!   requests per node, so for a way with more than [`MAX_HISTORIC_NODES`]
//!   nodes, or when one lookup fails, the nodes are the *current* ones and the
//!   result carries a warning.
//! - A relation is loaded alone, without its members (a warning).

use crate::http::HttpClient;
use crate::ids::{NodeId, WayId};
use crate::object_history::{history_url, parse_history, HistoryVersion};
use crate::osm::{OsmData, OsmNode, OsmParser};
use crate::osm_api::{element_url, fetch_api_body, OsmApiError};
use crate::selection::FeatureKind;

/// Most nodes of a way looked up one by one in their history.
pub const MAX_HISTORIC_NODES: usize = 40;

/// What was loaded and how exact it is.
#[derive(Debug, Clone, PartialEq)]
pub struct Historic {
    pub data: OsmData,
    /// A way's nodes (some or all) are the current ones, not those of the
    /// way's time.
    pub nodes_are_current: bool,
    /// A relation was loaded without its members.
    pub members_missing: bool,
}

/// The newest version not after `at` (Unix seconds); when every version is
/// newer, the oldest one.
pub fn version_at(history: &[HistoryVersion], at: i64) -> Option<u32> {
    history
        .iter()
        .filter(|v| v.timestamp.is_some_and(|t| t <= at))
        .max_by_key(|v| v.version)
        .or_else(|| history.iter().min_by_key(|v| v.version))
        .map(|v| v.version)
}

/// Node `id` as it was at `at`, or `None` when that cannot be found.
fn node_at(
    http: &dyn HttpClient,
    base: &str,
    token: Option<&str>,
    id: NodeId,
    at: i64,
) -> Option<OsmNode> {
    let history =
        fetch_api_body(http, &history_url(base, FeatureKind::Node, id.get()), token).ok()?;
    let history = parse_history(&history, FeatureKind::Node, id.get()).ok()?;
    let version = version_at(&history.versions, at)?;
    let url = format!(
        "{}/{version}",
        element_url(base, FeatureKind::Node, id.get(), false)
    );
    let body = fetch_api_body(http, &url, token).ok()?;
    OsmParser::parse_str(&body).ok()?.nodes.remove(&id)
}

/// Fetch version `version` of object `(kind, id)` with what it refers to.
/// Blocking: call from a worker thread.
pub fn fetch_version(
    http: &dyn HttpClient,
    base: &str,
    token: Option<&str>,
    kind: FeatureKind,
    id: i64,
    version: u32,
) -> Result<Historic, OsmApiError> {
    let url = format!("{}/{version}", element_url(base, kind, id, false));
    let body = fetch_api_body(http, &url, token)?;
    let mut data = OsmParser::parse_str(&body).map_err(OsmApiError::Parse)?;
    let mut out = Historic {
        data: OsmData::default(),
        nodes_are_current: false,
        members_missing: kind == FeatureKind::Relation,
    };
    if let Some(way) = (kind == FeatureKind::Way)
        .then(|| data.ways.get(&WayId(id)))
        .flatten()
    {
        let mut ids = way.nodes.clone();
        ids.sort();
        ids.dedup();
        let at = parse_history(&body, kind, id)
            .ok()
            .and_then(|h| h.versions.first().and_then(|v| v.timestamp))
            .filter(|_| ids.len() <= MAX_HISTORIC_NODES);
        let mut missing = Vec::new();
        for node_id in ids {
            let node = at.and_then(|at| node_at(http, base, token, node_id, at));
            match node {
                Some(node) => {
                    data.nodes.insert(node_id, node);
                }
                None => missing.push(node_id),
            }
        }
        // The rest are the current nodes, many to a request.
        out.nodes_are_current = !missing.is_empty();
        for chunk in missing.chunks(100) {
            let ids: Vec<String> = chunk.iter().map(|n| n.get().to_string()).collect();
            let url = format!(
                "{}/api/0.6/nodes?nodes={}",
                base.trim_end_matches('/'),
                ids.join(",")
            );
            let current = OsmParser::parse_str(&fetch_api_body(http, &url, token)?)
                .map_err(OsmApiError::Parse)?;
            data.nodes.extend(current.nodes);
        }
    }
    out.data = data;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn v(version: u32, timestamp: i64) -> HistoryVersion {
        let xml = format!(r#"<osm><node id="1" version="{version}" lat="0" lon="0"/></osm>"#);
        let mut entry = parse_history(&xml, FeatureKind::Node, 1)
            .unwrap()
            .versions
            .remove(0);
        entry.timestamp = Some(timestamp);
        entry
    }

    #[test]
    fn the_version_at_a_time_is_the_newest_not_after_it() {
        let h = [v(1, 100), v(2, 200), v(3, 300)];
        assert_eq!(version_at(&h, 200), Some(2));
        assert_eq!(version_at(&h, 250), Some(2));
        assert_eq!(version_at(&h, 999), Some(3));
        // Older than everything: the oldest version.
        assert_eq!(version_at(&h, 50), Some(1));
        assert_eq!(version_at(&[], 50), None);
    }
}
