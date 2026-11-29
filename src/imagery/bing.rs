//! Bing Maps aerial imagery, the way Microsoft asks OSM editors to use it.
//!
//! Bing is not a fixed XYZ URL. Microsoft's guidance (iD issue #9153) is to
//! call the Imagery Metadata API once per session with the `AerialOSM` imagery
//! set, then build every tile URL from the template that response carries. The
//! `AerialOSM` set is the endpoint Microsoft provides free of charge to OSM
//! editors, separate from its paid `Aerial` set.
//!
//! The metadata call needs a Bing Maps key, which comes from the key server
//! under [`BING_ID`] like the Mapbox and Azure Maps keys. [`bing_entry`] is
//! therefore an ordinary keyed entry whose "URL" is the metadata request;
//! after the key is filled in, [`resolve`] performs that request and replaces
//! the URL with the tile template. The key is only used for the metadata call:
//! the tile template Microsoft returns does not contain it.

use crate::http::{self, HttpClient, HttpRequest};

use super::{api_key, AttributionInfo, ImageryEntry};

/// Imagery id the key server is asked for to unlock [`bing_entry`].
pub const BING_ID: &str = "bing";

/// The metadata request, with the key still to be filled in.
const METADATA_URL: &str = "https://dev.virtualearth.net/REST/v1/Imagery/Metadata/AerialOSM\
    ?uriScheme=https&key={apikey}";

/// What a missing tile returns. `z` is a `200` with no body, which the tile
/// cache already treats as "no tile here" (as iD does); the default would be a
/// "no imagery" placeholder picture drawn as if it were a tile.
const MISSING_TILE_PARAM: &str = "n=z";

/// The deepest zoom Bing has imagery at, whatever its metadata advertises.
/// `AerialOSM` reports `zoomMax: 21` but answers every zoom 21 tile with an
/// empty body (checked over Chicago, London, Sydney, Nairobi and rural Kansas;
/// 20 is the deepest that ever has pictures). The layer asks one zoom deeper on
/// Hi-DPI displays whenever the source has tiles that deep, so advertising 21
/// made the whole layer go blank as soon as the map reached zoom 20.
const MAX_TILE_ZOOM: u32 = 20;

/// Language Bing's tile URLs may ask for through `{culture}`.
const CULTURE: &str = "en-US";

/// The Bing aerial imagery entry, before its key and tile template are known.
/// Its `url_template` is the metadata request; run it through
/// [`api_key::resolve_entries`] and then [`resolve`] before use.
pub fn bing_entry() -> ImageryEntry {
    ImageryEntry {
        id: BING_ID.to_string(),
        name: "Bing aerial imagery".to_string(),
        url_template: METADATA_URL.to_string(),
        min_zoom: Some(1),
        max_zoom: Some(MAX_TILE_ZOOM),
        bbox: None,
        polygon: None,
        best: false,
        country_code: None,
        icon_url: None,
        attribution: Some(AttributionInfo {
            text: "Imagery © Microsoft".to_string(),
            url: Some(
                "https://blog.openstreetmap.org/2010/11/30/microsoft-imagery-details".to_string(),
            ),
        }),
    }
}

/// What the metadata response tells us about the tiles.
#[derive(Debug, PartialEq)]
struct TileSource {
    /// A tile URL template using `{switch:...}` and `{quadkey}`.
    template: String,
    min_zoom: Option<u32>,
    max_zoom: Option<u32>,
}

/// Turn the key-filled Bing entry into one with a real tile template by asking
/// the metadata API. The entry is dropped when that fails, so a Bing layer that
/// would only show errors never reaches the menu. Other entries pass through.
pub fn resolve(client: &dyn HttpClient, entries: Vec<ImageryEntry>) -> Vec<ImageryEntry> {
    entries
        .into_iter()
        .filter_map(|mut e| {
            if e.id != BING_ID {
                return Some(e);
            }
            if api_key::needs_key(&e.url_template) {
                // No key reached us; nothing to ask Microsoft with.
                return None;
            }
            let source = fetch_tile_source(client, &e.url_template)?;
            e.url_template = source.template;
            e.min_zoom = source.min_zoom.or(e.min_zoom);
            // Microsoft may lower its maximum, never raise ours past the
            // depth that actually has imagery.
            e.max_zoom = Some(
                source
                    .max_zoom
                    .map_or(MAX_TILE_ZOOM, |z| z.min(MAX_TILE_ZOOM)),
            );
            Some(e)
        })
        .collect()
}

