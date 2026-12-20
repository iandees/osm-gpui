//! JOSM-compatible "Remote Control": a tiny HTTP server on `127.0.0.1:8111`
//! so the "Edit in JOSM" buttons of openstreetmap.org, Osmose, MapRoulette,
//! the Tasking Manager and similar sites open in this editor.
//!
//! The protocol is the public one documented at
//! <https://josm.openstreetmap.de/wiki/Help/RemoteControlCommands>. See the
//! "Remote Control" section of `docs/user-guide.md` for the table of commands
//! and parameters; in short:
//!
//! - `/version`, with the `jsonp` callback.
//! - `/load_and_zoom`, `/load_object`, `/zoom`: download or move the view,
//!   select, tag (`addtags`), search, name the target layer (`new_layer`,
//!   `layer_name`) and suggest changeset tags (`changeset_*`).
//! - `/import`, `/open_file`, `/load_data`, `/imagery`, `/add_node`,
//!   `/add_way`: reading a local file, fetching an address, taking data from
//!   the request and changing data. Any web page can send a request to
//!   localhost, so each of these waits for the user's answer in a dialog
//!   unless that kind of request was allowed for good (see [`consent`]).
//!
//! This module has no GUI code. [`route`] turns a request into a reply plus an
//! optional [`Command`]; [`spawn`] runs the listener, asks for consent where
//! it is needed and hands commands to the app through a [`CommandQueue`].

pub mod consent;
pub mod files;
pub mod history;
pub mod params;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::coordinates::GeoBounds;
use crate::selection::FeatureKind;
use consent::{DetailKind, Permission, PromptInfo};
use params::{ChangesetHints, ImagerySpec, TagChange};

/// The port JOSM listens on, and so the one web pages probe.
pub const PORT: u16 = 8111;
/// Protocol version reported by `/version`.
pub const PROTOCOL_MAJOR: u32 = 1;
pub const PROTOCOL_MINOR: u32 = 8;

/// Longest request line (path and query) accepted.
const MAX_URL_LEN: usize = 8 * 1024;
/// Longest request line of `load_data`, which carries a whole document.
const MAX_DATA_URL_LEN: usize = 2 * 1024 * 1024;
/// Most objects one `select` or `objects` parameter may name.
pub const MAX_OBJECTS: usize = 200;
/// A bounding box wider or taller than this many degrees is refused outright;
/// the server's own maximum area is checked when the download starts.
const MAX_SPAN_DEGREES: f64 = 10.0;
/// Commands waiting for the UI thread; further ones are answered with 503.
const MAX_QUEUED: usize = 16;
/// Requests being worked on at once (most are waiting for an answer from the
/// user); further ones are answered with 503 at once.
const MAX_IN_FLIGHT: usize = 16;
/// Longest `search` query accepted.
const MAX_SEARCH_LEN: usize = 500;

/// The commands this server carries out, as `/version` lists them.
pub const COMMANDS: &[&str] = &[
    "version",
    "load_and_zoom",
    "load_object",
    "zoom",
    "import",
    "open_file",
    "load_data",
    "imagery",
    "add_node",
    "add_way",
    "join_live_session",
];

/// One OSM object named by a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjRef {
    pub kind: FeatureKind,
    pub id: i64,
    /// A version named as `n123v2`: that historical version is wanted, not
    /// the current one.
    pub version: Option<u32>,
}

/// The `select` parameter: objects to select once the data is there, or
/// `currentselection` to keep what is selected now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Select {
    pub objects: Vec<ObjRef>,
    pub keep_current: bool,
}

impl Select {
    pub fn is_empty(&self) -> bool {
        self.objects.is_empty() && !self.keep_current
    }
}

/// What `zoom_mode` asks to zoom to afterwards.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ZoomMode {
    /// The downloaded area.
    Download,
    /// The selection, when there is one (the default).
    #[default]
    Selection,
}

/// Where loaded data goes: `new_layer` and `layer_name`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LayerOpts {
    /// `Some(true)`: a new layer. `Some(false)`: the active layer. `None`:
    /// the command's own default.
    pub new_layer: Option<bool>,
    pub layer_name: Option<String>,
    /// `layer_locked=true`.
    pub locked: bool,
    /// `upload_policy` of `never` or `block`.
    pub no_upload: bool,
    /// `download_policy` of `never` or `block`.
    pub no_download: bool,
}

