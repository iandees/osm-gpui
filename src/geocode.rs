//! Place search (geocoding) for the command palette, against a
//! Nominatim-compatible service.
//!
//! It is off unless the user turns it on (`AppSettings::place_search`),
//! because it sends what they type to that service. This module holds the
//! parts that can be tested without a window: the URL, parsing the answer,
//! and [`PlaceLookup`], the debounce / stale-answer / rate-limit / cache
//! bookkeeping the palette host drives.
//!
//! API: `GET {base}?q=TEXT&format=jsonv2&limit=N&viewbox=W,N,E,S`
//! (<https://nominatim.org/release-docs/latest/api/Search/>), answering
//! `[{"display_name": ..., "lat": "..", "lon": "..", "boundingbox":
//! ["minlat", "maxlat", "minlon", "maxlon"]}, ...]`. The viewbox only biases
//! the ranking toward the map view; places elsewhere are still found.

use crate::coordinates::GeoBounds;
use crate::http::{HttpClient, HttpError, HttpRequest};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// The public OpenStreetMap Nominatim instance.
pub const DEFAULT_URL: &str = "https://nominatim.openstreetmap.org/search";

/// How long typing must pause before a request goes out.
pub const DEBOUNCE: Duration = Duration::from_millis(600);
/// Nominatim's usage policy allows at most one request a second.
pub const MIN_INTERVAL: Duration = Duration::from_secs(1);
/// Queries shorter than this (in characters, trimmed) are never sent.
pub const MIN_QUERY_CHARS: usize = 3;
/// Longest text ever sent.
const MAX_QUERY_CHARS: usize = 120;
/// Results asked for.
pub const LIMIT: usize = 5;
const CACHE_CAPACITY: usize = 32;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);

/// One place the service found.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    /// The service's full name for it, e.g. "Pittsburgh, Allegheny County, …".
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    /// Its extent, when the service gave one.
    pub bounds: Option<GeoBounds>,
}

/// The text to send for `query`, or `None` when it should not be sent.
pub fn query_to_send(query: &str) -> Option<String> {
    let q = query.trim();
    if q.chars().count() < MIN_QUERY_CHARS {
        return None;
    }
    Some(q.chars().take(MAX_QUERY_CHARS).collect())
}

/// The search URL for `query` against `base`, biased toward `view`.
pub fn search_url(base: &str, query: &str, view: Option<GeoBounds>, lang: &str) -> String {
    use urlencoding::encode;
    let sep = if base.contains('?') { '&' } else { '?' };
    let mut url = format!("{base}{sep}q={}&format=jsonv2&limit={LIMIT}", encode(query));
    if let Some(v) = view {
        url.push_str(&format!(
            "&viewbox={:.5},{:.5},{:.5},{:.5}",
            v.min_lon, v.max_lat, v.max_lon, v.min_lat
        ));
    }
    if !lang.is_empty() {
        url.push_str(&format!("&accept-language={}", encode(lang)));
    }
    url
}

/// Parse a Nominatim answer; `None` if it is not the expected JSON. Entries
/// without a usable position are skipped.
pub fn parse_response(body: &str) -> Option<Vec<Place>> {
    let json: serde_json::Value = serde_json::from_str(body).ok()?;
    let items = json.as_array()?;
    let number = |v: Option<&serde_json::Value>| -> Option<f64> {
        let v = v?;
        v.as_f64().or_else(|| v.as_str()?.parse().ok())
    };
    Some(
        items
            .iter()
            .filter_map(|item| {
                let name = item.get("display_name")?.as_str()?.trim().to_string();
                let lat = number(item.get("lat"))?;
                let lon = number(item.get("lon"))?;
                if name.is_empty()
                    || !(-90.0..=90.0).contains(&lat)
                    || !(-180.0..=180.0).contains(&lon)
                {
                    return None;
                }
                let bounds = item
                    .get("boundingbox")
                    .and_then(|b| b.as_array())
                    .filter(|b| b.len() == 4)
                    .and_then(|b| {
                        Some(GeoBounds::new(
                            number(b.first())?,
                            number(b.get(1))?,
                            number(b.get(2))?,
                            number(b.get(3))?,
                        ))
                    })
                    .filter(|b| b.min_lat <= b.max_lat && b.min_lon <= b.max_lon);
                Some(Place {
                    name,
                    lat,
                    lon,
                    bounds,
                })
            })
            .collect(),
    )
}