fn fetch_tile_source(client: &dyn HttpClient, metadata_url: &str) -> Option<TileSource> {
    let mut req = HttpRequest::get(metadata_url);
    req.timeout = std::time::Duration::from_secs(10);
    // Errors are reported by status only: a transport error's text can quote
    // the request URL, which carries the key.
    let resp = match http::fetch_with_retries(client, &req, &http::RetryPolicy::standard()) {
        Ok(resp) => resp,
        Err(http::HttpError::Status { status, .. }) => {
            eprintln!("imagery: Bing metadata request failed: HTTP {status}");
            return None;
        }
        Err(_) => {
            eprintln!("imagery: Bing metadata request failed");
            return None;
        }
    };
    let body = match resp.into_string() {
        Ok(body) => body,
        Err(_) => {
            eprintln!("imagery: Bing metadata response was not text");
            return None;
        }
    };
    match parse_metadata(&body) {
        Ok(source) => Some(source),
        Err(why) => {
            eprintln!("imagery: Bing metadata unusable: {why}");
            None
        }
    }
}

/// Read the tile template out of an Imagery Metadata response.
fn parse_metadata(body: &str) -> Result<TileSource, String> {
    let root: serde_json::Value = serde_json::from_str(body).map_err(|e| e.to_string())?;
    let resource = root
        .pointer("/resourceSets/0/resources/0")
        .ok_or("no imagery resource")?;
    let image_url = resource
        .get("imageUrl")
        .and_then(|v| v.as_str())
        .ok_or("no imageUrl")?;
    let subdomains: Vec<&str> = resource
        .get("imageUrlSubdomains")
        .and_then(|v| v.as_array())
        .ok_or("no imageUrlSubdomains")?
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    let template = build_template(image_url, &subdomains)?;
    let zoom = |name: &str| {
        resource
            .get(name)
            .and_then(|v| v.as_u64())
            .map(|n| n as u32)
    };
    Ok(TileSource {
        template,
        min_zoom: zoom("zoomMin"),
        max_zoom: zoom("zoomMax"),
    })
}