impl LayerOpts {
    /// The protection these parameters ask for on a new layer. The user can
    /// override it with an explicit confirmation.
    pub fn protection(&self) -> crate::layers::osm_layer::LayerProtection {
        let mut p = crate::layers::osm_layer::LayerProtection {
            locked: self.locked,
            no_upload: self.no_upload,
            no_download: self.no_download,
            reason: None,
        };
        p.reason = p.is_any().then_some("remote");
        p
    }

    /// What `new_layer` and `layer_name` ask for. `default_new` is the
    /// command's choice when the request does not say: downloads go into the
    /// active layer, documents opened from elsewhere into a new one.
    pub fn target(&self, default_new: bool) -> LayerTarget {
        if self.new_layer.unwrap_or(default_new) {
            LayerTarget::New(self.layer_name.clone())
        } else {
            LayerTarget::Active
        }
    }
}

fn blocking_policy(value: Option<&str>) -> bool {
    matches!(
        value.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("never" | "block" | "false")
    )
}

fn parse_layer_opts(p: &[(String, String)]) -> LayerOpts {
    LayerOpts {
        new_layer: params::parse_bool(param(p, "new_layer")),
        layer_name: param(p, "layer_name").and_then(params::clean_layer_name),
        locked: params::parse_bool(param(p, "layer_locked")) == Some(true),
        no_upload: blocking_policy(param(p, "upload_policy")),
        no_download: blocking_policy(param(p, "download_policy")),
    }
}

/// Where loaded data ends up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayerTarget {
    /// Merged into the active data layer (a new one if there is none).
    Active,
    /// A new layer with this name (the default name when `None`).
    New(Option<String>),
}

/// The parameters most commands share.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Extras {
    pub layer: LayerOpts,
    /// Tags to put on the selected (or loaded) objects.
    pub addtags: Vec<TagChange>,
    pub changeset: ChangesetHints,
    /// A search to run once the data is there; its result becomes the
    /// selection.
    pub search: Option<String>,
    /// For `import`, `open_file` and `load_data`: the objects of the loaded
    /// document `addtags` goes to (all of them when empty).
    pub select: Select,
}

/// What a request asks the app to do.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    LoadAndZoom {
        bounds: GeoBounds,
        select: Select,
        zoom_mode: ZoomMode,
        extras: Extras,
    },
    LoadObject {
        objects: Vec<ObjRef>,
        relation_members: bool,
        extras: Extras,
    },
    Zoom {
        bounds: GeoBounds,
        select: Select,
        zoom_mode: ZoomMode,
        extras: Extras,
    },
    /// Fetch `url` and open it.
    Import {
        url: String,
        extras: Extras,
    },
    /// Open a local file. `path` is the requested one when routed and the
    /// resolved one once the user has confirmed it.
    OpenFile {
        path: PathBuf,
        extras: Extras,
    },
    /// Open OSM XML sent in the request.
    LoadData {
        data: String,
        extras: Extras,
    },
    Imagery(ImagerySpec),
    AddNode {
        lat: f64,
        lon: f64,
        tags: Vec<TagChange>,
    },
    AddWay {
        /// `(lat, lon)` pairs.
        points: Vec<(f64, f64)>,
        tags: Vec<TagChange>,
    },
    /// Join the live session at `url` (a `…/s/<id>` link).
    JoinLiveSession {
        url: String,
    },
}

