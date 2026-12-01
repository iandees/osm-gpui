//! Parsing of the Remote Control parameters that have a syntax of their own:
//! `addtags`, the `url` that must come last, `way=lat,lon;...`, the
//! `imagery` description, changeset hints and the `jsonp` callback name.

use crate::tags::Tags;

/// Longest key or value OSM allows, in characters.
pub const MAX_TAG_CHARS: usize = 255;
/// Most tags one `addtags` may carry.
pub const MAX_TAGS: usize = 100;
/// Most points one `add_way` may carry.
pub const MAX_WAY_POINTS: usize = 2000;
/// Longest layer name used.
const MAX_LAYER_NAME_CHARS: usize = 200;

/// One tag change: set `key` to the value, or remove it (`None`, written
/// `key=` in the request).
pub type TagChange = (String, Option<String>);

/// Split `text` at each `|` that is not escaped as `\|`; `\\` stands for one
/// backslash. A backslash before anything else is kept as it is.
fn split_unescaped(text: &str) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if matches!(chars.peek(), Some('|') | Some('\\')) => {
                parts.last_mut().unwrap().push(chars.next().unwrap());
            }
            '|' => parts.push(String::new()),
            c => parts.last_mut().unwrap().push(c),
        }
    }
    parts
}

fn valid_tag_text(s: &str) -> bool {
    s.chars().count() <= MAX_TAG_CHARS && !s.chars().any(char::is_control)
}

/// The `addtags` syntax of JOSM: `key=value` pairs separated by `|` (usually
/// written `%7C` in the request, which is decoded before it gets here).
/// Leading and trailing spaces of key and value are dropped, a value may
/// contain `=`, and an empty value means "remove this tag". `\|` writes a
/// literal bar in a value. A later pair for the same key wins.
pub fn parse_addtags(text: &str) -> Result<Vec<TagChange>, String> {
    let mut out: Vec<TagChange> = Vec::new();
    for piece in split_unescaped(text) {
        let piece = piece.trim();
        if piece.is_empty() {
            continue;
        }
        let Some((key, value)) = piece.split_once('=') else {
            return Err(format!("Invalid tag '{piece}': expected key=value"));
        };
        let (key, value) = (key.trim(), value.trim());
        if key.is_empty() {
            return Err(format!("Invalid tag '{piece}': the key is empty"));
        }
        if !valid_tag_text(key) || !valid_tag_text(value) {
            return Err(format!(
                "Invalid tag '{key}': keys and values are at most {MAX_TAG_CHARS} characters, without control characters"
            ));
        }
        let change = (
            key.to_string(),
            (!value.is_empty()).then(|| value.to_string()),
        );
        match out.iter_mut().find(|(k, _)| *k == change.0) {
            Some(existing) => *existing = change,
            None => out.push(change),
        }
        if out.len() > MAX_TAGS {
            return Err(format!("Too many tags (at most {MAX_TAGS})"));
        }
    }
    Ok(out)
}

/// The tags of an `addtags` that set something, as a new object's tags.
pub fn tags_from_changes(changes: &[TagChange]) -> Tags {
    changes
        .iter()
        .filter_map(|(k, v)| Some((k.clone(), v.clone()?)))
        .collect()
}

/// `callback` if it is a plain JavaScript identifier (or dotted path of
/// them): nothing a script could be smuggled in through.
pub fn valid_jsonp_callback(callback: &str) -> bool {
    fn ident(part: &str) -> bool {
        let mut chars = part.chars();
        matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_' || c == '$')
            && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
    }
    !callback.is_empty() && callback.len() <= 64 && callback.split('.').all(ident)
}

/// The query string split into everything before the `key` parameter and
/// that parameter's value, which runs to the end of the query: JOSM requires
/// `url` to come last, so that the address may contain `&` unencoded. An
/// address that was percent-encoded as a whole (`http%3A%2F%2F...`, what
/// `encodeURIComponent` produces) is decoded once.
pub fn split_last_param(query: &str, key: &str) -> (String, Option<String>) {
    let needle = format!("{key}=");
    let mut at = None;
    let mut offset = 0;
    for piece in query.split('&') {
        if piece.starts_with(&needle) {
            at = Some(offset);
            break;
        }
        offset += piece.len() + 1;
    }
    let Some(at) = at else {
        return (query.to_string(), None);
    };
    let rest = query[..at].trim_end_matches('&').to_string();
    let raw = &query[at + needle.len()..];
    let lower = raw.get(..8).unwrap_or(raw).to_ascii_lowercase();
    let value = if lower.starts_with("http%3a") || lower.starts_with("https%3a") {
        urlencoding::decode(raw)
            .map(|c| c.into_owned())
            .unwrap_or_else(|_| raw.to_string())
    } else {
        raw.to_string()
    };
    (rest, Some(value))
}

