use crate::capabilities;
use crate::coordinates::GeoBounds;
use crate::ids::{NodeId, RelationId, WayId};
use std::time::Instant;

use crate::http::{
    fetch_with_retries_progress, HttpClient, HttpError, HttpFailure, HttpRequest, RetryPolicy,
};
use crate::osm::{OsmData, OsmParseError, OsmParser};
use crate::selection::FeatureKind;
use crate::tr;
use crate::transfer::{Throttle, TransferHandle, TransferPhase, REPORT_INTERVAL};

#[derive(Debug)]
pub enum OsmApiError {
    AreaTooLarge {
        area_sq_deg: f64,
    },
    Http {
        status: u16,
        body: String,
    },
    Network(String),
    Parse(OsmParseError),
    /// The user cancelled the download.
    Cancelled,
}

impl std::fmt::Display for OsmApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OsmApiError::Cancelled => write!(f, "{}", tr!("transfer.download.cancelled")),
            OsmApiError::AreaTooLarge { .. } => write!(f, "{}", tr!("error.api.area_too_large")),
            OsmApiError::Http { status: 400, .. } => {
                write!(f, "{}", tr!("error.api.rejected"))
            }
            OsmApiError::Http { status: 509, .. } => {
                write!(f, "{}", tr!("error.api.rate_limited"))
            }
            OsmApiError::Http { status: 403, .. } => {
                write!(f, "{}", tr!("error.api.forbidden"))
            }
            OsmApiError::Http { status, body } => {
                let first_line = body.lines().next().unwrap_or("");
                write!(
                    f,
                    "{}",
                    tr!("error.api.http", status = status, detail = first_line)
                )
            }
            OsmApiError::Network(msg) => write!(f, "{}", tr!("error.network", detail = msg)),
            OsmApiError::Parse(e) => write!(f, "{}", tr!("error.api.parse", detail = e)),
        }
    }
}

impl From<HttpError> for OsmApiError {
    fn from(e: HttpError) -> Self {
        match HttpFailure::from(e) {
            HttpFailure::Status { status, body } => OsmApiError::Http { status, body },
            HttpFailure::Transport(msg) => OsmApiError::Network(msg),
            HttpFailure::Cancelled => OsmApiError::Cancelled,
        }
    }
}

/// Refuse `bounds` if the server at `base_url` would (its advertised maximum
/// area, or the public server's 0.25 sq. degrees until that is known).
pub fn check_area(bounds: &GeoBounds, base_url: &str) -> Result<(), OsmApiError> {
    if capabilities::allows_download(base_url, bounds) {
        Ok(())
    } else {
        Err(OsmApiError::AreaTooLarge {
            area_sq_deg: capabilities::Capabilities::bbox_area(bounds),
        })
    }
}

pub(crate) fn build_url(base_url: &str, bounds: &GeoBounds) -> String {
    format!(
        "{}/api/0.6/map?bbox={:.7},{:.7},{:.7},{:.7}",
        base_url.trim_end_matches('/'),
        bounds.min_lon,
        bounds.min_lat,
        bounds.max_lon,
        bounds.max_lat
    )
}

/// Synchronous fetch — call from a worker thread, not the UI thread. `token`, if
/// present, is sent as an OAuth2 bearer token so the request is attributed to a
/// logged-in user.
pub fn fetch_bbox_with(
    client: &dyn HttpClient,
    bounds: GeoBounds,
    base_url: &str,
    token: Option<&str>,
) -> Result<OsmData, OsmApiError> {
    check_area(&bounds, base_url)?;

    let url = build_url(base_url, &bounds);
    let body = fetch_map_body(client, &url, token, None)?;

    parse_download(&body, &bounds)
}

/// Parse a `/map` response. The API's response carries a `<bounds>` element;
/// if one is missing, the area we asked for is what was downloaded.
fn parse_download(body: &str, requested: &GeoBounds) -> Result<OsmData, OsmApiError> {
    let mut data = OsmParser::parse_str(body).map_err(OsmApiError::Parse)?;
    if data.bounds.is_empty() {
        data.bounds.push(crate::osm::OsmBounds {
            min_lat: requested.min_lat,
            max_lat: requested.max_lat,
            min_lon: requested.min_lon,
            max_lon: requested.max_lon,
        });
    }
    Ok(data)
}