impl Command {
    /// The command's name in a request.
    pub fn name(&self) -> &'static str {
        match self {
            Command::LoadAndZoom { .. } => "load_and_zoom",
            Command::LoadObject { .. } => "load_object",
            Command::Zoom { .. } => "zoom",
            Command::Import { .. } => "import",
            Command::OpenFile { .. } => "open_file",
            Command::LoadData { .. } => "load_data",
            Command::Imagery(_) => "imagery",
            Command::AddNode { .. } => "add_node",
            Command::AddWay { .. } => "add_way",
            Command::JoinLiveSession { .. } => "join_live_session",
        }
    }

    /// The parameters shared by the commands that have them.
    pub fn extras(&self) -> Option<&Extras> {
        match self {
            Command::LoadAndZoom { extras, .. }
            | Command::LoadObject { extras, .. }
            | Command::Zoom { extras, .. }
            | Command::Import { extras, .. }
            | Command::OpenFile { extras, .. }
            | Command::LoadData { extras, .. } => Some(extras),
            _ => None,
        }
    }

    /// The kinds of request this one is, each of which the user can allow for
    /// good.
    pub fn permissions(&self) -> Vec<Permission> {
        let (base, selects, edits) = match self {
            Command::LoadAndZoom { select, extras, .. } => (
                Permission::LoadApi,
                !select.is_empty() || extras.search.is_some(),
                !extras.addtags.is_empty(),
            ),
            Command::Zoom { select, extras, .. } => (
                Permission::ChangeViewport,
                !select.is_empty() || extras.search.is_some(),
                !extras.addtags.is_empty(),
            ),
            Command::LoadObject { extras, .. } => {
                (Permission::LoadApi, false, !extras.addtags.is_empty())
            }
            // A change file is edits, whatever the request says.
            Command::Import { url, extras } => (
                Permission::ImportUrl,
                false,
                !extras.addtags.is_empty()
                    || files::is_change_file_name(&files::name_hint_from_url(url)),
            ),
            Command::OpenFile { path, extras } => {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                (
                    Permission::OpenFile,
                    false,
                    !extras.addtags.is_empty() || files::is_change_file_name(name),
                )
            }
            Command::LoadData { data, extras } => (
                Permission::LoadData,
                false,
                !extras.addtags.is_empty() || files::looks_like_change_file(data.as_bytes()),
            ),
            Command::Imagery(_) => (Permission::Imagery, false, false),
            Command::JoinLiveSession { .. } => (Permission::JoinLiveSession, false, false),
            Command::AddNode { .. } | Command::AddWay { .. } => {
                (Permission::EditData, false, false)
            }
        };
        let mut out = vec![base];
        if selects {
            out.push(Permission::ChangeSelection);
        }
        if edits && base != Permission::EditData {
            out.push(Permission::EditData);
        }
        out
    }

    /// What the consent dialog shows of the request.
    pub fn details(&self) -> Vec<(DetailKind, String)> {
        let mut out = Vec::new();
        let mut tags: &[TagChange] = &[];
        match self {
            Command::LoadAndZoom { extras, .. }
            | Command::LoadObject { extras, .. }
            | Command::Zoom { extras, .. } => tags = &extras.addtags,
            Command::Import { url, extras } => {
                out.push((DetailKind::Url, url.clone()));
                tags = &extras.addtags;
            }
            Command::OpenFile { path, extras } => {
                out.push((DetailKind::File, path.display().to_string()));
                tags = &extras.addtags;
            }
            Command::LoadData { data, extras } => {
                out.push((DetailKind::Data, summarize_data(data)));
                tags = &extras.addtags;
            }
            Command::Imagery(spec) => {
                out.extend(spec.title.iter().map(|t| (DetailKind::Name, t.clone())));
                out.extend(spec.url.iter().map(|u| (DetailKind::Url, u.clone())));
                out.extend(spec.id.iter().map(|i| (DetailKind::Name, i.clone())));
            }
            Command::AddNode { lat, lon, tags: t } => {
                out.push((DetailKind::Position, format!("{lat:.7}, {lon:.7}")));
                tags = t;
            }
            Command::AddWay { points, tags: t } => {
                out.push((DetailKind::Position, format!("{} points", points.len())));
                tags = t;
            }
            // The link's fragment may hold the passcode: not for showing.
            Command::JoinLiveSession { url } => out.push((
                DetailKind::Url,
                crate::live_session::link_without_secrets(url).to_string(),
            )),
        }
        if !tags.is_empty() {
            out.push((DetailKind::Tags, format_tag_changes(tags)));
        }
        out
    }
}

/// `key=value|key=value` for display; a removal is `key=`.
fn format_tag_changes(changes: &[TagChange]) -> String {
    changes
        .iter()
        .map(|(k, v)| format!("{k}={}", v.as_deref().unwrap_or("")))
        .collect::<Vec<_>>()
        .join("  |  ")
}

/// A line for the dialog about a document sent in a request: its size and what
/// its text says it holds.
fn summarize_data(data: &str) -> String {
    let count = |needle: &str| data.matches(needle).count();
    format!(
        "{}, {}: {} nodes, {} ways, {} relations",
        if files::looks_like_change_file(data.as_bytes()) {
            "OSM change file (osmChange)"
        } else {
            "OSM XML"
        },
        crate::transfer::format_bytes(data.len() as u64),
        count("<node"),
        count("<way"),
        count("<relation"),
    )
}

/// An HTTP reply, before the CORS headers every reply gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    pub content_type: &'static str,
    pub body: String,
}

impl Reply {
    fn text(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            content_type: "text/plain; charset=utf-8",
            body: body.into(),
        }
    }

    fn ok() -> Self {
        Self::text(200, "OK\r\n")
    }
}

/// The outcome of routing one request.
#[derive(Debug, Clone, PartialEq)]
pub struct Routed {
    pub reply: Reply,
    /// Work for the UI thread, to be sent only if `reply` is a success and
    /// the user's consent, where needed, was given.
    pub command: Option<Command>,
}