/// An `http` or `https` address with a host, without control characters or
/// spaces. The one kind of address a request may make this app fetch.
pub fn is_http_url(url: &str) -> bool {
    if url.len() > 4096 || url.chars().any(|c| c.is_control() || c == ' ') {
        return false;
    }
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"));
    match rest {
        Some(rest) => {
            let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
            let host = authority.rsplit('@').next().unwrap_or("");
            !host.is_empty() && !host.starts_with(':')
        }
        None => false,
    }
}

/// `way=lat,lon;lat,lon;...` as `(lat, lon)` pairs.
pub fn parse_way_points(text: &str) -> Result<Vec<(f64, f64)>, String> {
    let mut points = Vec::new();
    for piece in text.split(';').filter(|p| !p.trim().is_empty()) {
        let (lat, lon) = piece
            .split_once(',')
            .ok_or_else(|| format!("Invalid point '{piece}': expected lat,lon"))?;
        let parse = |s: &str| -> Result<f64, String> {
            let v: f64 = s
                .trim()
                .parse()
                .map_err(|_| format!("Invalid point '{piece}': not a number"))?;
            if v.is_finite() {
                Ok(v)
            } else {
                Err(format!("Invalid point '{piece}': not a number"))
            }
        };
        let (lat, lon) = (parse(lat)?, parse(lon)?);
        check_lat_lon(lat, lon)?;
        points.push((lat, lon));
        if points.len() > MAX_WAY_POINTS {
            return Err(format!("Too many points (at most {MAX_WAY_POINTS})"));
        }
    }
    if points.len() < 2 {
        return Err("A way needs at least two points".into());
    }
    Ok(points)
}

/// Latitude and longitude within the world.
pub fn check_lat_lon(lat: f64, lon: f64) -> Result<(), String> {
    if !(-90.0..=90.0).contains(&lat) {
        return Err("Latitude out of range".into());
    }
    if !(-180.0..=180.0).contains(&lon) {
        return Err("Longitude out of range".into());
    }
    Ok(())
}

/// `true` / `false` (any case); anything else is absent.
pub fn parse_bool(value: Option<&str>) -> Option<bool> {
    match value?.trim().to_ascii_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// A layer name from a request: no control characters, not too long, `None`
/// when nothing is left.
pub fn clean_layer_name(name: &str) -> Option<String> {
    clean_text(name, MAX_LAYER_NAME_CHARS)
}

/// `text` without control characters, trimmed and cut at `max` characters;
/// `None` when nothing is left.
fn clean_text(text: &str, max: usize) -> Option<String> {
    let text: String = text.chars().filter(|c| !c.is_control()).collect();
    let text = text.trim();
    (!text.is_empty()).then(|| text.chars().take(max).collect())
}

/// What a request suggests for the changeset an upload of its data makes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChangesetHints {
    pub comment: Option<String>,
    pub source: Option<String>,
    /// Hashtags, each with its leading `#`.
    pub hashtags: Vec<String>,
}

impl ChangesetHints {
    pub fn is_empty(&self) -> bool {
        self.comment.is_none() && self.source.is_none() && self.hashtags.is_empty()
    }

    /// The comment with the hashtags it does not already contain added at
    /// the end, which is how the upload dialog's comment field carries them
    /// (the `hashtags` tag is made from the comment). `None` when there is
    /// neither.
    pub fn comment_with_hashtags(&self) -> Option<String> {
        let mut comment = self.comment.clone().unwrap_or_default();
        for tag in &self.hashtags {
            if !comment.to_lowercase().contains(&tag.to_lowercase()) {
                if !comment.is_empty() {
                    comment.push(' ');
                }
                comment.push_str(tag);
            }
        }
        (!comment.is_empty()).then_some(comment)
    }
}