#[derive(Debug)]
pub enum FetchError {
    Http(HttpError),
    BadResponse,
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FetchError::Http(e) => write!(f, "{e}"),
            FetchError::BadResponse => write!(f, "unexpected response"),
        }
    }
}

/// Run one search. Blocking: call it off the UI thread.
pub fn fetch(client: &dyn HttpClient, url: &str) -> Result<Vec<Place>, FetchError> {
    let mut req = HttpRequest::get(url).header("Accept", "application/json");
    req.timeout = REQUEST_TIMEOUT;
    let body = client
        .request(req)
        .map_err(FetchError::Http)?
        .into_string()
        .map_err(FetchError::Http)?;
    parse_response(&body).ok_or(FetchError::BadResponse)
}

/// A request [`PlaceLookup::poll`] says to send now.
#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    pub query: String,
    pub url: String,
    generation: u64,
}

/// What the palette host keeps between keystrokes: the query wanted and
/// when, so a request only goes out once typing pauses (and no more than
/// once per [`MIN_INTERVAL`]); a generation counter, so an answer to a query
/// the user has since typed past is dropped; and a small cache.
#[derive(Default)]
pub struct PlaceLookup {
    /// The query and URL wanted, and when it was last changed.
    wanted: Option<(String, String, Instant)>,
    generation: u64,
    last_sent: Option<Instant>,
    in_flight: bool,
    cache: VecDeque<(String, Vec<Place>)>,
}

impl PlaceLookup {
    /// The palette's query changed to `query` (`None`: nothing to look up).
    /// Returns cached places when this exact search was answered before.
    pub fn request(&mut self, now: Instant, query: Option<(String, String)>) -> Option<Vec<Place>> {
        self.generation += 1;
        let (query, url) = match query {
            Some(q) => q,
            None => {
                self.wanted = None;
                return None;
            }
        };
        if let Some((_, places)) = self.cache.iter().find(|(u, _)| *u == url) {
            self.wanted = None;
            return Some(places.clone());
        }
        self.wanted = Some((query, url, now));
        None
    }

    /// Whether a lookup is wanted but not answered yet.
    pub fn pending(&self) -> bool {
        self.wanted.is_some()
    }

    /// How long until [`Self::poll`] could send something, if anything is
    /// wanted.
    pub fn wake_in(&self, now: Instant) -> Option<Duration> {
        let (_, _, changed) = self.wanted.as_ref()?;
        if self.in_flight {
            return None;
        }
        let debounce_done = *changed + DEBOUNCE;
        let rate_done = self.last_sent.map_or(now, |t| t + MIN_INTERVAL);
        Some(debounce_done.max(rate_done).saturating_duration_since(now))
    }

    /// The request to send now, if its debounce and rate limit have run out.
    pub fn poll(&mut self, now: Instant) -> Option<Job> {
        if self.wake_in(now)? > Duration::ZERO {
            return None;
        }
        let (query, url, _) = self.wanted.clone()?;
        self.last_sent = Some(now);
        self.in_flight = true;
        Some(Job {
            query,
            url,
            generation: self.generation,
        })
    }

