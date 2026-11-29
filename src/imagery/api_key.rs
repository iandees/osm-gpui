//! Imagery API keys, fetched from a key server the way JOSM does it.
//!
//! The Editor Layer Index leaves a `{apikey}` placeholder in the URL of every
//! imagery source that needs a provider key (Mapbox, Thunderforest, ...). The
//! keys are registered to the OSM editor community rather than to this app, so
//! they are not shipped in the binary. Instead, when the index loads, each
//! distinct imagery id that needs a key is looked up with
//! `GET <site><imagery id>`; a `200` response whose body is the key as plain
//! text fills the placeholder. This is JOSM's `apikey.sites` protocol
//! (`ApiKeyProvider`), so a server written for one works for the other.
//!
//! Sites are tried in order; the first `200` wins. An entry whose key cannot be
//! fetched is dropped from the menu rather than offered as a layer that would
//! 401 on every tile.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use super::ImageryEntry;
use crate::http::{self, HttpClient, HttpRequest};

/// Key server used unless `OSM_GPUI_APIKEY_SITES` overrides it.
pub const DEFAULT_SITE: &str = "https://editorapikey.mapki.com/";

/// Environment variable holding a comma-separated list of key-server base URLs,
/// replacing the default (for development against a local worker).
pub const SITES_ENV: &str = "OSM_GPUI_APIKEY_SITES";

/// The placeholder ELI puts where a key goes.
pub const PLACEHOLDER: &str = "{apikey}";

/// Key lookups should not hold up the Imagery menu for long.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(10);

/// Longest key accepted; real ones are well under 300 characters.
const MAX_KEY_LEN: usize = 512;

/// Does this URL template still need a key filled in?
pub fn needs_key(url_template: &str) -> bool {
    url_template.contains(PLACEHOLDER)
}

/// The key-server base URLs to ask, in order.
pub fn configured_sites() -> Vec<String> {
    parse_sites(std::env::var(SITES_ENV).ok().as_deref())
}

fn parse_sites(env_value: Option<&str>) -> Vec<String> {
    let sites: Vec<String> = env_value
        .into_iter()
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    if sites.is_empty() {
        vec![DEFAULT_SITE.to_string()]
    } else {
        sites
    }
}

/// Is `key` safe to splice into a URL? Keys are tokens (letters, digits and
/// `. _ ~ -`); anything else is a malformed or hostile response, not a key.
fn is_valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_KEY_LEN
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '~' | '-'))
}

/// Ask each site in turn for the key of imagery `id`. `None` when no site has
/// a usable one.
pub fn retrieve(client: &dyn HttpClient, sites: &[String], id: &str) -> Option<String> {
    for site in sites {
        let base = if site.ends_with('/') {
            site.clone()
        } else {
            format!("{site}/")
        };
        let mut req = HttpRequest::get(format!("{base}{}", encode_path_segment(id)))
            .header("Accept", "text/plain");
        req.timeout = LOOKUP_TIMEOUT;
        match http::fetch_with_retries(client, &req, &http::RetryPolicy::standard()) {
            Ok(resp) => match resp.into_string() {
                Ok(body) if is_valid_key(body.trim()) => return Some(body.trim().to_string()),
                Ok(_) => eprintln!("imagery: key server {site} sent an unusable key for {id}"),
                Err(e) => eprintln!("imagery: key server {site} sent a bad body for {id}: {e}"),
            },
            Err(e) => eprintln!("imagery: no key for {id} from {site}: {e}"),
        }
    }
    None
}