impl Routed {
    fn reply(reply: Reply) -> Self {
        Self {
            reply,
            command: None,
        }
    }

    fn bad(message: impl Into<String>) -> Self {
        Self::reply(Reply::text(400, message))
    }

    fn command(command: Command) -> Self {
        Self {
            reply: Reply::ok(),
            command: Some(command),
        }
    }
}

/// Decode a query string into `(key, value)` pairs (percent-decoding, `+` as
/// a space). Pairs that do not decode as UTF-8 are dropped.
fn parse_query(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|p| !p.is_empty())
        .filter_map(|pair| {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            let dec = |s: &str| {
                urlencoding::decode(&s.replace('+', " "))
                    .ok()
                    .map(|c| c.into_owned())
            };
            Some((dec(k)?, dec(v)?))
        })
        .collect()
}

fn param<'a>(params: &'a [(String, String)], key: &str) -> Option<&'a str> {
    params
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

/// `left`, `right`, `top` and `bottom` as a bounding box.
fn number_param(params: &[(String, String)], name: &str) -> Result<f64, String> {
    let raw = param(params, name).ok_or_else(|| format!("Mandatory parameter '{name}' missing"))?;
    raw.trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .ok_or_else(|| format!("Parameter '{name}' is not a number"))
}

fn parse_bounds(params: &[(String, String)]) -> Result<GeoBounds, String> {
    let get = |name: &str| number_param(params, name);
    let (left, right, top, bottom) = (get("left")?, get("right")?, get("top")?, get("bottom")?);
    if !(-90.0..=90.0).contains(&top) || !(-90.0..=90.0).contains(&bottom) {
        return Err("Latitude out of range".into());
    }
    if !(-180.0..=180.0).contains(&left) || !(-180.0..=180.0).contains(&right) {
        return Err("Longitude out of range".into());
    }
    if left > right || bottom > top {
        return Err("The bounding box is inverted (left > right or bottom > top)".into());
    }
    if right - left > MAX_SPAN_DEGREES || top - bottom > MAX_SPAN_DEGREES {
        return Err("The bounding box is too large".into());
    }
    Ok(GeoBounds::new(bottom, top, left, right))
}

/// One object reference: `n123`, `node123`, `w4`, `way4`, `r5` or
/// `relation5`, optionally with a version (`n123v2`: `load_object` loads
/// that historical version into a layer of its own, `select` ignores the
/// version). Only positive ids exist on a server.
pub fn parse_obj_ref(text: &str) -> Option<ObjRef> {
    let text = text.trim();
    let split = text.find(|c: char| c.is_ascii_digit())?;
    let (prefix, rest) = text.split_at(split);
    let kind = match prefix {
        "n" | "node" => FeatureKind::Node,
        "w" | "way" => FeatureKind::Way,
        "r" | "relation" => FeatureKind::Relation,
        _ => return None,
    };
    let digits_end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    let (digits, tail) = rest.split_at(digits_end);
    let version = match tail.strip_prefix(['v', 'V']) {
        None if tail.is_empty() => None,
        Some(v) if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) => {
            Some(v.parse::<u32>().ok().filter(|&v| v > 0)?)
        }
        _ => return None,
    };
    let id: i64 = digits.parse().ok()?;
    (id > 0).then_some(ObjRef { kind, id, version })
}

/// A comma-separated list of object references, without duplicates.
pub fn parse_obj_list(text: &str) -> Result<Vec<ObjRef>, String> {
    let mut out: Vec<ObjRef> = Vec::new();
    for part in text.split(',').filter(|p| !p.trim().is_empty()) {
        let obj =
            parse_obj_ref(part).ok_or_else(|| format!("Invalid object reference '{part}'"))?;
        if !out.contains(&obj) {
            out.push(obj);
        }
        if out.len() > MAX_OBJECTS {
            return Err(format!("Too many objects (at most {MAX_OBJECTS})"));
        }
    }
    Ok(out)
}

/// The `select` parameter: object references and the special
/// `currentselection`.
pub fn parse_select(text: &str) -> Result<Select, String> {
    let mut select = Select::default();
    let mut refs: Vec<&str> = Vec::new();
    for part in text.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        if part.eq_ignore_ascii_case("currentselection") {
            select.keep_current = true;
        } else {
            refs.push(part);
        }
    }
    select.objects = parse_obj_list(&refs.join(","))?;
    Ok(select)
}

fn is_true(value: Option<&str>) -> bool {
    params::parse_bool(value) == Some(true)
}

