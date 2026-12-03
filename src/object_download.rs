//! File > Download Object…: fetching objects named by id (`n123`, `way 456`,
//! an openstreetmap.org page address) from the server, as they are now, to
//! merge into the editing layer like any other download.

use crate::http::HttpClient;
use crate::osm::OsmData;
use crate::osm_api::{self, OsmApiError, ServerElement};
use crate::remote_control::{parse_obj_ref, ObjRef};
use crate::selection::FeatureKind;
use crate::tr;

/// Most objects one request names: each is a request of its own.
pub const MAX_OBJECTS: usize = 100;

/// Why the typed text names no objects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    /// Nothing but blanks and separators.
    Empty,
    /// This part is not an object reference.
    Invalid(String),
    TooMany,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ParseError::Empty => write!(f, "{}", tr!("download_object.empty")),
            ParseError::Invalid(part) => {
                write!(f, "{}", tr!("download_object.bad_ref", part = part))
            }
            ParseError::TooMany => {
                write!(f, "{}", tr!("download_object.too_many", max = MAX_OBJECTS))
            }
        }
    }
}

fn kind_word(word: &str) -> Option<FeatureKind> {
    match word {
        "n" | "node" => Some(FeatureKind::Node),
        "w" | "way" => Some(FeatureKind::Way),
        "r" | "relation" => Some(FeatureKind::Relation),
        _ => None,
    }
}

fn positive_id(digits: &str) -> Option<i64> {
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|&id| id > 0)
}

/// The object in a page address such as
/// `https://www.openstreetmap.org/way/123#map=19/…` or `node/123`: the first
/// `node`, `way` or `relation` path part followed by a number.
fn parse_path(text: &str) -> Option<ObjRef> {
    let parts: Vec<&str> = text
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|p| !p.is_empty())
        .collect();
    parts.windows(2).find_map(|pair| {
        let kind = match pair[0] {
            "node" => FeatureKind::Node,
            "way" => FeatureKind::Way,
            "relation" => FeatureKind::Relation,
            _ => return None,
        };
        Some(ObjRef {
            kind,
            id: positive_id(pair[1])?,
            version: None,
        })
    })
}

/// The objects named in what the user typed, in order and without
/// duplicates. Each is `n123` / `node123`, `node 123`, `node/123` or a page
/// address; they are separated by commas, semicolons or blanks. Case does not
/// matter. A version (`n123v2`) is refused: this downloads what the server
/// has now.
pub fn parse_objects(text: &str) -> Result<Vec<ObjRef>, ParseError> {
    let lowered = text.to_ascii_lowercase();
    let tokens: Vec<&str> = lowered
        .split(|c: char| c == ',' || c == ';' || c.is_whitespace())
        .filter(|t| !t.is_empty())
        .collect();
    let mut out: Vec<ObjRef> = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let token = tokens[i];
        let (obj, used) = if let (Some(kind), Some(id)) = (
            kind_word(token),
            tokens.get(i + 1).and_then(|next| positive_id(next)),
        ) {
            (
                ObjRef {
                    kind,
                    id,
                    version: None,
                },
                2,
            )
        } else if token.contains('/') {
            (
                parse_path(token).ok_or_else(|| ParseError::Invalid(token.to_string()))?,
                1,
            )
        } else {
            match parse_obj_ref(token) {
                Some(obj) if obj.version.is_none() => (obj, 1),
                _ => return Err(ParseError::Invalid(token.to_string())),
            }
        };
        if !out.contains(&obj) {
            out.push(obj);
        }
        if out.len() > MAX_OBJECTS {
            return Err(ParseError::TooMany);
        }
        i += used;
    }
    if out.is_empty() {
        return Err(ParseError::Empty);
    }
    Ok(out)
}

/// `n123`, `w4`, `r5`: how an object is named in messages.
pub fn short_name(obj: &ObjRef) -> String {
    let letter = match obj.kind {
        FeatureKind::Node => 'n',
        FeatureKind::Way => 'w',
        FeatureKind::Relation => 'r',
    };
    format!("{letter}{}", obj.id)
}