/// `fetch_bbox_with` that reports its progress through `progress` (phase, bytes
/// received, `Content-Length` when sent) and stops early, with
/// `OsmApiError::Cancelled`, once `progress.is_cancelled()`.
pub fn fetch_bbox_tracked_with(
    client: &dyn HttpClient,
    bounds: GeoBounds,
    base_url: &str,
    token: Option<&str>,
    progress: &TransferHandle,
) -> Result<OsmData, OsmApiError> {
    check_area(&bounds, base_url)?;

    let url = build_url(base_url, &bounds);
    let body = fetch_map_body(client, &url, token, Some(progress))?;

    if progress.is_cancelled() {
        return Err(OsmApiError::Cancelled);
    }
    progress.set_phase(TransferPhase::Reading);
    parse_download(&body, &bounds)
}

/// `GET url` with a small bounded retry on transport errors and retryable HTTP
/// status codes (see `crate::is_retryable_status`). Other 4xx responses are
/// returned immediately since retrying won't help. With `progress`, the body
/// is read in chunks and counted as it arrives.
fn fetch_map_body(
    client: &dyn HttpClient,
    url: &str,
    token: Option<&str>,
    progress: Option<&TransferHandle>,
) -> Result<String, OsmApiError> {
    let mut req = HttpRequest::get(url);
    if let Some(token) = token {
        req = req.bearer(token);
    }

    let mut throttle = Throttle::new(REPORT_INTERVAL);
    let result = fetch_with_retries_progress(
        client,
        &req,
        &RetryPolicy::standard(),
        &mut |bytes, total| match progress {
            None => true,
            Some(p) => {
                if p.is_cancelled() {
                    return false;
                }
                if throttle.ready(Instant::now()) {
                    p.set_phase(TransferPhase::Downloading);
                    p.set_bytes(bytes, total);
                }
                true
            }
        },
    );
    let resp = result?;

    if let Some(p) = progress {
        // The throttle may have swallowed the last few reports.
        p.set_phase(TransferPhase::Downloading);
        p.set_bytes(resp.body.len() as u64, None);
    }

    resp.into_string()
        .map_err(|e| OsmApiError::Network(e.to_string()))
}

/// `GET url` (an address of the OSM API), with retries and the token if
/// there is one. Synchronous: call from a worker thread.
pub fn fetch_api_body(
    client: &dyn HttpClient,
    url: &str,
    token: Option<&str>,
) -> Result<String, OsmApiError> {
    fetch_map_body(client, url, token, None)
}

/// One object as the server has it right now.
#[derive(Debug, Clone, PartialEq)]
pub enum ServerElement {
    /// The object (for a way fetched in full, with its nodes).
    Present(OsmData),
    /// The server answered 410: the object has been deleted.
    Gone,
}

impl ServerElement {
    /// The current server version of `(kind, id)`; `None` for a deleted or
    /// absent object.
    pub fn version(&self, kind: FeatureKind, id: i64) -> Option<i32> {
        let ServerElement::Present(data) = self else {
            return None;
        };
        match kind {
            FeatureKind::Node => data.nodes.get(&NodeId(id)).map(|n| n.version),
            FeatureKind::Way => data.ways.get(&WayId(id)).map(|w| w.version),
            FeatureKind::Relation => data
                .relations
                .iter()
                .find(|r| r.id == RelationId(id))
                .map(|r| r.version),
        }
    }
}

pub(crate) fn element_url(base_url: &str, kind: FeatureKind, id: i64, full: bool) -> String {
    let noun = match kind {
        FeatureKind::Node => "node",
        FeatureKind::Way => "way",
        FeatureKind::Relation => "relation",
    };
    format!(
        "{}/api/0.6/{}/{}{}",
        base_url.trim_end_matches('/'),
        noun,
        id,
        // A way's nodes come along with `/full`; a relation is wanted alone.
        if full && kind == FeatureKind::Way {
            "/full"
        } else {
            ""
        }
    )
}

/// `GET /api/0.6/[node|way|relation]/#id` (a way with `/full` when `full`),
/// for resolving an upload conflict. Synchronous — call from a worker thread.
pub fn fetch_element_with(
    client: &dyn HttpClient,
    base_url: &str,
    token: Option<&str>,
    kind: FeatureKind,
    id: i64,
    full: bool,
) -> Result<ServerElement, OsmApiError> {
    let url = element_url(base_url, kind, id, full);
    match fetch_map_body(client, &url, token, None) {
        Ok(body) => OsmParser::parse_str(&body)
            .map(ServerElement::Present)
            .map_err(OsmApiError::Parse),
        Err(OsmApiError::Http { status: 410, .. }) => Ok(ServerElement::Gone),
        Err(e) => Err(e),
    }
}