/// The parameters of `load_and_zoom`, `load_object` and `zoom`: those of
/// [`parse_layer_extras`] and `search`, but not `select`, which they read
/// themselves.
fn parse_extras(p: &[(String, String)]) -> Result<Extras, String> {
    let mut extras = parse_layer_extras(p)?;
    extras.select = Select::default();
    extras.search = match param(p, "search")
        .or_else(|| param(p, "searchquery"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(q) if q.chars().count() > MAX_SEARCH_LEN => {
            return Err("The search query is too long".into())
        }
        Some(q) => {
            crate::search::parse(q).map_err(|e| format!("Invalid search query: {e}"))?;
            Some(q.to_string())
        }
        None => None,
    };
    Ok(extras)
}

/// The parameters of the commands that open a new document (`import`,
/// `open_file`, `load_data`): where it goes, `addtags` for what is loaded
/// (or for the `select`ed objects of it), and the changeset hints. `search`
/// means nothing for them and is not read.
fn parse_layer_extras(p: &[(String, String)]) -> Result<Extras, String> {
    Ok(Extras {
        layer: parse_layer_opts(p),
        addtags: addtags_of(p)?,
        select: param(p, "select")
            .map(parse_select)
            .transpose()?
            .unwrap_or_default(),
        changeset: params::parse_changeset_hints(|key| param(p, key))?,
        search: None,
    })
}

fn parse_zoom_mode(p: &[(String, String)]) -> ZoomMode {
    match param(p, "zoom_mode").map(|m| m.trim().to_ascii_lowercase()) {
        Some(m) if m == "download" => ZoomMode::Download,
        _ => ZoomMode::Selection,
    }
}

/// Reject a `jsonp` callback that is not a plain identifier.
fn jsonp_callback(p: &[(String, String)]) -> Result<Option<&str>, String> {
    match param(p, "jsonp") {
        None | Some("") => Ok(None),
        Some(cb) if params::valid_jsonp_callback(cb) => Ok(Some(cb)),
        Some(_) => Err("Invalid jsonp callback name".into()),
    }
}

/// The version document `/version` answers with. `osm_server` is JOSM's
/// field for "default" or "custom"; `commands` lists what this application
/// carries out.
pub fn version_json() -> String {
    let custom = crate::settings_store::snapshot().api_server
        != crate::settings_store::ApiServerChoice::Primary;
    serde_json::json!({
        "protocolversion": { "major": PROTOCOL_MAJOR, "minor": PROTOCOL_MINOR },
        "application": "osm-gpui",
        "version": crate::version::VERSION,
        "osm_server": if custom { "custom" } else { "default" },
        "commands": COMMANDS,
    })
    .to_string()
}

/// Is `host` (a `Host` header value) this machine's loopback? A request that
/// reached us through a rebound DNS name carries that name instead.
fn host_is_loopback(host: &str) -> bool {
    let name = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        host.split(':').next().unwrap_or("")
    };
    matches!(
        name.to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "::1"
    )
}

/// Route one request. `url` is the request target (path and query) and
/// `host` the `Host` header, if any.
pub fn route(method: &str, url: &str, host: Option<&str>) -> Routed {
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let command = path.trim_matches('/');
    let max_len = if command == "load_data" {
        MAX_DATA_URL_LEN
    } else {
        MAX_URL_LEN
    };
    if url.len() > max_len {
        return Routed::reply(Reply::text(414, "Request too long"));
    }
    if host.is_some_and(|h| !host_is_loopback(h)) {
        return Routed::reply(Reply::text(403, "Forbidden"));
    }
    let method_ok = method.eq_ignore_ascii_case("GET") || method.eq_ignore_ascii_case("HEAD");
    if !method_ok {
        return Routed::reply(Reply::text(405, "Method not allowed"));
    }
    // `url` of `import` and `imagery` runs to the end of the query, `&`
    // included, so it is taken out before the rest is split.
    let (query, last_url) = if matches!(command, "import" | "imagery" | "join_live_session") {
        params::split_last_param(query, "url")
    } else {
        (query.to_string(), None)
    };
    let p = parse_query(&query);

    match route_command(command, &p, last_url) {
        Ok(routed) => routed,
        Err(message) => Routed::bad(message),
    }
}