fn hashtags_from(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for tag in text.split([';', ',', ' ']).map(str::trim) {
        let body = tag.trim_start_matches('#');
        if body.is_empty()
            || !body
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
        {
            continue;
        }
        let tag = format!("#{body}");
        if !out.iter().any(|t| t.eq_ignore_ascii_case(&tag)) {
            out.push(tag);
        }
    }
    out
}

/// The `changeset_comment`, `changeset_source`, `changeset_hashtags` and
/// `changeset_tags` parameters, read through `get`. As in JOSM the first two
/// win over `comment` and `source` inside `changeset_tags`. Other keys of
/// `changeset_tags` are not carried over: the upload dialog writes the
/// changeset's other tags itself.
pub fn parse_changeset_hints<'a>(
    get: impl Fn(&str) -> Option<&'a str>,
) -> Result<ChangesetHints, String> {
    let mut hints = ChangesetHints::default();
    if let Some(tags) = get("changeset_tags") {
        for (key, value) in parse_addtags(tags)? {
            let value = value.unwrap_or_default();
            match key.as_str() {
                "comment" => hints.comment = clean_text(&value, MAX_TAG_CHARS),
                "source" => hints.source = clean_text(&value, MAX_TAG_CHARS),
                "hashtags" => hints.hashtags = hashtags_from(&value),
                _ => {}
            }
        }
    }
    let clean = |name| get(name).and_then(|s| clean_text(s, MAX_TAG_CHARS));
    hints.comment = clean("changeset_comment").or(hints.comment);
    hints.source = clean("changeset_source").or(hints.source);
    if let Some(h) = get("changeset_hashtags") {
        hints.hashtags = hashtags_from(h);
    }
    Ok(hints)
}

/// What kind of imagery a request names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageryKind {
    Wms,
    Tms,
    Bing,
}

/// The `imagery` command's parameters that this app uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImagerySpec {
    pub title: Option<String>,
    pub kind: ImageryKind,
    pub url: Option<String>,
    /// An entry of the imagery index, by its id.
    pub id: Option<String>,
    pub min_zoom: Option<u32>,
    pub max_zoom: Option<u32>,
}

fn parse_zoom_param(value: Option<&str>, name: &str) -> Result<Option<u32>, String> {
    match value.map(str::trim).filter(|v| !v.is_empty()) {
        None => Ok(None),
        Some(v) => match v.parse::<u32>() {
            Ok(z) if z <= 24 => Ok(Some(z)),
            _ => Err(format!("Parameter '{name}' is not a zoom level")),
        },
    }
}

impl ImagerySpec {
    /// From the decoded parameters before `url`, and `url` itself.
    pub fn parse(params: &[(String, String)], url: Option<String>) -> Result<Self, String> {
        let get = |k: &str| {
            params
                .iter()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.as_str())
        };
        let kind = match get("type")
            .map(|t| t.trim().to_ascii_lowercase())
            .as_deref()
        {
            None | Some("") | Some("wms") => ImageryKind::Wms,
            Some("tms") => ImageryKind::Tms,
            Some("bing") => ImageryKind::Bing,
            Some(other) => return Err(format!("Unsupported imagery type '{other}'")),
        };
        let id = get("id")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        // JOSM prefixes an address with its type, e.g. `tms[22]:http://...`.
        let url = url.map(|u| match u.find("http") {
            Some(at) if at > 0 && u[..at].ends_with(':') && !u[..at].contains('/') => {
                u[at..].to_string()
            }
            _ => u,
        });
        if let Some(u) = &url {
            if !is_http_url(u) {
                return Err("The imagery url must be an http or https address".into());
            }
        }
        if url.is_none() && id.is_none() && kind != ImageryKind::Bing {
            return Err("Mandatory parameter 'url' or 'id' missing".into());
        }
        let title = get("title")
            .or_else(|| get("name"))
            .and_then(clean_layer_name);
        let spec = ImagerySpec {
            title,
            kind,
            url,
            id,
            min_zoom: parse_zoom_param(get("min_zoom"), "min_zoom")?,
            max_zoom: parse_zoom_param(get("max_zoom"), "max_zoom")?,
        };
        if let (Some(lo), Some(hi)) = (spec.min_zoom, spec.max_zoom) {
            if lo > hi {
                return Err("min_zoom is above max_zoom".into());
            }
        }
        // Fail on an address this app cannot show before anything is asked.
        if spec.url.is_some() {
            spec.url_template()?;
        }
        Ok(spec)
    }

    /// The tile URL template of the `url`, in this app's placeholders.
    pub fn url_template(&self) -> Result<String, String> {
        let url = self
            .url
            .as_deref()
            .ok_or("This imagery has no url to show")?;
        match self.kind {
            ImageryKind::Wms => {
                if !url.contains("{bbox}") {
                    return Err("Only WMS addresses with a {bbox} placeholder are supported".into());
                }
                let t = url
                    .replace("{bbox}", crate::tiles::BBOX_3857_PLACEHOLDER)
                    .replace("{proj}", "EPSG:3857")
                    .replace("{wkid}", "3857")
                    .replace("{width}", "256")
                    .replace("{height}", "256");
                if let Some(left) = unsupported_placeholder(&t) {
                    return Err(format!("Unsupported placeholder {left} in the WMS address"));
                }
                Ok(t)
            }
            ImageryKind::Tms | ImageryKind::Bing => {
                let t = url.replace("{zoom}", "{z}");
                let has_y = t.contains("{y}");
                let has_minus_y = t.contains("{-y}");
                if !t.contains("{z}") || !t.contains("{x}") || (!has_y && !has_minus_y) {
                    return Err("The TMS address needs {zoom}, {x} and {y} placeholders".into());
                }
                if has_y && has_minus_y {
                    return Err("The TMS address has both {y} and {-y}".into());
                }
                Ok(t)
            }
        }
    }
}