pub(crate) fn relation_full_url(base_url: &str, id: i64) -> String {
    format!(
        "{}/api/0.6/relation/{}/full",
        base_url.trim_end_matches('/'),
        id
    )
}

/// `GET /api/0.6/relation/#id/full`: the relation with its member nodes and
/// ways, and those ways' nodes. Synchronous: call from a worker thread.
pub fn fetch_relation_full_with(
    client: &dyn HttpClient,
    base_url: &str,
    token: Option<&str>,
    id: i64,
) -> Result<OsmData, OsmApiError> {
    let body = fetch_map_body(client, &relation_full_url(base_url, id), token, None)?;
    OsmParser::parse_str(&body).map_err(OsmApiError::Parse)
}

/// How many objects one multi-fetch asks for; the API allows 725, and this
/// keeps the URL short.
const MULTI_FETCH_CHUNK: usize = 100;

fn revert_parse_error(e: crate::changeset_revert::ParseError) -> OsmApiError {
    OsmApiError::Parse(OsmParseError::ParseError(e.0))
}

pub(crate) fn changeset_download_url(base_url: &str, changeset: i64) -> String {
    format!(
        "{}/api/0.6/changeset/{}/download",
        base_url.trim_end_matches('/'),
        changeset
    )
}

/// `GET /api/0.6/changeset/#id/download`: every object version the changeset
/// wrote, with the osmChange section it was in. Synchronous — call from a
/// worker thread.
pub fn fetch_changeset_with(
    client: &dyn HttpClient,
    base_url: &str,
    token: Option<&str>,
    changeset: i64,
) -> Result<
    Vec<(
        Option<crate::changeset_revert::Section>,
        crate::changeset_revert::Entry,
    )>,
    OsmApiError,
> {
    let body = fetch_map_body(
        client,
        &changeset_download_url(base_url, changeset),
        token,
        None,
    )?;
    crate::changeset_revert::parse_entries(&body).map_err(revert_parse_error)
}

/// `(id, version)` as the multi-fetch query names it: `id` for the current
/// version, `idvN` for version N.
pub(crate) fn multi_fetch_url(
    base_url: &str,
    kind: FeatureKind,
    refs: &[(i64, Option<i32>)],
) -> String {
    let noun = match kind {
        FeatureKind::Node => "nodes",
        FeatureKind::Way => "ways",
        FeatureKind::Relation => "relations",
    };
    let list: Vec<String> = refs
        .iter()
        .map(|&(id, version)| match version {
            Some(v) => format!("{id}v{v}"),
            None => id.to_string(),
        })
        .collect();
    format!(
        "{}/api/0.6/{}?{}={}",
        base_url.trim_end_matches('/'),
        noun,
        noun,
        list.join(",")
    )
}