fn route_command(
    command: &str,
    p: &[(String, String)],
    last_url: Option<String>,
) -> Result<Routed, String> {
    Ok(match command {
        "" => Routed::reply(Reply::text(
            200,
            format!(
                "osm-gpui remote control. Commands: {}\r\n",
                COMMANDS.join(", ")
            ),
        )),
        "version" => {
            let body = version_json();
            match jsonp_callback(p)? {
                Some(cb) => Routed::reply(Reply {
                    status: 200,
                    content_type: "application/javascript; charset=utf-8",
                    body: format!("{cb}({body});"),
                }),
                None => Routed::reply(Reply {
                    status: 200,
                    content_type: "application/json",
                    body,
                }),
            }
        }
        "load_and_zoom" | "zoom" => {
            let bounds = parse_bounds(p)?;
            let select = param(p, "select")
                .map(parse_select)
                .transpose()?
                .unwrap_or_default();
            let zoom_mode = parse_zoom_mode(p);
            let extras = parse_extras(p)?;
            Routed::command(if command == "zoom" {
                Command::Zoom {
                    bounds,
                    select,
                    zoom_mode,
                    extras,
                }
            } else {
                Command::LoadAndZoom {
                    bounds,
                    select,
                    zoom_mode,
                    extras,
                }
            })
        }
        "load_object" => {
            let list = param(p, "objects").ok_or("Mandatory parameter 'objects' missing")?;
            let objects = parse_obj_list(list)?;
            if objects.is_empty() {
                return Err("No objects given".into());
            }
            Routed::command(Command::LoadObject {
                objects,
                relation_members: is_true(param(p, "relation_members")),
                extras: parse_extras(p)?,
            })
        }
        "import" => {
            let url = last_url.ok_or("Mandatory parameter 'url' missing")?;
            if !params::is_http_url(&url) {
                return Err("The url must be an http or https address".into());
            }
            Routed::command(Command::Import {
                url,
                extras: parse_layer_extras(p)?,
            })
        }
        "open_file" => {
            let name = param(p, "filename").ok_or("Mandatory parameter 'filename' missing")?;
            let path = files::check_requested_path(name).map_err(|e| e.to_string())?;
            Routed::command(Command::OpenFile {
                path,
                extras: parse_layer_extras(p)?,
            })
        }
        "load_data" => {
            let data = param(p, "data").ok_or("Mandatory parameter 'data' missing")?;
            if data.trim().is_empty() {
                return Err("The data is empty".into());
            }
            if let Some(mime) = param(p, "mime_type") {
                if !mime.trim().eq_ignore_ascii_case("application/x-osm+xml") {
                    return Err("Only the mime type application/x-osm+xml is supported".into());
                }
            }
            Routed::command(Command::LoadData {
                data: data.to_string(),
                extras: parse_layer_extras(p)?,
            })
        }
        "imagery" => Routed::command(Command::Imagery(ImagerySpec::parse(p, last_url)?)),
        "add_node" => {
            let (lat, lon) = (number_param(p, "lat")?, number_param(p, "lon")?);
            params::check_lat_lon(lat, lon)?;
            Routed::command(Command::AddNode {
                lat,
                lon,
                tags: addtags_of(p)?,
            })
        }
        "add_way" => {
            let way = param(p, "way").ok_or("Mandatory parameter 'way' missing")?;
            Routed::command(Command::AddWay {
                points: params::parse_way_points(way)?,
                tags: addtags_of(p)?,
            })
        }
        "join_live_session" => {
            let url = last_url.ok_or("Mandatory parameter 'url' missing")?;
            if crate::live_session::parse_session_link(&url).is_none() {
                return Err("The url must be a live session link (…/s/<id>)".into());
            }
            Routed::command(Command::JoinLiveSession { url })
        }
        _ => Routed::reply(Reply::text(400, "Unknown command")),
    })
}

fn addtags_of(p: &[(String, String)]) -> Result<Vec<TagChange>, String> {
    Ok(param(p, "addtags")
        .map(params::parse_addtags)
        .transpose()?
        .unwrap_or_default())
}

/// Commands waiting for the UI thread.
#[derive(Debug, Default)]
pub struct CommandQueue {
    pending: Mutex<VecDeque<Command>>,
}

impl CommandQueue {
    /// Queue `command`; `false` when too many are already waiting.
    pub fn push(&self, command: Command) -> bool {
        let mut q = self.pending.lock().unwrap();
        if q.len() >= MAX_QUEUED {
            return false;
        }
        q.push_back(command);
        true
    }

    /// Everything queued so far, oldest first.
    pub fn take(&self) -> Vec<Command> {
        self.pending.lock().unwrap().drain(..).collect()
    }
}

/// Where the listener stands, for the Settings page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerStatus {
    /// Switched off in Settings.
    Off,
    /// Accepting requests.
    Listening,
    /// Another program (likely JOSM) holds the port; retrying.
    PortInUse,
}