/// The first `{...}` placeholder in `template` that the tile fetcher does not
/// fill in.
fn unsupported_placeholder(template: &str) -> Option<String> {
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        let end = rest[start..].find('}')? + start;
        let name = &rest[start..=end];
        let known = name == crate::tiles::BBOX_3857_PLACEHOLDER
            || matches!(name, "{z}" | "{x}" | "{y}" | "{-y}" | "{s}")
            || name.starts_with("{switch:");
        if !known {
            return Some(name.to_string());
        }
        rest = &rest[end + 1..];
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn pairs(p: &[(&str, &str)]) -> Vec<(String, String)> {
        p.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn addtags_splits_on_bars_and_keeps_equals_in_values() {
        let t = parse_addtags("natural=tree|name=   ==Great Oak==  | height=12").unwrap();
        assert_eq!(
            t,
            vec![
                ("natural".to_string(), Some("tree".to_string())),
                ("name".to_string(), Some("==Great Oak==".to_string())),
                ("height".to_string(), Some("12".to_string())),
            ]
        );
    }

    #[test]
    fn addtags_empty_value_removes_and_later_pair_wins() {
        let t = parse_addtags("maxspeed=|a=1|a=2|").unwrap();
        assert_eq!(t[0], ("maxspeed".to_string(), None));
        assert_eq!(t[1], ("a".to_string(), Some("2".to_string())));
        assert_eq!(t.len(), 2);
        assert!(parse_addtags("").unwrap().is_empty());
    }

    #[test]
    fn addtags_escapes() {
        let t = parse_addtags(r"note=a\|b|path=c:\\d|odd=\x").unwrap();
        assert_eq!(t[0].1.as_deref(), Some("a|b"));
        assert_eq!(t[1].1.as_deref(), Some(r"c:\d"));
        assert_eq!(t[2].1.as_deref(), Some(r"\x"));
    }

    #[test]
    fn addtags_rejects_bad_input() {
        for bad in [
            "novalue",
            "=x",
            "k=\u{7}",
            &format!("k={}", "v".repeat(256)),
        ] {
            assert!(parse_addtags(bad).is_err(), "{bad:?}");
        }
        let many: Vec<String> = (0..=MAX_TAGS).map(|i| format!("k{i}=v")).collect();
        assert!(parse_addtags(&many.join("|")).is_err());
        // The key limit counts characters, not bytes.
        assert!(parse_addtags(&format!("{}=v", "é".repeat(255))).is_ok());
    }

    #[test]
    fn tags_from_changes_drops_removals() {
        let t = tags_from_changes(&parse_addtags("a=1|b=").unwrap());
        assert_eq!(t.len(), 1);
        assert_eq!(t.get("a"), Some("1"));
    }

    #[test]
    fn jsonp_callbacks_must_be_identifiers() {
        for ok in ["cb", "_x1", "$", "a.b.c", "checkJOSM"] {
            assert!(valid_jsonp_callback(ok), "{ok}");
        }
        for bad in [
            "",
            "1a",
            "a b",
            "a(",
            "a;alert(1)",
            "a..b",
            "a.",
            "</script>",
            "a-b",
            &"a".repeat(65),
        ] {
            assert!(!valid_jsonp_callback(bad), "{bad}");
        }
    }

    #[test]
    fn the_last_param_keeps_ampersands() {
        let (rest, url) = split_last_param("new_layer=true&url=http://x/a?b=c&d=e", "url");
        assert_eq!(rest, "new_layer=true");
        assert_eq!(url.as_deref(), Some("http://x/a?b=c&d=e"));
    }

    #[test]
    fn the_last_param_is_decoded_when_encoded_as_a_whole() {
        let (rest, url) = split_last_param(
            "title=T&url=https%3A%2F%2Fh.example%2Fa%3Fb%3Dc%26d%3De",
            "url",
        );
        assert_eq!(rest, "title=T");
        assert_eq!(url.as_deref(), Some("https://h.example/a?b=c&d=e"));
        let (rest, url) = split_last_param("a=1", "url");
        assert_eq!(rest, "a=1");
        assert_eq!(url, None);
        // `url` must start a parameter, not end another one's name.
        let (_, url) = split_last_param("myurl=x", "url");
        assert_eq!(url, None);
        let (rest, url) = split_last_param("url=http://x/y.osm", "url");
        assert_eq!(
            (rest.as_str(), url.as_deref()),
            ("", Some("http://x/y.osm"))
        );
    }

    #[test]
    fn only_http_addresses_pass() {
        assert!(is_http_url("http://example.org/a.osm"));
        assert!(is_http_url("https://u:p@example.org:8080/a?b=c"));
        assert!(is_http_url("http://127.0.0.1:9/x"));
        for bad in [
            "file:///etc/passwd",
            "ftp://x/a",
            "javascript:alert(1)",
            "http://",
            "http:///path",
            "https://",
            "http://exa mple.org",
            "http://x/\n",
            "//x/a",
            "x",
        ] {
            assert!(!is_http_url(bad), "{bad:?}");
        }
    }

    #[test]
    fn way_points_are_lat_first() {
        let p = parse_way_points("51.5,-0.1;51.6,-0.2").unwrap();
        assert_eq!(p, vec![(51.5, -0.1), (51.6, -0.2)]);
        for bad in [
            "1,2",
            "1,2;x,3",
            "1;2",
            "95,0;1,1",
            "0,200;1,1",
            "NaN,0;1,1",
            "",
        ] {
            assert!(parse_way_points(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn booleans_and_layer_names() {
        assert_eq!(parse_bool(Some("TRUE")), Some(true));
        assert_eq!(parse_bool(Some("false")), Some(false));
        assert_eq!(parse_bool(Some("yes")), None);
        assert_eq!(parse_bool(None), None);
        assert_eq!(clean_layer_name("  Task 5\n").as_deref(), Some("Task 5"));
        assert_eq!(clean_layer_name("\u{7}  "), None);
        assert_eq!(clean_layer_name(&"x".repeat(500)).unwrap().len(), 200);
    }

    fn hints(params: &[(&str, &str)]) -> Result<ChangesetHints, String> {
        parse_changeset_hints(|key| params.iter().find(|(k, _)| *k == key).map(|(_, v)| *v))
    }

    #[test]
    fn changeset_hints_follow_josm_precedence() {
        let h = hints(&[
            ("changeset_comment", "From param"),
            ("changeset_hashtags", "#hotosm-project-1;#tm"),
            (
                "changeset_tags",
                "comment=From tags|source=Bing|created_by=x",
            ),
        ])
        .unwrap();
        assert_eq!(h.comment.as_deref(), Some("From param"));
        assert_eq!(h.source.as_deref(), Some("Bing"));
        assert_eq!(h.hashtags, vec!["#hotosm-project-1", "#tm"]);
        assert!(
            hints(&[("changeset_comment", "  "), ("changeset_source", "")])
                .unwrap()
                .is_empty()
        );
        assert!(hints(&[("changeset_tags", "broken")]).is_err());
        let h = hints(&[("changeset_hashtags", "a b,#a;bad!")]).unwrap();
        assert_eq!(h.hashtags, vec!["#a", "#b"]);
    }

    #[test]
    fn the_comment_carries_the_hashtags() {
        let h = hints(&[
            ("changeset_comment", "Roads #hotosm-project-1"),
            ("changeset_hashtags", "#hotosm-project-1;#Tm"),
        ])
        .unwrap();
        assert_eq!(
            h.comment_with_hashtags().as_deref(),
            Some("Roads #hotosm-project-1 #Tm")
        );
        let only_tags = hints(&[("changeset_hashtags", "#a")]).unwrap();
        assert_eq!(only_tags.comment_with_hashtags().as_deref(), Some("#a"));
        assert_eq!(ChangesetHints::default().comment_with_hashtags(), None);
    }

    #[test]
    fn imagery_tms_template() {
        let spec = ImagerySpec::parse(
            &pairs(&[
                ("title", "Aerial"),
                ("type", "tms"),
                ("min_zoom", "3"),
                ("max_zoom", "19"),
            ]),
            Some("https://t.example/{zoom}/{x}/{y}.png".into()),
        )
        .unwrap();
        assert_eq!(spec.kind, ImageryKind::Tms);
        assert_eq!(spec.title.as_deref(), Some("Aerial"));
        assert_eq!((spec.min_zoom, spec.max_zoom), (Some(3), Some(19)));
        assert_eq!(
            spec.url_template().unwrap(),
            "https://t.example/{z}/{x}/{y}.png"
        );
    }

    #[test]
    fn imagery_accepts_a_type_prefix_and_name_alias() {
        let spec = ImagerySpec::parse(
            &pairs(&[("name", "N"), ("type", "tms")]),
            Some("tms[22]:https://t.example/{z}/{x}/{-y}.png".into()),
        )
        .unwrap();
        assert_eq!(
            spec.url.as_deref(),
            Some("https://t.example/{z}/{x}/{-y}.png")
        );
        assert_eq!(spec.title.as_deref(), Some("N"));
    }

    #[test]
    fn imagery_wms_becomes_a_bbox_template() {
        let spec = ImagerySpec::parse(
            &pairs(&[("title", "W")]),
            Some(
                "https://w.example/wms?SERVICE=WMS&REQUEST=GetMap&SRS={proj}&BBOX={bbox}&WIDTH={width}&HEIGHT={height}"
                    .into(),
            ),
        )
        .unwrap();
        assert_eq!(spec.kind, ImageryKind::Wms);
        let t = spec.url_template().unwrap();
        assert!(t.contains("SRS=EPSG:3857"));
        assert!(t.contains("BBOX={bbox-epsg-3857}"));
        assert!(t.contains("WIDTH=256"));
    }

    #[test]
    fn imagery_rejects_what_it_cannot_show() {
        let p = pairs(&[("type", "tms")]);
        for url in [
            "file:///tmp/x/{z}/{x}/{y}.png",
            "https://t.example/static.png",
            "https://t.example/{z}/{x}/{y}/{-y}.png",
        ] {
            assert!(ImagerySpec::parse(&p, Some(url.into())).is_err(), "{url}");
        }
        // WMS without {bbox}, or with a placeholder nobody fills in.
        assert!(ImagerySpec::parse(&[], Some("https://w.example/wms?x=1".into())).is_err());
        assert!(
            ImagerySpec::parse(&[], Some("https://w.example/wms?b={bbox}&c={foo}".into())).is_err()
        );
        // Neither url nor id.
        assert!(ImagerySpec::parse(&p, None).is_err());
        assert!(ImagerySpec::parse(&pairs(&[("type", "wmts")]), Some("http://x/".into())).is_err());
        assert!(ImagerySpec::parse(
            &pairs(&[("type", "tms"), ("min_zoom", "9"), ("max_zoom", "3")]),
            Some("http://x/{z}/{x}/{y}".into())
        )
        .is_err());
    }

    #[test]
    fn imagery_by_id_and_bing() {
        let by_id = ImagerySpec::parse(&pairs(&[("id", "Bing")]), None).unwrap();
        assert_eq!(by_id.id.as_deref(), Some("Bing"));
        let bing = ImagerySpec::parse(&pairs(&[("type", "bing")]), None).unwrap();
        assert_eq!(bing.kind, ImageryKind::Bing);
    }
}