/// `GET /api/0.6/[nodes|ways|relations]?...`: the named objects, at the
/// version given or (`None`) as they are now. Deleted objects come back as
/// entries without content. Synchronous — call from a worker thread.
pub fn fetch_objects_with(
    client: &dyn HttpClient,
    base_url: &str,
    token: Option<&str>,
    kind: FeatureKind,
    refs: &[(i64, Option<i32>)],
) -> Result<Vec<crate::changeset_revert::Entry>, OsmApiError> {
    let mut out = Vec::new();
    for chunk in refs.chunks(MULTI_FETCH_CHUNK) {
        let body = fetch_map_body(client, &multi_fetch_url(base_url, kind, chunk), token, None)?;
        out.extend(
            crate::changeset_revert::parse_entries(&body)
                .map_err(revert_parse_error)?
                .into_iter()
                .map(|(_, entry)| entry),
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::fake::{ok, status_err, FakeClient};

    #[test]
    fn revert_urls_name_the_changeset_and_versions() {
        assert_eq!(
            changeset_download_url("https://osm.test/", 77),
            "https://osm.test/api/0.6/changeset/77/download"
        );
        assert_eq!(
            multi_fetch_url(
                "https://osm.test",
                FeatureKind::Way,
                &[(1, Some(2)), (3, None)]
            ),
            "https://osm.test/api/0.6/ways?ways=1v2,3"
        );
    }

    #[test]
    fn http_failures_map_to_api_errors() {
        assert!(matches!(
            OsmApiError::from(HttpError::Status {
                status: 509,
                body: b"slow".to_vec()
            }),
            OsmApiError::Http { status: 509, body } if body == "slow"
        ));
        assert!(matches!(
            OsmApiError::from(HttpError::Transport("dns".into())),
            OsmApiError::Network(m) if m == "dns"
        ));
        assert!(matches!(
            OsmApiError::from(HttpError::Cancelled),
            OsmApiError::Cancelled
        ));
    }

    #[test]
    fn area_check_rejects_large_bbox() {
        let b = GeoBounds::new(40.0, 41.0, -75.0, -74.0);
        assert!(matches!(
            check_area(&b, "https://api.openstreetmap.org"),
            Err(OsmApiError::AreaTooLarge { .. })
        ));
    }

    #[test]
    fn area_check_accepts_small_bbox() {
        let b = GeoBounds::new(40.70, 40.75, -74.02, -73.98);
        assert!(check_area(&b, "https://api.openstreetmap.org").is_ok());
    }

    #[test]
    fn area_check_accepts_exact_limit() {
        let b = GeoBounds::new(40.0, 40.5, -74.0, -73.5);
        assert!(check_area(&b, "https://api.openstreetmap.org").is_ok());
    }

    #[test]
    fn url_is_min_lon_min_lat_max_lon_max_lat() {
        let b = GeoBounds::new(40.70, 40.75, -74.02, -73.98);
        let url = build_url("https://api.openstreetmap.org", &b);
        assert_eq!(
            url,
            "https://api.openstreetmap.org/api/0.6/map?bbox=-74.0200000,40.7000000,-73.9800000,40.7500000"
        );
    }

    #[test]
    fn url_trims_trailing_slash_from_base() {
        let b = GeoBounds::new(40.70, 40.75, -74.02, -73.98);
        let url = build_url("https://api.openstreetmap.org/", &b);
        assert_eq!(
            url,
            "https://api.openstreetmap.org/api/0.6/map?bbox=-74.0200000,40.7000000,-73.9800000,40.7500000"
        );
    }

    #[test]
    fn element_urls_ask_for_a_ways_nodes_only_when_wanted() {
        let base = "https://osm.test/";
        assert_eq!(
            element_url(base, FeatureKind::Node, 1, true),
            "https://osm.test/api/0.6/node/1"
        );
        assert_eq!(
            element_url(base, FeatureKind::Way, 2, false),
            "https://osm.test/api/0.6/way/2"
        );
        assert_eq!(
            element_url(base, FeatureKind::Way, 2, true),
            "https://osm.test/api/0.6/way/2/full"
        );
        assert_eq!(
            element_url(base, FeatureKind::Relation, 3, true),
            "https://osm.test/api/0.6/relation/3"
        );
    }

    #[test]
    fn fetch_relation_full_reads_the_relation_and_its_members() {
        let body = r#"<osm version="0.6"><node id="1" version="1" lat="1.5" lon="2.5"/><node id="2" version="1" lat="1.6" lon="2.6"/><way id="9" version="1"><nd ref="1"/><nd ref="2"/></way><relation id="5" version="1"><member type="way" ref="9" role="outer"/></relation></osm>"#;
        let client = FakeClient::new(vec![ok(200, body)]);
        let data = fetch_relation_full_with(&client, "https://osm.test/", None, 5).unwrap();
        assert_eq!(
            (data.nodes.len(), data.ways.len(), data.relations.len()),
            (2, 1, 1)
        );
        assert_eq!(
            client.requests.lock().unwrap()[0].url,
            "https://osm.test/api/0.6/relation/5/full"
        );
    }

    #[test]
    fn fetch_element_reads_the_current_version() {
        let body = r#"<osm version="0.6"><node id="12345" visible="true" version="4" lat="1.5" lon="2.5"><tag k="a" v="b"/></node></osm>"#;
        let client = FakeClient::new(vec![ok(200, body)]);
        let server = fetch_element_with(
            &client,
            "https://osm.test",
            None,
            FeatureKind::Node,
            12345,
            false,
        )
        .unwrap();
        assert_eq!(server.version(FeatureKind::Node, 12345), Some(4));
        assert_eq!(server.version(FeatureKind::Node, 1), None);
        assert_eq!(
            client.requests.lock().unwrap()[0].url,
            "https://osm.test/api/0.6/node/12345"
        );
    }

    #[test]
    fn fetch_element_reports_a_deleted_object_as_gone() {
        let client = FakeClient::new(vec![status_err(410, "")]);
        let server =
            fetch_element_with(&client, "https://osm.test", None, FeatureKind::Way, 5, true)
                .unwrap();
        assert_eq!(server, ServerElement::Gone);
        assert_eq!(server.version(FeatureKind::Way, 5), None);
        assert_eq!(client.request_count(), 1, "410 is not retried");
    }

    #[test]
    fn fetch_element_passes_other_errors_through() {
        let client = FakeClient::new(vec![status_err(404, "")]);
        let err = fetch_element_with(
            &client,
            "https://osm.test",
            None,
            FeatureKind::Node,
            5,
            false,
        )
        .unwrap_err();
        assert!(matches!(err, OsmApiError::Http { status: 404, .. }));
    }

    #[test]
    fn display_area_too_large_is_user_readable() {
        let e = OsmApiError::AreaTooLarge { area_sq_deg: 1.0 };
        assert_eq!(
            e.to_string(),
            "Area too large for OSM API (zoom in and try again)"
        );
    }

    #[test]
    fn display_http_400_mentions_smaller_area() {
        let e = OsmApiError::Http {
            status: 400,
            body: "too many nodes".into(),
        };
        assert_eq!(
            e.to_string(),
            "OSM API rejected request (400) — try a smaller area"
        );
    }

    #[test]
    fn display_http_509_mentions_rate_limit() {
        let e = OsmApiError::Http {
            status: 509,
            body: String::new(),
        };
        assert_eq!(
            e.to_string(),
            "OSM API rate-limited (509) — try again later"
        );
    }

    #[test]
    fn display_http_other_uses_first_body_line() {
        let e = OsmApiError::Http {
            status: 503,
            body: "Service down\nretry later".into(),
        };
        assert_eq!(e.to_string(), "OSM API error 503: Service down");
    }

    const MINIMAL_OSM_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6">
  <node id="1" lat="40.0" lon="-74.0"/>
</osm>"#;

    #[test]
    fn fetch_bbox_with_happy_path_parses_body() {
        let client = FakeClient::new(vec![ok(200, MINIMAL_OSM_XML)]);
        let bounds = GeoBounds::new(40.70, 40.75, -74.02, -73.98);
        let data = fetch_bbox_with(&client, bounds, "https://api.openstreetmap.org", None).unwrap();
        assert!(data.nodes.contains_key(&NodeId(1)));
    }

    #[test]
    fn fetch_bbox_with_falls_back_to_the_requested_bbox() {
        let client = FakeClient::new(vec![ok(200, MINIMAL_OSM_XML)]);
        let bounds = GeoBounds::new(40.70, 40.75, -74.02, -73.98);
        let data = fetch_bbox_with(&client, bounds, "https://api.openstreetmap.org", None).unwrap();
        assert_eq!(data.bounds.len(), 1);
        assert_eq!(data.bounds[0].min_lat, 40.70);
        assert_eq!(data.bounds[0].max_lat, 40.75);
        assert_eq!(data.bounds[0].min_lon, -74.02);
        assert_eq!(data.bounds[0].max_lon, -73.98);
    }

    #[test]
    fn fetch_bbox_with_prefers_the_response_bounds() {
        let body = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6">
  <bounds minlat="40.71" minlon="-74.01" maxlat="40.74" maxlon="-73.99"/>
  <node id="1" lat="40.72" lon="-74.0"/>
</osm>"#;
        let client = FakeClient::new(vec![ok(200, body)]);
        let bounds = GeoBounds::new(40.70, 40.75, -74.02, -73.98);
        let data = fetch_bbox_with(&client, bounds, "https://api.openstreetmap.org", None).unwrap();
        assert_eq!(data.bounds.len(), 1);
        assert_eq!(data.bounds[0].min_lat, 40.71);
    }

    #[test]
    fn tracked_fetch_falls_back_to_the_requested_bbox() {
        use crate::transfer::{TransferKind, TransferPhase};
        let client = FakeClient::new(vec![ok(200, MINIMAL_OSM_XML)]);
        let bounds = GeoBounds::new(40.70, 40.75, -74.02, -73.98);
        let handle = TransferHandle::new(TransferKind::Download, TransferPhase::Requesting);
        let data = fetch_bbox_tracked_with(
            &client,
            bounds,
            "https://api.openstreetmap.org",
            None,
            &handle,
        )
        .unwrap();
        assert_eq!(data.bounds.len(), 1);
        assert_eq!(data.bounds[0].min_lat, 40.70);
        assert_eq!(data.bounds[0].max_lon, -73.98);
    }

    #[test]
    fn tracked_fetch_prefers_the_response_bounds() {
        use crate::transfer::{TransferKind, TransferPhase};
        let body = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6">
  <bounds minlat="40.71" minlon="-74.01" maxlat="40.74" maxlon="-73.99"/>
  <node id="1" lat="40.72" lon="-74.0"/>
</osm>"#;
        let client = FakeClient::new(vec![ok(200, body)]);
        let bounds = GeoBounds::new(40.70, 40.75, -74.02, -73.98);
        let handle = TransferHandle::new(TransferKind::Download, TransferPhase::Requesting);
        let data = fetch_bbox_tracked_with(
            &client,
            bounds,
            "https://api.openstreetmap.org",
            None,
            &handle,
        )
        .unwrap();
        assert_eq!(data.bounds.len(), 1);
        assert_eq!(data.bounds[0].min_lat, 40.71);
    }

    #[test]
    fn tracked_fetch_reports_bytes_then_reading() {
        use crate::transfer::{TransferKind, TransferPhase};
        let client = FakeClient::new(vec![ok(200, MINIMAL_OSM_XML)]);
        let bounds = GeoBounds::new(40.70, 40.75, -74.02, -73.98);
        let handle = TransferHandle::new(TransferKind::Download, TransferPhase::Requesting);
        let data = fetch_bbox_tracked_with(
            &client,
            bounds,
            "https://api.openstreetmap.org",
            None,
            &handle,
        )
        .unwrap();
        assert!(data.nodes.contains_key(&NodeId(1)));
        let snap = handle.snapshot();
        assert_eq!(snap.phase, TransferPhase::Reading);
        assert_eq!(snap.bytes, MINIMAL_OSM_XML.len() as u64);
    }

    #[test]
    fn cancelled_tracked_fetch_stops_without_retrying() {
        use crate::transfer::{TransferKind, TransferPhase};
        let client = FakeClient::new(vec![ok(200, MINIMAL_OSM_XML), ok(200, MINIMAL_OSM_XML)]);
        let bounds = GeoBounds::new(40.70, 40.75, -74.02, -73.98);
        let handle = TransferHandle::new(TransferKind::Download, TransferPhase::Requesting);
        handle.cancel();
        let err = fetch_bbox_tracked_with(
            &client,
            bounds,
            "https://api.openstreetmap.org",
            None,
            &handle,
        )
        .unwrap_err();
        assert!(matches!(err, OsmApiError::Cancelled));
        assert_eq!(client.request_count(), 1);
        assert_eq!(err.to_string(), "Download cancelled");
    }

    #[test]
    fn fetch_bbox_with_maps_http_error() {
        let client = FakeClient::new(vec![
            status_err(509, "rate limited"),
            status_err(509, "rate limited"),
            status_err(509, "rate limited"),
        ]);
        let bounds = GeoBounds::new(40.70, 40.75, -74.02, -73.98);
        let err =
            fetch_bbox_with(&client, bounds, "https://api.openstreetmap.org", None).unwrap_err();
        assert!(matches!(err, OsmApiError::Http { status: 509, .. }));
    }

    #[test]
    fn fetch_bbox_with_area_too_large_never_makes_a_request() {
        let client = FakeClient::new(vec![]);
        let bounds = GeoBounds::new(40.0, 41.0, -75.0, -74.0);
        let err =
            fetch_bbox_with(&client, bounds, "https://api.openstreetmap.org", None).unwrap_err();
        assert!(matches!(err, OsmApiError::AreaTooLarge { .. }));
    }

    #[test]
    fn fetch_bbox_with_sends_bearer_token() {
        let client = FakeClient::new(vec![ok(200, MINIMAL_OSM_XML)]);
        let bounds = GeoBounds::new(40.70, 40.75, -74.02, -73.98);
        fetch_bbox_with(
            &client,
            bounds,
            "https://api.openstreetmap.org",
            Some("tok123"),
        )
        .unwrap();
        let requests = client.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(requests[0]
            .headers
            .iter()
            .any(|(k, v)| k == "Authorization" && v == "Bearer tok123"));
    }
}
