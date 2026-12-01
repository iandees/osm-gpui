//! Loading one historical version of an object (`load_object` with `n123v2`).
//!
//! The API serves `GET /api/0.6/{node,way,relation}/{id}/{version}`, which
//! returns that object alone. What a way or relation refers to is resolved as
//! follows, and the result says when it was not exact:
//!
//! - A node is the node at that version.
//! - A way's nodes are each taken at the newest version that was not newer
//!   than the way version (compared by timestamp, from the node's history).
//!   That is two requests per node, so for a way with more than
//!   [`MAX_HISTORIC_NODES`] nodes, or when one lookup fails, the nodes are
//!   the *current* ones and the result carries a warning.
//! - A relation is loaded alone, without its members (a warning).

use crate::ids::{NodeId, WayId};
use crate::osm::{OsmData, OsmParser};
use crate::osm_api::{fetch_api_body, OsmApiError};
use crate::selection::FeatureKind;

/// Most nodes of a way looked up one by one in their history.
pub const MAX_HISTORIC_NODES: usize = 40;
/// Nodes asked for per request when the current ones are used.
const NODES_PER_REQUEST: usize = 100;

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

/// `(version, timestamp)` of every `<node>`, `<way>` or `<relation>` element
/// in `xml` that has both, in document order.
pub fn versions_in(xml: &str) -> Vec<(u32, String)> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut out = Vec::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                if !matches!(e.name().as_ref(), "node" | "way" | "relation") {
                    continue;
                }
                let (mut version, mut timestamp) = (None, None);
                for attr in e.attributes().flatten() {
                    let value = attr.value.to_string();
                    match attr.key.as_ref() {
                        "version" => version = value.parse::<u32>().ok(),
                        "timestamp" => timestamp = Some(value),
                        _ => {}
                    }
                }
                if let (Some(v), Some(t)) = (version, timestamp) {
                    out.push((v, t));
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

/// The newest version in `history` whose timestamp is not after `at`. The
/// API's timestamps are all UTC in one format, so they order as text. When
/// every version is newer (clock skew), the oldest one.
pub fn version_at(history: &[(u32, String)], at: &str) -> Option<u32> {
    history
        .iter()
        .filter(|(_, t)| t.as_str() <= at)
        .max_by_key(|(v, _)| *v)
        .or_else(|| history.iter().min_by_key(|(v, _)| *v))
        .map(|(v, _)| *v)
}

fn noun(kind: FeatureKind) -> &'static str {
    match kind {
        FeatureKind::Node => "node",
        FeatureKind::Way => "way",
        FeatureKind::Relation => "relation",
    }
}

fn url(base: &str, kind: FeatureKind, id: i64, tail: &str) -> String {
    format!(
        "{}/api/0.6/{}/{}{}",
        base.trim_end_matches('/'),
        noun(kind),
        id,
        tail
    )
}

/// The node `id` as it was at `timestamp`, or `None` if that cannot be found.
fn node_at(
    http: &dyn crate::http::HttpClient,
    base: &str,
    token: Option<&str>,
    id: NodeId,
    timestamp: &str,
) -> Option<crate::osm::OsmNode> {
    let history = fetch_api_body(
        http,
        &url(base, FeatureKind::Node, id.get(), "/history"),
        token,
    )
    .ok()?;
    let version = version_at(&versions_in(&history), timestamp)?;
    let body = fetch_api_body(
        http,
        &url(base, FeatureKind::Node, id.get(), &format!("/{version}")),
        token,
    )
    .ok()?;
    OsmParser::parse_str(&body).ok()?.nodes.remove(&id)
}

/// Fetch version `version` of object `(kind, id)` with what it refers to.
/// Blocking: call from a worker thread.
pub fn fetch_version(
    http: &dyn crate::http::HttpClient,
    base: &str,
    token: Option<&str>,
    kind: FeatureKind,
    id: i64,
    version: u32,
) -> Result<Historic, OsmApiError> {
    let body = fetch_api_body(http, &url(base, kind, id, &format!("/{version}")), token)?;
    let mut data = OsmParser::parse_str(&body).map_err(OsmApiError::Parse)?;
    let mut out = Historic {
        data: OsmData::default(),
        nodes_are_current: false,
        members_missing: kind == FeatureKind::Relation,
    };
    if kind == FeatureKind::Way {
        let timestamp = versions_in(&body)
            .into_iter()
            .find(|(v, _)| *v == version)
            .map(|(_, t)| t);
        let node_ids = data
            .ways
            .get(&WayId(id))
            .map(|w| {
                let mut ids = w.nodes.clone();
                ids.sort();
                ids.dedup();
                ids
            })
            .unwrap_or_default();
        let mut missing: Vec<NodeId> = Vec::new();
        match timestamp {
            Some(ts) if node_ids.len() <= MAX_HISTORIC_NODES => {
                for node_id in node_ids {
                    match node_at(http, base, token, node_id, &ts) {
                        Some(node) => {
                            data.nodes.insert(node_id, node);
                        }
                        None => missing.push(node_id),
                    }
                }
            }
            _ => missing = node_ids,
        }
        if !missing.is_empty() {
            out.nodes_are_current = true;
            for chunk in missing.chunks(NODES_PER_REQUEST) {
                let ids: Vec<String> = chunk.iter().map(|n| n.get().to_string()).collect();
                let url = format!(
                    "{}/api/0.6/nodes?nodes={}",
                    base.trim_end_matches('/'),
                    ids.join(",")
                );
                let nodes = fetch_api_body(http, &url, token)?;
                let current = OsmParser::parse_str(&nodes).map_err(OsmApiError::Parse)?;
                data.nodes.extend(current.nodes);
            }
        }
    }
    out.data = data;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    const HISTORY: &str = r#"<osm>
      <node id="1" version="1" timestamp="2020-01-01T00:00:00Z" lat="1" lon="1"/>
      <node id="1" version="2" timestamp="2021-06-01T12:00:00Z" lat="2" lon="2"/>
      <node id="1" version="3" timestamp="2023-03-03T03:03:03Z" lat="3" lon="3"/>
    </osm>"#;

    #[test]
    fn versions_and_timestamps_are_read_in_order() {
        let v = versions_in(HISTORY);
        assert_eq!(v.len(), 3);
        assert_eq!(v[1], (2, "2021-06-01T12:00:00Z".to_string()));
        assert!(versions_in("<osm><node id=\"1\" lat=\"1\" lon=\"1\"/></osm>").is_empty());
        assert!(versions_in("not xml").is_empty());
    }

    #[test]
    fn the_version_at_a_time_is_the_newest_not_after_it() {
        let v = versions_in(HISTORY);
        assert_eq!(version_at(&v, "2021-06-01T12:00:00Z"), Some(2));
        assert_eq!(version_at(&v, "2022-01-01T00:00:00Z"), Some(2));
        assert_eq!(version_at(&v, "2030-01-01T00:00:00Z"), Some(3));
        // Older than everything: the oldest version.
        assert_eq!(version_at(&v, "2019-01-01T00:00:00Z"), Some(1));
        assert_eq!(version_at(&[], "2022-01-01T00:00:00Z"), None);
    }
}
