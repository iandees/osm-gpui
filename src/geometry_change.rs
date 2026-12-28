//! The shape of an object before and after a change, for drawing on the map.
//!
//! A way's history lists only node ids, so the shape of an old way version
//! has to be rebuilt from where each of its nodes was at the time.

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::coordinates::LatLon;
use crate::http::{fetch_with_retries_progress, HttpClient, HttpRequest, RetryPolicy};
use crate::object_history::{
    fetch_history_with, parse_elements, HistoryError, HistoryVersion, ObjectHistory,
};
use crate::selection::FeatureKind;

/// Nodes asked about in one `GET /nodes?nodes=…`.
const NODES_PER_REQUEST: usize = 400;
/// The most single-node histories fetched for one version.
pub const MAX_NODE_HISTORIES: usize = 200;

/// A node is one point, a way its line. Empty: the object did not exist.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Shape {
    pub before: Vec<LatLon>,
    pub after: Vec<LatLon>,
}

impl Shape {
    pub fn is_empty(&self) -> bool {
        self.before.is_empty() && self.after.is_empty()
    }
}

/// Where a node was just before the changeset of `at`, and just after it.
/// `versions` are the node's, oldest first.
fn around(versions: &[HistoryVersion], at: &HistoryVersion) -> (Option<LatLon>, Option<LatLon>) {
    let up_to = |v: &&HistoryVersion| v.timestamp <= at.timestamp;
    let ours = |v: &&HistoryVersion| v.changeset.is_some() && v.changeset == at.changeset;
    let before = versions.iter().rev().filter(up_to).find(|v| !ours(v));
    // A node uploaded with the way can be stamped a moment after it.
    let after = versions
        .iter()
        .rev()
        .find(ours)
        .or_else(|| versions.iter().rev().find(up_to));
    (
        before.and_then(|v| v.state.position),
        after.and_then(|v| v.state.position),
    )
}

/// The shape of way version `number`, before and after it, from the
/// histories of its nodes.
fn way_shape_from(
    history: &ObjectHistory,
    number: u32,
    nodes: &HashMap<i64, Vec<HistoryVersion>>,
) -> Shape {
    let Some(index) = history.versions.iter().position(|v| v.version == number) else {
        return Shape::default();
    };
    let at = &history.versions[index];
    let previous = index.checked_sub(1).map(|i| &history.versions[i]);
    let line = |ids: &[i64], after: bool| {
        ids.iter()
            .filter_map(|id| {
                let (was, is) = around(nodes.get(id)?, at);
                if after {
                    is
                } else {
                    was
                }
            })
            .collect()
    };
    Shape {
        before: previous.map_or_else(Vec::new, |p| line(&p.state.nodes, false)),
        after: line(&at.state.nodes, true),
    }
}

fn get_text(
    client: &dyn HttpClient,
    url: String,
    cancel: &AtomicBool,
) -> Result<String, HistoryError> {
    let response = fetch_with_retries_progress(
        client,
        &HttpRequest::get(url),
        &RetryPolicy::standard(),
        &mut |_, _| !cancel.load(Ordering::Relaxed),
    )?;
    if cancel.load(Ordering::Relaxed) {
        return Err(HistoryError::Cancelled);
    }
    response
        .into_string()
        .map_err(|e| HistoryError::Network(e.to_string()))
}

/// Fetch what is needed to draw way version `number`. One request says which
/// nodes have not changed since; only the others need their history.
/// Synchronous, so call it from a worker thread.
pub fn fetch_way_shape(
    client: &dyn HttpClient,
    api_base: &str,
    history: &ObjectHistory,
    number: u32,
    cancel: &AtomicBool,
) -> Result<Shape, HistoryError> {
    let Some(index) = history.versions.iter().position(|v| v.version == number) else {
        return Ok(Shape::default());
    };
    let at = &history.versions[index];
    let previous = index.checked_sub(1).map(|i| &history.versions[i]);
    let ids: Vec<i64> = previous
        .iter()
        .flat_map(|p| &p.state.nodes)
        .chain(&at.state.nodes)
        .copied()
        .collect::<BTreeSet<i64>>()
        .into_iter()
        .collect();

    let mut nodes: HashMap<i64, Vec<HistoryVersion>> = HashMap::new();
    let mut changed_since: Vec<i64> = Vec::new();
    for chunk in ids.chunks(NODES_PER_REQUEST) {
        let list: Vec<String> = chunk.iter().map(i64::to_string).collect();
        let url = format!(
            "{}/api/0.6/nodes?nodes={}",
            api_base.trim_end_matches('/'),
            list.join(",")
        );
        let body = get_text(client, url, cancel)?;
        let latest = parse_elements(&body, FeatureKind::Node)
            .map_err(|e| HistoryError::Parse(e.to_string()))?;
        for (id, node) in latest {
            let unchanged =
                node.visible && node.timestamp < at.timestamp && node.changeset != at.changeset;
            if unchanged {
                nodes.insert(id, vec![node]);
            } else {
                changed_since.push(id);
            }
        }
    }
    if changed_since.len() > MAX_NODE_HISTORIES {
        return Err(HistoryError::TooManyNodes(changed_since.len()));
    }
    for id in changed_since {
        let node = fetch_history_with(client, api_base, FeatureKind::Node, id, cancel)?;
        nodes.insert(id, node.versions);
    }
    Ok(way_shape_from(history, number, &nodes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::fake::{ok, FakeClient};
    use crate::object_history::parse_history;

    const WAY: &str = r#"<osm>
      <way id="9" version="1" changeset="1" timestamp="2020-01-01T00:00:00Z">
        <nd ref="1"/><nd ref="2"/>
      </way>
      <way id="9" version="2" changeset="5" timestamp="2021-01-01T00:00:00Z">
        <nd ref="1"/><nd ref="2"/>
      </way>
    </osm>"#;

    #[test]
    fn a_way_version_is_drawn_with_its_nodes_as_they_were() {
        let history = parse_history(WAY, FeatureKind::Way, 9).unwrap();
        // Node 1 never changed. Node 2 moved in the way's changeset (stamped
        // a second late) and again afterwards.
        let latest = r#"<osm>
          <node id="1" version="1" changeset="1" timestamp="2020-01-01T00:00:00Z" lat="1" lon="1"/>
          <node id="2" version="3" changeset="8" timestamp="2022-01-01T00:00:00Z" lat="4" lon="4"/>
        </osm>"#;
        let node2 = r#"<osm>
          <node id="2" version="1" changeset="1" timestamp="2020-01-01T00:00:00Z" lat="2" lon="2"/>
          <node id="2" version="2" changeset="5" timestamp="2021-01-01T00:00:01Z" lat="3" lon="3"/>
          <node id="2" version="3" changeset="8" timestamp="2022-01-01T00:00:00Z" lat="4" lon="4"/>
        </osm>"#;
        let client = FakeClient::new(vec![ok(200, latest), ok(200, node2)]);
        let shape =
            fetch_way_shape(&client, "https://x", &history, 2, &AtomicBool::new(false)).unwrap();
        let at = |d: f64| LatLon::new(d, d);
        assert_eq!(shape.before, vec![at(1.0), at(2.0)]);
        assert_eq!(shape.after, vec![at(1.0), at(3.0)]);
    }
}