/// Why an object could not be downloaded.
#[derive(Debug)]
pub enum FetchError {
    /// The server has never had it.
    NotFound(ObjRef),
    /// It has been deleted.
    Deleted(ObjRef),
    Api(ObjRef, OsmApiError),
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FetchError::NotFound(o) => write!(
                f,
                "{}",
                tr!("download_object.not_found", object = short_name(o))
            ),
            FetchError::Deleted(o) => write!(
                f,
                "{}",
                tr!("download_object.deleted", object = short_name(o))
            ),
            FetchError::Api(o, e) => write!(
                f,
                "{}",
                tr!(
                    "download_object.failed",
                    object = short_name(o),
                    detail = e.to_string()
                )
            ),
        }
    }
}

/// Fetch one object as the server has it now: a node alone, a way with its
/// nodes, a relation alone or (`relation_members`) with its member nodes and
/// ways and those ways' nodes. Synchronous: call from a worker thread.
pub fn fetch_one(
    client: &dyn HttpClient,
    base_url: &str,
    token: Option<&str>,
    obj: &ObjRef,
    relation_members: bool,
) -> Result<OsmData, FetchError> {
    let result = match obj.kind {
        FeatureKind::Relation if relation_members => {
            osm_api::fetch_relation_full_with(client, base_url, token, obj.id)
        }
        kind => osm_api::fetch_element_with(
            client,
            base_url,
            token,
            kind,
            obj.id,
            kind == FeatureKind::Way,
        )
        .and_then(|e| match e {
            ServerElement::Present(data) => Ok(data),
            ServerElement::Gone => Err(OsmApiError::Http {
                status: 410,
                body: String::new(),
            }),
        }),
    };
    match result {
        Ok(data) => Ok(data),
        Err(OsmApiError::Http { status: 404, .. }) => Err(FetchError::NotFound(*obj)),
        Err(OsmApiError::Http { status: 410, .. }) => Err(FetchError::Deleted(*obj)),
        Err(e) => Err(FetchError::Api(*obj, e)),
    }
}

/// Fetch every object into one dataset; the first failure stops it, so
/// nothing lands unless everything named could be downloaded. Synchronous:
/// call from a worker thread.
pub fn fetch_all(
    client: &dyn HttpClient,
    base_url: &str,
    token: Option<&str>,
    objects: &[ObjRef],
    relation_members: bool,
) -> Result<OsmData, FetchError> {
    let mut out = OsmData::default();
    for obj in objects {
        merge_into(
            &mut out,
            fetch_one(client, base_url, token, obj, relation_members)?,
        );
    }
    Ok(out)
}