    /// A request finished. Returns the places to show, or `None` when the
    /// answer is stale (the query changed since) or the request failed.
    pub fn finish(
        &mut self,
        job: Job,
        result: Result<Vec<Place>, FetchError>,
    ) -> Option<Vec<Place>> {
        self.in_flight = false;
        let places = result.ok();
        if let Some(places) = &places {
            self.cache.retain(|(u, _)| *u != job.url);
            self.cache.push_back((job.url.clone(), places.clone()));
            while self.cache.len() > CACHE_CAPACITY {
                self.cache.pop_front();
            }
        }
        if job.generation != self.generation {
            return None;
        }
        self.wanted = None;
        // A failure shows as no places.
        Some(places.unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_queries_are_not_sent() {
        assert_eq!(query_to_send("  ab "), None);
        assert_eq!(query_to_send(" abc ").as_deref(), Some("abc"));
        assert_eq!(
            query_to_send(&"x".repeat(500)).unwrap().len(),
            MAX_QUERY_CHARS
        );
    }

    #[test]
    fn url_encodes_the_query_and_biases_to_the_view() {
        let url = search_url(
            DEFAULT_URL,
            "Café & Bar",
            Some(GeoBounds::new(40.0, 41.0, -80.0, -79.0)),
            "de",
        );
        assert_eq!(
            url,
            "https://nominatim.openstreetmap.org/search?q=Caf%C3%A9%20%26%20Bar&format=jsonv2&limit=5\
             &viewbox=-80.00000,41.00000,-79.00000,40.00000&accept-language=de"
        );
        assert!(
            search_url("https://example.org/search?key=1", "x", None, "")
                .starts_with("https://example.org/search?key=1&q=x")
        );
    }

    #[test]
    fn parses_nominatim_answers() {
        let body = r#"[
            {"display_name": "Pittsburgh, PA", "lat": "40.4416", "lon": "-79.9901",
             "boundingbox": ["40.36", "40.50", "-80.09", "-79.86"]},
            {"display_name": "No position"},
            {"display_name": "Number fields", "lat": 1.5, "lon": 2.5, "boundingbox": ["x"]}
        ]"#;
        let places = parse_response(body).unwrap();
        assert_eq!(places.len(), 2);
        assert_eq!(places[0].name, "Pittsburgh, PA");
        assert_eq!(
            places[0].bounds,
            Some(GeoBounds::new(40.36, 40.50, -80.09, -79.86))
        );
        assert_eq!(
            (places[1].lat, places[1].lon, places[1].bounds),
            (1.5, 2.5, None)
        );
        assert_eq!(parse_response("{}"), None);
        assert_eq!(parse_response("not json"), None);
    }

    fn job(lookup: &mut PlaceLookup, q: &str, now: Instant) -> Option<Job> {
        lookup.request(now, Some((q.to_string(), format!("u/{q}"))));
        lookup.poll(now)
    }

    #[test]
    fn waits_for_typing_to_pause() {
        let t0 = Instant::now();
        let mut lookup = PlaceLookup::default();
        assert!(job(&mut lookup, "pitt", t0).is_none());
        assert_eq!(lookup.wake_in(t0), Some(DEBOUNCE));
        assert!(lookup.poll(t0 + DEBOUNCE / 2).is_none());
        let sent = lookup.poll(t0 + DEBOUNCE).unwrap();
        assert_eq!(sent.query, "pitt");
        // Nothing more while it is in flight.
        assert_eq!(lookup.wake_in(t0 + DEBOUNCE), None);
    }

    #[test]
    fn an_answer_to_an_old_query_is_dropped_but_cached() {
        let t0 = Instant::now();
        let mut lookup = PlaceLookup::default();
        lookup.request(t0, Some(("pitt".into(), "u/pitt".into())));
        let sent = lookup.poll(t0 + DEBOUNCE).unwrap();
        // The user keeps typing before the answer arrives.
        lookup.request(t0 + DEBOUNCE, Some(("pittsb".into(), "u/pittsb".into())));
        let place = Place {
            name: "P".into(),
            lat: 1.0,
            lon: 2.0,
            bounds: None,
        };
        assert_eq!(lookup.finish(sent, Ok(vec![place.clone()])), None);
        assert!(lookup.pending());
        // Going back to the earlier text is answered from the cache.
        let cached = lookup.request(t0 + DEBOUNCE, Some(("pitt".into(), "u/pitt".into())));
        assert_eq!(cached, Some(vec![place]));
        assert!(!lookup.pending());
    }

    #[test]
    fn requests_are_spaced_at_least_a_second_apart() {
        let t0 = Instant::now();
        let mut lookup = PlaceLookup::default();
        lookup.request(t0, Some(("abc".into(), "u/abc".into())));
        let sent = lookup.poll(t0 + DEBOUNCE).unwrap();
        let t1 = t0 + DEBOUNCE;
        assert_eq!(lookup.finish(sent, Ok(Vec::new())), Some(Vec::new()));
        lookup.request(t1, Some(("abcd".into(), "u/abcd".into())));
        // Debounce has run out at t1 + DEBOUNCE, but the rate limit holds
        // until t1 + MIN_INTERVAL.
        assert_eq!(lookup.wake_in(t1), Some(MIN_INTERVAL));
        assert!(lookup.poll(t1 + DEBOUNCE).is_none());
        assert!(lookup.poll(t1 + MIN_INTERVAL).is_some());
    }

    #[test]
    fn a_failure_shows_as_no_places() {
        let t0 = Instant::now();
        let mut lookup = PlaceLookup::default();
        lookup.request(t0, Some(("abc".into(), "u/abc".into())));
        let sent = lookup.poll(t0 + DEBOUNCE).unwrap();
        let got = lookup.finish(sent, Err(FetchError::BadResponse));
        assert_eq!(got, Some(Vec::new()));
        // Failures are not cached.
        assert_eq!(
            lookup.request(t0, Some(("abc".into(), "u/abc".into()))),
            None
        );
    }
}