/// Percent-encode everything but unreserved characters; ELI ids are plain
/// words, but the id is still data from a downloaded file.
fn encode_path_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Fill the `{apikey}` placeholder of every entry that has one, looking each
/// distinct id up once (concurrently). Entries whose key cannot be fetched are
/// removed. Entries without a placeholder pass through untouched.
pub fn resolve_entries(
    client: &dyn HttpClient,
    sites: &[String],
    entries: Vec<ImageryEntry>,
) -> Vec<ImageryEntry> {
    let ids: HashSet<&str> = entries
        .iter()
        .filter(|e| needs_key(&e.url_template))
        .map(|e| e.id.as_str())
        .collect();
    if ids.is_empty() {
        return entries;
    }

    let keys: HashMap<String, Option<String>> = std::thread::scope(|scope| {
        let handles: Vec<_> = ids
            .iter()
            .map(|id| {
                let id = id.to_string();
                scope.spawn(move || {
                    let key = retrieve(client, sites, &id);
                    (id, key)
                })
            })
            .collect();
        handles.into_iter().filter_map(|h| h.join().ok()).collect()
    });

    entries
        .into_iter()
        .filter_map(|mut e| {
            if !needs_key(&e.url_template) {
                return Some(e);
            }
            let key = keys.get(&e.id)?.as_deref()?;
            e.url_template = e.url_template.replace(PLACEHOLDER, key);
            Some(e)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::fake::{ok, status_err, transport_err, FakeClient};

    fn entry(id: &str, url: &str) -> ImageryEntry {
        ImageryEntry {
            id: id.into(),
            name: id.into(),
            url_template: url.into(),
            min_zoom: None,
            max_zoom: None,
            bbox: None,
            polygon: None,
            best: false,
            country_code: None,
            icon_url: None,
            attribution: None,
        }
    }

    fn sites(s: &[&str]) -> Vec<String> {
        s.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn default_site_is_used_unless_the_env_value_names_sites() {
        assert_eq!(parse_sites(None), vec![DEFAULT_SITE.to_string()]);
        assert_eq!(parse_sites(Some(" , ")), vec![DEFAULT_SITE.to_string()]);
        assert_eq!(
            parse_sites(Some("http://localhost:8787, https://b.example/")),
            vec!["http://localhost:8787", "https://b.example/"]
        );
    }

    #[test]
    fn retrieve_requests_site_slash_id_and_trims_the_body() {
        let client = FakeClient::new(vec![ok(200, "pk.abc-DEF_1\n")]);
        let key = retrieve(&client, &sites(&["https://k.example"]), "Mapbox");
        assert_eq!(key.as_deref(), Some("pk.abc-DEF_1"));
        let reqs = client.requests.lock().unwrap();
        assert_eq!(reqs[0].url, "https://k.example/Mapbox");
    }

    #[test]
    fn retrieve_falls_through_to_the_next_site_on_failure() {
        let client = FakeClient::new(vec![status_err(403, "no"), ok(200, "goodkey")]);
        let key = retrieve(&client, &sites(&["https://a/", "https://b/"]), "tf-cycle");
        assert_eq!(key.as_deref(), Some("goodkey"));
        assert_eq!(client.request_count(), 2);
    }

    #[test]
    fn retrieve_rejects_bodies_that_are_not_tokens() {
        for body in ["", "  ", "has space", "a&b=c", "<html>", "k/../x"] {
            let client = FakeClient::new(vec![ok(200, body)]);
            assert_eq!(
                retrieve(&client, &sites(&["https://a/"]), "Mapbox"),
                None,
                "{body:?}"
            );
        }
    }

    #[test]
    fn retrieve_percent_encodes_the_id() {
        let client = FakeClient::new(vec![ok(200, "k")]);
        retrieve(&client, &sites(&["https://a/"]), "we ird/id");
        assert_eq!(
            client.requests.lock().unwrap()[0].url,
            "https://a/we%20ird%2Fid"
        );
    }

    #[test]
    fn transport_failures_are_retried_then_give_up() {
        let client = FakeClient::new(vec![
            transport_err("x"),
            transport_err("x"),
            transport_err("x"),
        ]);
        assert_eq!(retrieve(&client, &sites(&["https://a/"]), "Mapbox"), None);
    }

    #[test]
    fn resolve_fills_placeholders_and_drops_entries_without_a_key() {
        // Only ids needing a key hit the network: Mapbox succeeds, tf-cycle 404s.
        // (Scripted responses are consumed in request order, so key the two
        // lookups by running them against one single-id site each.)
        let entries = vec![
            entry("plain", "https://t/{z}/{x}/{y}.png"),
            entry("Mapbox", "https://m/{z}/{x}/{y}?access_token={apikey}"),
        ];
        let client = FakeClient::new(vec![ok(200, "pk.live")]);
        let out = resolve_entries(&client, &sites(&["https://k/"]), entries);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].url_template, "https://t/{z}/{x}/{y}.png");
        assert_eq!(
            out[1].url_template,
            "https://m/{z}/{x}/{y}?access_token=pk.live"
        );
        assert_eq!(client.request_count(), 1);

        let entries = vec![
            entry("plain", "https://t/{z}/{x}/{y}.png"),
            entry("tf-cycle", "https://t/{z}.png?apikey={apikey}"),
        ];
        let client = FakeClient::new(vec![status_err(404, "")]);
        let out = resolve_entries(&client, &sites(&["https://k/"]), entries);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].id, "plain");
    }

    #[test]
    fn resolve_looks_each_id_up_once() {
        let entries = vec![
            entry("Mapbox", "https://a/{apikey}"),
            entry("Mapbox", "https://b/{apikey}"),
        ];
        let client = FakeClient::new(vec![ok(200, "k1")]);
        let out = resolve_entries(&client, &sites(&["https://k/"]), entries);
        assert_eq!(client.request_count(), 1);
        assert_eq!(out[0].url_template, "https://a/k1");
        assert_eq!(out[1].url_template, "https://b/k1");
    }

    #[test]
    fn resolve_makes_no_requests_when_nothing_needs_a_key() {
        let client = FakeClient::new(vec![]);
        let out = resolve_entries(
            &client,
            &sites(&["https://k/"]),
            vec![entry("plain", "https://t/{z}/{x}/{y}.png")],
        );
        assert_eq!(out.len(), 1);
    }
}