static STATUS: AtomicU8 = AtomicU8::new(0);

pub fn status() -> ServerStatus {
    match STATUS.load(Ordering::Relaxed) {
        1 => ServerStatus::Listening,
        2 => ServerStatus::PortInUse,
        _ => ServerStatus::Off,
    }
}

fn set_status(s: ServerStatus) {
    STATUS.store(s as u8, Ordering::Relaxed);
}

/// What decides whether a request needs the user's answer, and asks for it.
pub struct Gate {
    pub broker: Arc<consent::Broker>,
    /// Whether the user allowed requests of this kind for good.
    pub allowed: Box<dyn Fn(Permission) -> bool + Send + Sync>,
    /// How long a request waits for the questions before it.
    pub queue_wait: Duration,
    /// How long a question stays open.
    pub answer_wait: Duration,
}

impl Gate {
    pub fn new(
        broker: Arc<consent::Broker>,
        allowed: impl Fn(Permission) -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            broker,
            allowed: Box::new(allowed),
            queue_wait: consent::QUEUE_TIMEOUT,
            answer_wait: consent::ANSWER_TIMEOUT,
        }
    }
}

/// The page a request came from, for the dialog: the `Origin` header, else
/// the scheme and host of the `Referer`. Both are set by the browser and not
/// by the page, but a program can send anything, so this is information for
/// the user and never a reason to allow.
pub fn page_origin(origin: Option<&str>, referer: Option<&str>) -> Option<String> {
    let clean = |s: &str| -> String { s.chars().filter(|c| !c.is_control()).take(200).collect() };
    match origin.map(str::trim) {
        Some("null") => return Some("null".to_string()),
        Some(o) if !o.is_empty() => return Some(clean(o)),
        _ => {}
    }
    let referer = referer?.trim();
    let (scheme, rest) = referer.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    (!authority.is_empty()).then(|| clean(&format!("{scheme}://{authority}")))
}

/// Ask the user, if the request needs it, and resolve what only the user's
/// confirmation makes safe to look at (the real path of a file).
fn authorize(command: &mut Command, origin: Option<String>, gate: &Gate) -> Result<(), Reply> {
    let missing: Vec<Permission> = command
        .permissions()
        .into_iter()
        .filter(|p| !(gate.allowed)(*p))
        .collect();
    if !missing.is_empty() {
        let info = PromptInfo {
            command: command.name().to_string(),
            permissions: missing.clone(),
            origin,
            details: command.details(),
        };
        let settled = || missing.iter().all(|p| (gate.allowed)(*p));
        gate.broker
            .ask(info, &settled, gate.queue_wait, gate.answer_wait)
            .map_err(|refusal| {
                let (status, message) = refusal.reply();
                Reply::text(status, message)
            })?;
    }
    if let Command::OpenFile { path, .. } = command {
        *path = files::resolve_confirmed_path(path).map_err(|e| match e {
            files::PathError::NotFound => Reply::text(404, "No such file\r\n"),
            files::PathError::Refused(why) => Reply::text(403, format!("{why}\r\n")),
        })?;
    }
    Ok(())
}

fn header(name: &str, value: &str) -> tiny_http::Header {
    tiny_http::Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("static header")
}

type Submit = dyn Fn(Command) -> bool + Send + Sync;

fn header_value(request: &tiny_http::Request, name: &'static str) -> Option<String> {
    request
        .headers()
        .iter()
        .find(|h| h.field.equiv(name))
        .map(|h| h.value.as_str().to_string())
}