/// Turn Bing's `imageUrl` (`https://ecn.{subdomain}.tiles.virtualearth.net/
/// tiles/a{quadkey}.jpeg?g=...`) into one of our templates.
///
/// The response comes from Microsoft over https, but it decides which host
/// every later tile request goes to, so the template is only accepted when it
/// is https and its subdomains are plain labels.
fn build_template(image_url: &str, subdomains: &[&str]) -> Result<String, String> {
    if !image_url.starts_with("https://") {
        return Err("imageUrl is not https".into());
    }
    let label_ok = |s: &&str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric());
    if subdomains.is_empty() || !subdomains.iter().all(label_ok) {
        return Err("unexpected imageUrlSubdomains".into());
    }
    let mut template = image_url
        .replace(
            "{subdomain}",
            &format!("{{switch:{}}}", subdomains.join(",")),
        )
        .replace("{culture}", CULTURE);
    if !template.contains("{quadkey}") {
        return Err("imageUrl has no {quadkey}".into());
    }
    let has_missing_param = template
        .split_once('?')
        .is_some_and(|(_, q)| q.split('&').any(|p| p.starts_with("n=")));
    if !has_missing_param {
        template.push(if template.contains('?') { '&' } else { '?' });
        template.push_str(MISSING_TILE_PARAM);
    }
    Ok(template)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::fake::{ok, status_err, transport_err, FakeClient};

    /// A trimmed real response from the `AerialOSM` metadata endpoint.
    const METADATA: &str = r#"{
        "authenticationResultCode": "ValidCredentials",
        "statusCode": 200,
        "resourceSets": [{"resources": [{
            "imageUrl": "https://ecn.{subdomain}.tiles.virtualearth.net/tiles/a{quadkey}.jpeg?g=15661&pr=odbl",
            "imageUrlSubdomains": ["t0", "t1", "t2", "t3"],
            "zoomMin": 1,
            "zoomMax": 21
        }]}]
    }"#;

    fn keyed(url: &str) -> ImageryEntry {
        ImageryEntry {
            url_template: url.to_string(),
            ..bing_entry()
        }
    }

    fn other(id: &str) -> ImageryEntry {
        ImageryEntry {
            id: id.to_string(),
            url_template: "https://t/{z}/{x}/{y}.png".to_string(),
            ..bing_entry()
        }
    }

    #[test]
    fn the_entry_asks_the_osm_imagery_set_for_its_metadata_over_https() {
        let e = bing_entry();
        assert_eq!(e.id, BING_ID);
        assert!(api_key::needs_key(&e.url_template));
        assert!(e.url_template.contains("/Metadata/AerialOSM?"));
        assert!(e.url_template.contains("uriScheme=https"));
        assert!(e.attribution.is_some());
    }

    #[test]
    fn the_metadata_becomes_a_tile_template() {
        let source = parse_metadata(METADATA).unwrap();
        assert_eq!(
            source.template,
            "https://ecn.{switch:t0,t1,t2,t3}.tiles.virtualearth.net/tiles/a{quadkey}.jpeg\
             ?g=15661&pr=odbl&n=z"
        );
        assert_eq!((source.min_zoom, source.max_zoom), (Some(1), Some(21)));
    }

    #[test]
    fn the_template_makes_real_tile_urls() {
        let template = parse_metadata(METADATA).unwrap().template;
        let url =
            crate::tiles::url_from_template(&template, &crate::tiles::TileCoord::new(3, 5, 3));
        assert!(url.starts_with("https://ecn.t"), "{url}");
        assert!(
            url.contains(".tiles.virtualearth.net/tiles/a213.jpeg?g=15661"),
            "{url}"
        );
        assert!(!url.contains('{'), "{url}");
    }

    #[test]
    fn an_n_parameter_from_microsoft_is_left_alone() {
        let t = build_template("https://e.{subdomain}.x/a{quadkey}.jpeg?g=1&n=f", &["t0"]).unwrap();
        assert!(t.ends_with("?g=1&n=f"), "{t}");
        assert_eq!(t.matches("n=").count(), 1);
    }

    #[test]
    fn a_query_less_url_gets_the_parameter_after_a_question_mark() {
        let t = build_template("https://e.{subdomain}.x/a{quadkey}.jpeg", &["t0"]).unwrap();
        assert!(t.ends_with("a{quadkey}.jpeg?n=z"), "{t}");
    }

    #[test]
    fn culture_is_filled_in() {
        let t = build_template("https://e.x/a{quadkey}.jpeg?mkt={culture}", &["t0"]).unwrap();
        assert!(t.contains("mkt=en-US"), "{t}");
    }

    #[test]
    fn unsafe_or_incomplete_metadata_is_refused() {
        assert!(build_template("http://e.{subdomain}.x/a{quadkey}.jpeg", &["t0"]).is_err());
        assert!(build_template("https://e.{subdomain}.x/a.jpeg", &["t0"]).is_err());
        assert!(build_template("https://e.{subdomain}.x/a{quadkey}.jpeg", &[]).is_err());
        assert!(
            build_template("https://e.{subdomain}.x/a{quadkey}.jpeg", &["t0/../evil"]).is_err()
        );
        assert!(parse_metadata("not json").is_err());
        assert!(parse_metadata(r#"{"resourceSets": []}"#).is_err());
    }

    #[test]
    fn resolve_replaces_the_metadata_url_with_the_template_and_zoom_range() {
        let client = FakeClient::new(vec![ok(200, METADATA)]);
        let out = resolve(
            &client,
            vec![
                other("Mapbox"),
                keyed("https://dev.virtualearth.net/REST/v1/Imagery/Metadata/AerialOSM?uriScheme=https&key=K"),
            ],
        );
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].url_template, "https://t/{z}/{x}/{y}.png");
        assert!(out[1].url_template.contains("{quadkey}"));
        assert!(
            !out[1].url_template.contains("key="),
            "the key must not reach tile URLs"
        );
        // Microsoft advertises zoom 21, which has no imagery: capped at 20.
        assert_eq!((out[1].min_zoom, out[1].max_zoom), (Some(1), Some(20)));
        assert_eq!(client.request_count(), 1);
        assert!(client.requests.lock().unwrap()[0].url.ends_with("&key=K"));
    }

    #[test]
    fn microsoft_may_lower_the_max_zoom_but_not_raise_it_past_the_imagery() {
        let low = METADATA.replace("\"zoomMax\": 21", "\"zoomMax\": 18");
        let client = FakeClient::new(vec![ok(200, low)]);
        let out = resolve(&client, vec![keyed("https://m/?key=K")]);
        assert_eq!(out[0].max_zoom, Some(18));

        let none = METADATA.replace("\"zoomMax\": 21", "\"other\": 1");
        let client = FakeClient::new(vec![ok(200, none)]);
        let out = resolve(&client, vec![keyed("https://m/?key=K")]);
        assert_eq!(out[0].max_zoom, Some(MAX_TILE_ZOOM));
    }

    #[test]
    fn resolve_drops_bing_when_microsoft_refuses() {
        let client = FakeClient::new(vec![status_err(401, "InvalidCredentials")]);
        let out = resolve(&client, vec![other("Mapbox"), keyed("https://m/?key=K")]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].id, "Mapbox");

        let client = FakeClient::new(vec![
            transport_err("boom key=SECRET"),
            transport_err("boom"),
            transport_err("boom"),
        ]);
        assert!(resolve(&client, vec![keyed("https://m/?key=K")]).is_empty());

        let client = FakeClient::new(vec![ok(200, "{}")]);
        assert!(resolve(&client, vec![keyed("https://m/?key=K")]).is_empty());
    }

    #[test]
    fn resolve_never_calls_microsoft_without_a_key() {
        // The key server had no key, so the entry still holds the placeholder.
        let client = FakeClient::new(vec![]);
        assert!(resolve(&client, vec![bing_entry()]).is_empty());
        assert_eq!(client.request_count(), 0);
    }
}