/// Add `other`'s objects to `into` (the first copy of an object wins).
pub fn merge_into(into: &mut OsmData, other: OsmData) {
    for (id, node) in other.nodes {
        into.nodes.entry(id).or_insert(node);
    }
    for (id, way) in other.ways {
        into.ways.entry(id).or_insert(way);
    }
    for relation in other.relations {
        if !into.relations.iter().any(|r| r.id == relation.id) {
            into.relations.push(relation);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::fake::{ok, status_err, FakeClient};

    fn obj(kind: FeatureKind, id: i64) -> ObjRef {
        ObjRef {
            kind,
            id,
            version: None,
        }
    }

    #[test]
    fn parses_short_and_long_forms() {
        assert_eq!(
            parse_objects("n1, w2 r3 node4;way5 relation6"),
            Ok(vec![
                obj(FeatureKind::Node, 1),
                obj(FeatureKind::Way, 2),
                obj(FeatureKind::Relation, 3),
                obj(FeatureKind::Node, 4),
                obj(FeatureKind::Way, 5),
                obj(FeatureKind::Relation, 6),
            ])
        );
    }

    #[test]
    fn parses_spaced_and_slashed_forms_in_any_case() {
        assert_eq!(
            parse_objects("Way 12, NODE/34, r 5"),
            Ok(vec![
                obj(FeatureKind::Way, 12),
                obj(FeatureKind::Node, 34),
                obj(FeatureKind::Relation, 5),
            ])
        );
    }

    #[test]
    fn parses_page_addresses() {
        assert_eq!(
            parse_objects(
                "https://www.openstreetmap.org/relation/62422#map=10/52.5/13.4 \
                 https://www.openstreetmap.org/way/123/history"
            ),
            Ok(vec![
                obj(FeatureKind::Relation, 62422),
                obj(FeatureKind::Way, 123),
            ])
        );
    }

    #[test]
    fn drops_duplicates() {
        assert_eq!(
            parse_objects("w7 way7 way/7"),
            Ok(vec![obj(FeatureKind::Way, 7)])
        );
    }

    #[test]
    fn refuses_what_is_not_an_object() {
        assert_eq!(parse_objects("  , "), Err(ParseError::Empty));
        assert_eq!(parse_objects("123"), Err(ParseError::Invalid("123".into())));
        assert_eq!(
            parse_objects("n1 x2"),
            Err(ParseError::Invalid("x2".into()))
        );
        assert_eq!(parse_objects("n0"), Err(ParseError::Invalid("n0".into())));
        assert_eq!(
            parse_objects("n12v3"),
            Err(ParseError::Invalid("n12v3".into()))
        );
        assert_eq!(
            parse_objects("https://www.openstreetmap.org/changeset/5"),
            Err(ParseError::Invalid(
                "https://www.openstreetmap.org/changeset/5".into()
            ))
        );
    }

    #[test]
    fn refuses_too_many() {
        let text: Vec<String> = (1..=MAX_OBJECTS as i64 + 1)
            .map(|i| format!("n{i}"))
            .collect();
        assert_eq!(parse_objects(&text.join(",")), Err(ParseError::TooMany));
    }

    const NODE: &str = r#"<osm version="0.6"><node id="1" lat="1.0" lon="2.0" version="3"/></osm>"#;
    const WAY_FULL: &str = r#"<osm version="0.6">
        <node id="1" lat="1.0" lon="2.0" version="1"/>
        <node id="2" lat="1.1" lon="2.1" version="1"/>
        <way id="9" version="2"><nd ref="1"/><nd ref="2"/><tag k="highway" v="path"/></way>
    </osm>"#;
    const RELATION: &str = r#"<osm version="0.6">
        <relation id="5" version="1"><member type="way" ref="9" role=""/><tag k="type" v="route"/></relation>
    </osm>"#;

    #[test]
    fn fetches_a_way_with_its_nodes() {
        let client = FakeClient::new(vec![ok(200, WAY_FULL)]);
        let data = fetch_all(
            &client,
            "https://api.example",
            None,
            &[obj(FeatureKind::Way, 9)],
            true,
        )
        .unwrap();
        assert_eq!(data.ways.len(), 1);
        assert_eq!(data.nodes.len(), 2);
        assert!(client.requests.lock().unwrap()[0]
            .url
            .ends_with("/api/0.6/way/9/full"));
    }

    #[test]
    fn a_relation_comes_full_only_when_asked() {
        let client = FakeClient::new(vec![ok(200, RELATION), ok(200, RELATION)]);
        let rel = [obj(FeatureKind::Relation, 5)];
        fetch_all(&client, "https://api.example", None, &rel, true).unwrap();
        fetch_all(&client, "https://api.example", None, &rel, false).unwrap();
        let urls: Vec<String> = client
            .requests
            .lock()
            .unwrap()
            .iter()
            .map(|r| r.url.clone())
            .collect();
        assert!(urls[0].ends_with("/api/0.6/relation/5/full"));
        assert!(urls[1].ends_with("/api/0.6/relation/5"));
    }

    #[test]
    fn merges_several_objects() {
        let client = FakeClient::new(vec![ok(200, NODE), ok(200, WAY_FULL)]);
        let data = fetch_all(
            &client,
            "https://api.example",
            None,
            &[obj(FeatureKind::Node, 1), obj(FeatureKind::Way, 9)],
            true,
        )
        .unwrap();
        assert_eq!(data.nodes.len(), 2);
        assert_eq!(data.ways.len(), 1);
    }

    #[test]
    fn says_which_object_is_missing_or_deleted() {
        let client = FakeClient::new(vec![status_err(404, ""), status_err(410, "")]);
        let missing = fetch_all(
            &client,
            "https://api.example",
            None,
            &[obj(FeatureKind::Node, 1)],
            true,
        )
        .unwrap_err();
        assert!(matches!(missing, FetchError::NotFound(o) if o.id == 1));
        let gone = fetch_all(
            &client,
            "https://api.example",
            None,
            &[obj(FeatureKind::Relation, 5)],
            true,
        )
        .unwrap_err();
        assert!(matches!(gone, FetchError::Deleted(o) if o.id == 5));
    }
}