/// Answer `request`: preflights get the CORS headers alone, everything else is
/// routed, asked about where needed, and a successful command is handed to
/// `submit`.
fn handle(request: tiny_http::Request, submit: &Submit, gate: &Gate) {
    let method = request.method().as_str().to_string();
    let url = request.url().to_string();
    let host = header_value(&request, "Host");

    let (reply, head_only) = if method.eq_ignore_ascii_case("OPTIONS") {
        // The browser's preflight (including for Private Network Access).
        // Only loopback hosts are answered.
        let refused = host.as_deref().is_some_and(|h| !host_is_loopback(h));
        let reply = if refused {
            Reply::text(403, "Forbidden")
        } else {
            Reply::text(204, "")
        };
        (reply, false)
    } else {
        let head_only = method.eq_ignore_ascii_case("HEAD");
        let routed = route(&method, &url, host.as_deref());
        let mut reply = routed.reply;
        // Only a GET carries out a command.
        if let Some(mut command) = routed.command.filter(|_| !head_only) {
            let origin = page_origin(
                header_value(&request, "Origin").as_deref(),
                header_value(&request, "Referer").as_deref(),
            );
            match authorize(&mut command, origin, gate) {
                Ok(()) => {
                    if !submit(command) {
                        reply = Reply::text(503, "Busy, try again\r\n");
                    }
                }
                Err(refused) => reply = refused,
            }
        }
        (reply, head_only)
    };

    let body = if head_only { String::new() } else { reply.body };
    let response = tiny_http::Response::from_string(body)
        .with_status_code(reply.status)
        .with_header(header("Content-Type", reply.content_type))
        .with_header(header("Access-Control-Allow-Origin", "*"))
        .with_header(header("Access-Control-Allow-Methods", "GET, HEAD, OPTIONS"))
        .with_header(header("Access-Control-Allow-Headers", "*"))
        .with_header(header("Access-Control-Allow-Private-Network", "true"))
        .with_header(header("Access-Control-Max-Age", "600"))
        .with_header(header("Cache-Control", "no-store"));
    let _ = request.respond(response);
}

static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);

/// One request being worked on; leaves the count when dropped.
struct InFlight {
    over_limit: bool,
}

impl InFlight {
    fn enter() -> Self {
        Self {
            over_limit: IN_FLIGHT.fetch_add(1, Ordering::SeqCst) >= MAX_IN_FLIGHT,
        }
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Takes one request off `server` (waiting up to `wait`) and answers it on a
/// thread of its own, since answering may wait for the user. Used by the tests;
/// [`spawn`] interleaves the same call with checking the setting.
fn serve_once(
    server: &tiny_http::Server,
    wait: Duration,
    submit: &Arc<Submit>,
    gate: &Arc<Gate>,
) -> Result<(), ()> {
    match server.recv_timeout(wait) {
        Ok(Some(request)) => {
            // Counted until the request is answered (or never got a thread).
            let slot = InFlight::enter();
            if slot.over_limit {
                let _ = request.respond(
                    tiny_http::Response::from_string("Busy, try again\r\n")
                        .with_status_code(503)
                        .with_header(header("Access-Control-Allow-Origin", "*")),
                );
                return Ok(());
            }
            let (submit, gate) = (submit.clone(), gate.clone());
            let _ = std::thread::Builder::new()
                .name("remote-control-request".into())
                .spawn(move || {
                    let _slot = slot;
                    handle(request, submit.as_ref(), &gate);
                });
            Ok(())
        }
        Ok(None) => Ok(()),
        Err(_) => Err(()),
    }
}

/// Run the listener on a background thread for the life of the process.
///
/// While `enabled()` is true it keeps `addr` bound (retrying every few
/// seconds when the port is taken, e.g. by JOSM); when it turns false the
/// socket is closed. `submit` receives each valid, permitted command and
/// returns `false` when it cannot take it. `gate` decides which requests the
/// user is asked about.
pub fn spawn(
    addr: String,
    enabled: impl Fn() -> bool + Send + 'static,
    submit: impl Fn(Command) -> bool + Send + Sync + 'static,
    gate: Gate,
) {
    let submit: Arc<Submit> = Arc::new(submit);
    let gate = Arc::new(gate);
    let _ = std::thread::Builder::new()
        .name("remote-control".into())
        .spawn(move || {
            let mut server: Option<tiny_http::Server> = None;
            let mut retry_at = Instant::now();
            let mut announced_busy = false;
            loop {
                if !enabled() {
                    if server.take().is_some() {
                        eprintln!("remote control: stopped");
                    }
                    announced_busy = false;
                    set_status(ServerStatus::Off);
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                }
                let Some(s) = server.as_ref() else {
                    if Instant::now() >= retry_at {
                        match tiny_http::Server::http(addr.as_str()) {
                            Ok(s) => {
                                eprintln!("remote control: listening on {addr}");
                                server = Some(s);
                                set_status(ServerStatus::Listening);
                                announced_busy = false;
                            }
                            Err(e) => {
                                if !announced_busy {
                                    eprintln!("remote control: cannot listen on {addr}: {e}");
                                    announced_busy = true;
                                }
                                set_status(ServerStatus::PortInUse);
                                retry_at = Instant::now() + Duration::from_secs(5);
                            }
                        }
                    }
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                };
                if serve_once(s, Duration::from_millis(250), &submit, &gate).is_err() {
                    server = None;
                    retry_at = Instant::now() + Duration::from_secs(5);
                }
            }
        });
}

#[cfg(test)]
mod tests;
