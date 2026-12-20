//! Live sessions: others watch a mapper work in real time — their pointer,
//! their unuploaded edits, chat and sketches on the map — through a relay
//! server ([osm-live](https://github.com/iandees/osm-live), whose
//! `PROTOCOL.md` is the wire protocol; see also `docs/live-sessions.md`).
//!
//! Everything shared is visual only: other people's edits are drawn by
//! [`crate::layers::live_layer::LiveLayer`] and never enter any data layer.
//!
//! This module is the app-independent half: the protocol's types, turning a
//! data layer's pending edits into [`EditFeature`]s ([`edit_features`],
//! [`diff_features`]), the shared [`LiveState`] the layer draws from, and
//! the [`Connection`] thread that keeps the WebSocket open (reconnecting with
//! the same identity) and applies what arrives to the state.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::ErrorKind;
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::http::{HttpClient, HttpRequest, Method};
use crate::layers::diff::diff_osm_data;
use crate::osm::OsmData;

/// The relay used when `OSM_GPUI_LIVE_SERVER` is not set.
pub const DEFAULT_SERVER: &str = "https://live.mapki.com";

/// Where sessions are created: `OSM_GPUI_LIVE_SERVER`, or [`DEFAULT_SERVER`].
pub fn server_url() -> String {
    std::env::var("OSM_GPUI_LIVE_SERVER")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_SERVER.to_string())
        .trim_end_matches('/')
        .to_string()
}

/// `[lon, lat]`, as GeoJSON has it.
pub type LonLat = [f64; 2];

// ---------------------------------------------------------------------------
// Protocol types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OsmUser {
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Peer {
    pub id: String,
    pub name: String,
    pub color: String,
    #[serde(default)]
    pub client: String,
    #[serde(default)]
    pub editor: bool,
    /// Has the host controls (the starter, and anyone they promoted).
    #[serde(default)]
    pub host: bool,
    /// Started the session (holds its host token); cannot be demoted.
    #[serde(default)]
    pub owner: bool,
    #[serde(default)]
    pub online: bool,
    #[serde(default, rename = "osmUser")]
    pub osm_user: Option<OsmUser>,
}

impl Peer {
    /// The peer's colour as `0xRRGGBB`, grey when it is not `#rrggbb`.
    pub fn rgb(&self) -> u32 {
        parse_hex_color(&self.color).unwrap_or(0x888888)
    }
}

/// Colours to pick from, as the web viewer offers them: the server's
/// palette without the ones too light to see on the map.
pub const PEER_COLORS: [&str; 12] = [
    "#e6194b", "#f58231", "#9a6324", "#808000", "#3cb44b", "#469990", "#42d4f4", "#4363d8",
    "#000075", "#911eb4", "#f032e6", "#800000",
];

/// `#rrggbb` (or `#rgb`) as `0xRRGGBB`.
pub fn parse_hex_color(s: &str) -> Option<u32> {
    let hex = s.strip_prefix('#')?;
    match hex.len() {
        6 => u32::from_str_radix(hex, 16).ok(),
        3 => {
            let v = u32::from_str_radix(hex, 16).ok()?;
            let (r, g, b) = ((v >> 8) & 0xf, (v >> 4) & 0xf, v & 0xf);
            Some((r * 17) << 16 | (g * 17) << 8 | (b * 17))
        }
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct View {
    /// `[west, south, east, north]`.
    pub bbox: [f64; 4],
    pub zoom: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Geometry {
    Point {
        coordinates: LonLat,
    },
    LineString {
        coordinates: Vec<LonLat>,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EditStatus {
    Created,
    Modified,
    Deleted,
}

/// One changed element, as others see it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EditFeature {
    /// `n`/`w`/`r` and the id, e.g. `w-3`; see [`element_key`].
    pub k: String,
    pub s: EditStatus,
    #[serde(default)]
    pub tags: BTreeMap<String, String>,
    #[serde(default)]
    pub g: Option<Geometry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DrawingKind {
    Stroke,
    Arrow,
    Pin,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Drawing {
    pub id: String,
    #[serde(default)]
    pub from: String,
    pub kind: DrawingKind,
    pub coords: Vec<LonLat>,
    pub color: String,
    pub width: f32,
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: String,
    pub from: String,
    pub ts: i64,
    pub text: String,
    #[serde(default = "chat_kind")]
    pub kind: String,
}

fn chat_kind() -> String {
    "chat".to_string()
}

/// A photo someone posted from the field, pinned to the map. Its image is
/// at [`LiveState::photo_url`].
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Photo {
    pub id: String,
    pub from: String,
    #[serde(default)]
    pub ts: i64,
    pub at: LonLat,
    #[serde(default)]
    pub caption: Option<String>,
    #[serde(default)]
    pub w: u32,
    #[serde(default)]
    pub h: u32,
}

/// Where a peer's device is, while they share it (a phone in the field).
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct Location {
    pub at: LonLat,
    /// Horizontal accuracy in metres, if the device knows it.
    #[serde(default)]
    pub acc: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default, rename = "createdAt")]
    pub created_at: i64,
    /// Newcomers are refused.
    #[serde(default)]
    pub locked: bool,
    /// Newcomers need a passcode (which is never sent).
    #[serde(default)]
    pub passcode: bool,
}

/// The whole session state, sent on joining.
#[derive(Debug, Clone, Deserialize)]
pub struct Welcome {
    #[serde(rename = "self")]
    pub me: String,
    #[serde(default)]
    pub session: SessionInfo,
    #[serde(default)]
    pub peers: Vec<Peer>,
    #[serde(default)]
    pub edits: HashMap<String, Vec<EditFeature>>,
    #[serde(default)]
    pub drawings: Vec<Drawing>,
    #[serde(default)]
    pub chat: Vec<ChatMessage>,
    #[serde(default)]
    pub cursors: HashMap<String, Option<LonLat>>,
    #[serde(default)]
    pub views: HashMap<String, View>,
    #[serde(default)]
    pub locations: HashMap<String, Location>,
    #[serde(default)]
    pub photos: Vec<Photo>,
}

/// What the server sends.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "t")]
pub enum ServerMsg {
    #[serde(rename = "welcome")]
    Welcome(Box<Welcome>),
    #[serde(rename = "peer")]
    Peer { peer: Peer },
    #[serde(rename = "cursor")]
    Cursor { from: String, at: Option<LonLat> },
    #[serde(rename = "location")]
    Location { from: String, loc: Option<Location> },
    #[serde(rename = "photo.add")]
    PhotoAdd { photo: Photo },
    #[serde(rename = "photo.remove")]
    PhotoRemove { id: String },
    #[serde(rename = "view")]
    View { from: String, view: View },
    #[serde(rename = "select")]
    Select { from: String, ids: Vec<String> },
    #[serde(rename = "edits.reset")]
    EditsReset {
        from: String,
        features: Vec<EditFeature>,
    },
    #[serde(rename = "edits.patch")]
    EditsPatch {
        from: String,
        #[serde(default)]
        put: Vec<EditFeature>,
        #[serde(default)]
        del: Vec<String>,
    },
    #[serde(rename = "chat")]
    Chat { msg: ChatMessage },
    #[serde(rename = "draw.add")]
    DrawAdd { drawing: Drawing },
    #[serde(rename = "draw.remove")]
    DrawRemove { id: String },
    #[serde(rename = "draw.clear")]
    DrawClear { from: String, mine: bool },
    #[serde(rename = "error")]
    Error {
        #[serde(default)]
        code: String,
        #[serde(default)]
        message: String,
    },
    #[serde(rename = "session.end")]
    SessionEnd,
    /// A host banned `peer`: they and everything of theirs are gone.
    #[serde(rename = "peer.banned")]
    PeerBanned { peer: String },
    #[serde(rename = "session.settings")]
    SessionSettings {
        #[serde(default)]
        locked: bool,
        #[serde(default)]
        passcode: bool,
    },
    #[serde(other)]
    Unknown,
}

/// What a client sends.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "t")]
pub enum ClientMsg {
    #[serde(rename = "hello")]
    Hello {
        name: String,
        client: String,
        key: String,
        editor: bool,
        #[serde(rename = "hostToken", skip_serializing_if = "Option::is_none")]
        host_token: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        passcode: Option<String>,
        #[serde(rename = "osmUser", skip_serializing_if = "Option::is_none")]
        osm_user: Option<OsmUser>,
    },
    #[serde(rename = "cursor")]
    Cursor { at: Option<LonLat> },
    #[serde(rename = "view")]
    View { view: View },
    #[serde(rename = "select")]
    Select { ids: Vec<String> },
    #[serde(rename = "edits.reset")]
    EditsReset { features: Vec<EditFeature> },
    #[serde(rename = "edits.patch")]
    EditsPatch {
        put: Vec<EditFeature>,
        del: Vec<String>,
    },
    #[serde(rename = "uploaded")]
    Uploaded { changeset: u64, count: usize },
    #[serde(rename = "chat")]
    Chat { text: String },
    #[serde(rename = "draw.add")]
    DrawAdd { drawing: Drawing },
    #[serde(rename = "draw.remove")]
    DrawRemove { id: String },
    #[serde(rename = "draw.clear")]
    DrawClear { mine: bool },
    /// Change this peer's name and, if given, colour (`#rrggbb`).
    #[serde(rename = "rename")]
    Rename {
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        color: Option<String>,
    },
    /// Take a photo off the map (its poster, or a host).
    #[serde(rename = "photo.remove")]
    PhotoRemove { id: String },
    // Host controls.
    #[serde(rename = "kick")]
    Kick { peer: String },
    #[serde(rename = "ban")]
    Ban { peer: String },
    #[serde(rename = "promote")]
    Promote { peer: String },
    #[serde(rename = "demote")]
    Demote { peer: String },
    #[serde(rename = "end")]
    End,
    /// Lock the session to newcomers, or unlock it. (The passcode is set
    /// when the session is made and never changes.)
    #[serde(rename = "session.set")]
    SessionSet { locked: bool },
}

/// The server's rate classes for what a client sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RateClass {
    /// Cursor and view: burst 60, 40 a second.
    Presence,
    /// Chat and `uploaded`: burst 5, one every two seconds.
    Chat,
    /// Everything else: burst 60, 20 a second.
    Other,
}

impl ClientMsg {
    /// Edit messages describe a state that a reconnect replaces with a fresh
    /// `edits.reset`, so any still queued then are dropped.
    fn is_edits(&self) -> bool {
        matches!(
            self,
            ClientMsg::EditsReset { .. } | ClientMsg::EditsPatch { .. }
        )
    }

    fn rate_class(&self) -> RateClass {
        match self {
            ClientMsg::Cursor { .. } | ClientMsg::View { .. } => RateClass::Presence,
            ClientMsg::Chat { .. } | ClientMsg::Uploaded { .. } => RateClass::Chat,
            _ => RateClass::Other,
        }
    }
}

/// A token bucket: `burst` at most, refilled at `per_sec`. The server
/// limits each socket this way; keeping under its limits means nothing
/// sent is dropped and the socket is never closed for flooding.
#[derive(Debug, Clone)]
pub struct RateBucket {
    burst: f64,
    per_sec: f64,
    tokens: f64,
    at: Instant,
}

impl RateBucket {
    pub fn new(burst: f64, per_sec: f64) -> Self {
        Self {
            burst,
            per_sec,
            tokens: burst,
            at: Instant::now(),
        }
    }

    /// The server's chat limit: a burst of 5, then one every two seconds.
    pub fn chat() -> Self {
        Self::new(5.0, 0.5)
    }

    fn refill(&mut self, now: Instant) {
        let secs = now.saturating_duration_since(self.at).as_secs_f64();
        self.tokens = (self.tokens + secs * self.per_sec).min(self.burst);
        self.at = now;
    }

    /// Take one token at `now`, if there is one.
    pub fn take_at(&mut self, now: Instant) -> bool {
        self.refill(now);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }

    pub fn take(&mut self) -> bool {
        self.take_at(Instant::now())
    }
}

// ---------------------------------------------------------------------------
// Edit features
// ---------------------------------------------------------------------------

/// The protocol key of an element: `n`/`w`/`r`, the id, and `suffix` (empty
/// for the first data layer; `@2`… keeps two layers' new ids apart).
pub fn element_key(kind: char, id: i64, suffix: &str) -> String {
    format!("{kind}{id}{suffix}")
}

fn tags_of(tags: &crate::tags::Tags) -> BTreeMap<String, String> {
    tags.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
}

fn way_line(data: &OsmData, nodes: &[crate::ids::NodeId]) -> Option<Geometry> {
    let coordinates: Vec<LonLat> = nodes
        .iter()
        .filter_map(|n| data.nodes.get(n).map(|n| [n.lon, n.lat]))
        .collect();
    (coordinates.len() >= 2).then_some(Geometry::LineString { coordinates })
}

/// Every pending change between `original` (the server's copy) and
/// `current`, as the features others draw. See "Edits" in osm-live's
/// `PROTOCOL.md` for what is included.
pub fn edit_features(original: &OsmData, current: &OsmData, suffix: &str) -> Vec<EditFeature> {
    let diff = diff_osm_data(original, current);
    let mut out = Vec::new();

    // Nodes whose position is new: parents of these changed shape.
    let mut moved: HashSet<crate::ids::NodeId> = diff.created_nodes.iter().map(|n| n.id).collect();
    for n in &diff.modified_nodes {
        if let Some(o) = original.nodes.get(&n.id) {
            if o.lat != n.lat || o.lon != n.lon {
                moved.insert(n.id);
            }
        }
    }

    let mut sent: Vec<(&crate::osm::OsmWay, EditStatus)> = Vec::new();
    sent.extend(diff.created_ways.iter().map(|w| (w, EditStatus::Created)));
    sent.extend(diff.modified_ways.iter().map(|w| (w, EditStatus::Modified)));
    if !moved.is_empty() {
        let way_ids: HashSet<crate::ids::WayId> = sent.iter().map(|(w, _)| w.id).collect();
        let mut reshaped: Vec<&crate::osm::OsmWay> = current
            .ways
            .values()
            .filter(|w| !way_ids.contains(&w.id) && w.nodes.iter().any(|n| moved.contains(n)))
            .collect();
        reshaped.sort_by_key(|w| w.id);
        sent.extend(reshaped.into_iter().map(|w| (w, EditStatus::Modified)));
    }
    let mut in_sent_way: HashSet<crate::ids::NodeId> = HashSet::new();
    for (way, s) in sent {
        in_sent_way.extend(way.nodes.iter().copied());
        out.push(EditFeature {
            k: element_key('w', way.id.get(), suffix),
            s,
            tags: tags_of(&way.tags),
            g: way_line(current, &way.nodes),
        });
    }
    for (id, _) in &diff.deleted_way_ids {
        if let Some(w) = original.ways.get(id) {
            out.push(EditFeature {
                k: element_key('w', id.get(), suffix),
                s: EditStatus::Deleted,
                tags: tags_of(&w.tags),
                g: way_line(original, &w.nodes),
            });
        }
    }

    let point = |n: &crate::osm::OsmNode| {
        Some(Geometry::Point {
            coordinates: [n.lon, n.lat],
        })
    };
    for (nodes, s) in [
        (&diff.created_nodes, EditStatus::Created),
        (&diff.modified_nodes, EditStatus::Modified),
    ] {
        for n in nodes {
            // An untagged vertex shows through its way; on its own (a moved
            // or new lone node, or a moved vertex of an unchanged way that
            // was not sent) it is sent.
            if n.tags.is_empty() && in_sent_way.contains(&n.id) {
                continue;
            }
            if n.tags.is_empty() && s == EditStatus::Modified && !moved.contains(&n.id) {
                continue;
            }
            out.push(EditFeature {
                k: element_key('n', n.id.get(), suffix),
                s,
                tags: tags_of(&n.tags),
                g: point(n),
            });
        }
    }
    for (id, _) in &diff.deleted_node_ids {
        if let Some(n) = original.nodes.get(id) {
            if n.tags.is_empty() {
                continue;
            }
            out.push(EditFeature {
                k: element_key('n', id.get(), suffix),
                s: EditStatus::Deleted,
                tags: tags_of(&n.tags),
                g: point(n),
            });
        }
    }

    for (rels, s) in [
        (&diff.created_relations, EditStatus::Created),
        (&diff.modified_relations, EditStatus::Modified),
    ] {
        for r in rels {
            out.push(EditFeature {
                k: element_key('r', r.id.get(), suffix),
                s,
                tags: tags_of(&r.tags),
                g: None,
            });
        }
    }
    for (id, _) in &diff.deleted_relation_ids {
        let tags = original
            .relations
            .iter()
            .find(|r| r.id == *id)
            .map(|r| tags_of(&r.tags))
            .unwrap_or_default();
        out.push(EditFeature {
            k: element_key('r', id.get(), suffix),
            s: EditStatus::Deleted,
            tags,
            g: None,
        });
    }
    out
}

/// The most edit features the server keeps for one peer; it refuses a set
/// any bigger.
pub const MAX_EDIT_FEATURES: usize = 20_000;

/// How big an edits frame may get: the server refuses frames over 512 KiB,
/// so this leaves room for the frame's own fields.
const MAX_EDITS_FRAME_BYTES: usize = 400 * 1024;

/// An edits message as frames the server accepts: the first carries the
/// reset (or the patch's deletions), and features that would make it too
/// big follow in patches of their own.
fn edits_frames(reset: bool, put: Vec<EditFeature>, del: Vec<String>) -> Vec<ClientMsg> {
    let mut chunks: Vec<Vec<EditFeature>> = vec![Vec::new()];
    let mut size = del.iter().map(|k| k.len() + 3).sum::<usize>();
    for f in put {
        let len = serde_json::to_string(&f).map_or(0, |s| s.len()) + 1;
        if size + len > MAX_EDITS_FRAME_BYTES && !chunks.last().unwrap().is_empty() {
            chunks.push(Vec::new());
            size = 0;
        }
        size += len;
        chunks.last_mut().unwrap().push(f);
    }
    let mut chunks = chunks.into_iter();
    let first = chunks.next().unwrap_or_default();
    let mut frames = vec![if reset {
        ClientMsg::EditsReset { features: first }
    } else {
        ClientMsg::EditsPatch { put: first, del }
    }];
    frames.extend(chunks.map(|put| ClientMsg::EditsPatch {
        put,
        del: Vec::new(),
    }));
    frames
}

/// What changed from `prev` (keyed by `k`) to `next`: the features to put
/// and the keys to delete.
pub fn diff_features(
    prev: &HashMap<String, EditFeature>,
    next: &[EditFeature],
) -> (Vec<EditFeature>, Vec<String>) {
    let put: Vec<EditFeature> = next
        .iter()
        .filter(|f| prev.get(&f.k) != Some(f))
        .cloned()
        .collect();
    let keys: HashSet<&str> = next.iter().map(|f| f.k.as_str()).collect();
    let mut del: Vec<String> = prev
        .keys()
        .filter(|k| !keys.contains(k.as_str()))
        .cloned()
        .collect();
    del.sort();
    (put, del)
}

// ---------------------------------------------------------------------------
// Shared state
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Connecting,
    Connected,
    /// Lost; trying again.
    Reconnecting(String),
    /// The host ended it.
    Ended,
    /// The session is private: it wants a passcode (`wrong`: the one sent
    /// was not it). The connection has stopped; join again with one.
    NeedsPasscode {
        wrong: bool,
    },
    /// The server turned this client away for good, for `Refusal`.
    Refused(Refusal),
    /// Refused for good (the session does not exist, …).
    Failed(String),
}

/// Why the server closed the socket for good (its close codes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// 4002: a host removed (kicked or banned) this client.
    Removed,
    /// 4004: the session is locked to newcomers.
    Locked,
    /// 4005: the session is full.
    Full,
    /// 4008: this client sent too much too fast.
    TooFast,
}

/// What a WebSocket close code means for the connection.
#[derive(Debug, Clone, PartialEq)]
enum CloseMeaning {
    /// Try again (a network hiccup, a server restart, 4000).
    Reconnect,
    Ended,
    NeedsPasscode,
    Refused(Refusal),
}

fn close_meaning(code: Option<u16>) -> CloseMeaning {
    match code {
        Some(4001) => CloseMeaning::Ended,
        Some(4002) => CloseMeaning::Refused(Refusal::Removed),
        Some(4003) => CloseMeaning::NeedsPasscode,
        Some(4004) => CloseMeaning::Refused(Refusal::Locked),
        Some(4005) => CloseMeaning::Refused(Refusal::Full),
        Some(4008) => CloseMeaning::Refused(Refusal::TooFast),
        _ => CloseMeaning::Reconnect,
    }
}

/// A remote pointer: where, and when it last moved.
#[derive(Debug, Clone, Copy)]
pub struct Cursor {
    pub at: LonLat,
    pub seen: Instant,
}

/// Everything known about the session, shared between the connection
/// thread (which applies what arrives), the map layer (which draws it) and
/// the UI.
#[derive(Debug)]
pub struct LiveState {
    pub status: Status,
    pub session_id: String,
    pub server: String,
    pub host_token: Option<String>,
    /// The session's passcode, when this client knows it (it started the
    /// session, joined with it, or set it). It goes in the shared link.
    pub passcode: Option<String>,
    /// Whether newcomers need a passcode, as the server last said.
    pub private: bool,
    /// Whether the session is locked to newcomers.
    pub locked: bool,
    /// This client's peer id, once welcomed.
    pub me: Option<String>,
    pub title: Option<String>,
    pub peers: Vec<Peer>,
    /// Each peer's edit features, by key.
    pub edits: HashMap<String, HashMap<String, EditFeature>>,
    pub cursors: HashMap<String, Cursor>,
    pub views: HashMap<String, View>,
    pub selections: HashMap<String, Vec<String>>,
    pub drawings: Vec<Drawing>,
    pub chat: Vec<ChatMessage>,
    /// Others' shared device locations.
    pub locations: HashMap<String, Location>,
    /// Photos pinned to the map, oldest first.
    pub photos: Vec<Photo>,
    /// Their thumbnails, as they arrive (the app fetches them).
    pub thumbs: HashMap<String, Arc<gpui::RenderImage>>,
    /// Chat messages from others not yet seen.
    pub unread: usize,
    /// What this client last published, for patches and for the reset sent
    /// after every (re)connect.
    pub published: HashMap<String, EditFeature>,
    /// How many changes this mapper has when that is more than others are
    /// sent ([`MAX_EDIT_FEATURES`]).
    pub edits_over_limit: Option<usize>,
    /// The last error the server reported.
    pub last_error: Option<String>,
    /// This client's drawing in progress (not sent until it is done).
    pub draft: Option<Drawing>,
    /// Bumped on every change, so a view can tell it needs repainting.
    pub revision: u64,
}

impl LiveState {
    pub fn new(session_id: String, server: String) -> Self {
        Self {
            status: Status::Connecting,
            session_id,
            server,
            host_token: None,
            passcode: None,
            private: false,
            locked: false,
            me: None,
            title: None,
            peers: Vec::new(),
            edits: HashMap::new(),
            cursors: HashMap::new(),
            views: HashMap::new(),
            selections: HashMap::new(),
            drawings: Vec::new(),
            chat: Vec::new(),
            locations: HashMap::new(),
            photos: Vec::new(),
            thumbs: HashMap::new(),
            unread: 0,
            published: HashMap::new(),
            edits_over_limit: None,
            last_error: None,
            draft: None,
            revision: 0,
        }
    }

    pub fn peer(&self, id: &str) -> Option<&Peer> {
        self.peers.iter().find(|p| p.id == id)
    }

    pub fn is_me(&self, id: &str) -> bool {
        self.me.as_deref() == Some(id)
    }

    fn my_peer(&self) -> Option<&Peer> {
        self.me.as_deref().and_then(|me| self.peer(me))
    }

    /// Whether this client has the host controls: what the server says
    /// once welcomed, else whether it holds the host token.
    pub fn is_host(&self) -> bool {
        self.my_peer().map_or(self.host_token.is_some(), |p| p.host)
    }

    /// Whether this client started the session (it may demote hosts).
    pub fn is_owner(&self) -> bool {
        self.my_peer()
            .map_or(self.host_token.is_some(), |p| p.owner)
    }

    /// The others who are here now.
    pub fn others_online(&self) -> impl Iterator<Item = &Peer> {
        self.peers
            .iter()
            .filter(move |p| p.online && !self.is_me(&p.id))
    }

    /// The link to share: the viewer page, with the passcode in its
    /// fragment when the session has one and this client knows it.
    pub fn share_link(&self) -> String {
        let passcode = self.passcode.as_deref().filter(|_| self.private);
        share_link(&self.server, &self.session_id, passcode)
    }

    /// Drop peer `id` and everything of theirs (they were banned).
    fn forget_peer(&mut self, id: &str) {
        self.peers.retain(|p| p.id != id);
        self.edits.remove(id);
        self.cursors.remove(id);
        self.views.remove(id);
        self.selections.remove(id);
        self.locations.remove(id);
        self.drawings.retain(|d| d.from != id);
        self.chat.retain(|m| m.from != id);
        let gone: Vec<String> = self
            .photos
            .iter()
            .filter(|p| p.from == id)
            .map(|p| p.id.clone())
            .collect();
        self.photos.retain(|p| p.from != id);
        for photo in gone {
            self.thumbs.remove(&photo);
        }
    }

    /// Where photo `id`'s image is; `thumb` for the small one.
    pub fn photo_url(&self, id: &str, thumb: bool) -> String {
        format!(
            "{}/api/sessions/{}/photos/{id}{}",
            self.server,
            self.session_id,
            if thumb { "?thumb" } else { "" }
        )
    }

    pub fn photo(&self, id: &str) -> Option<&Photo> {
        self.photos.iter().find(|p| p.id == id)
    }

    /// Apply one message from the server.
    pub fn apply(&mut self, msg: ServerMsg) {
        self.revision += 1;
        match msg {
            ServerMsg::Welcome(w) => {
                let Welcome {
                    me,
                    session,
                    peers,
                    edits,
                    drawings,
                    chat,
                    cursors,
                    views,
                    locations,
                    photos,
                } = *w;
                self.thumbs
                    .retain(|id, _| photos.iter().any(|p| &p.id == id));
                self.photos = photos;
                self.locations = locations;
                self.status = Status::Connected;
                self.me = Some(me);
                self.title = session.title;
                self.private = session.passcode;
                self.locked = session.locked;
                self.last_error = None;
                self.peers = peers;
                self.edits = edits
                    .into_iter()
                    .map(|(p, fs)| (p, fs.into_iter().map(|f| (f.k.clone(), f)).collect()))
                    .collect();
                self.drawings = drawings;
                self.chat = chat;
                let now = Instant::now();
                self.cursors = cursors
                    .into_iter()
                    .filter_map(|(p, at)| at.map(|at| (p, Cursor { at, seen: now })))
                    .collect();
                self.views = views;
            }
            ServerMsg::Peer { peer } => {
                if !peer.online {
                    self.cursors.remove(&peer.id);
                    self.locations.remove(&peer.id);
                }
                match self.peers.iter_mut().find(|p| p.id == peer.id) {
                    Some(p) => *p = peer,
                    None => self.peers.push(peer),
                }
            }
            ServerMsg::Cursor { from, at } => match at {
                Some(at) => {
                    self.cursors.insert(
                        from,
                        Cursor {
                            at,
                            seen: Instant::now(),
                        },
                    );
                }
                None => {
                    self.cursors.remove(&from);
                }
            },
            ServerMsg::PhotoAdd { photo } => {
                self.photos.retain(|p| p.id != photo.id);
                self.photos.push(photo);
            }
            ServerMsg::PhotoRemove { id } => {
                self.photos.retain(|p| p.id != id);
                self.thumbs.remove(&id);
            }
            ServerMsg::Location { from, loc } => match loc {
                Some(loc) => {
                    self.locations.insert(from, loc);
                }
                None => {
                    self.locations.remove(&from);
                }
            },
            ServerMsg::View { from, view } => {
                self.views.insert(from, view);
            }
            ServerMsg::Select { from, ids } => {
                self.selections.insert(from, ids);
            }
            ServerMsg::EditsReset { from, features } => {
                self.edits.insert(
                    from,
                    features.into_iter().map(|f| (f.k.clone(), f)).collect(),
                );
            }
            ServerMsg::EditsPatch { from, put, del } => {
                let set = self.edits.entry(from).or_default();
                for k in del {
                    set.remove(&k);
                }
                for f in put {
                    set.insert(f.k.clone(), f);
                }
            }
            ServerMsg::Chat { msg } => {
                if !self.is_me(&msg.from) {
                    self.unread += 1;
                }
                self.chat.push(msg);
                if self.chat.len() > 500 {
                    self.chat.drain(..self.chat.len() - 500);
                }
            }
            ServerMsg::DrawAdd { drawing } => {
                self.drawings.retain(|d| d.id != drawing.id);
                self.drawings.push(drawing);
            }
            ServerMsg::DrawRemove { id } => self.drawings.retain(|d| d.id != id),
            ServerMsg::DrawClear { from, mine } => {
                if mine {
                    self.drawings.retain(|d| d.from != from);
                } else {
                    self.drawings.clear();
                }
            }
            ServerMsg::Error { code, message } => {
                self.last_error = Some(if message.is_empty() { code } else { message });
            }
            ServerMsg::SessionEnd => self.status = Status::Ended,
            ServerMsg::PeerBanned { peer } => self.forget_peer(&peer),
            ServerMsg::SessionSettings { locked, .. } => self.locked = locked,
            ServerMsg::Unknown => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Creating and ending sessions
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
pub struct Created {
    pub id: String,
    #[serde(rename = "hostToken")]
    pub host_token: String,
    /// The link to share: it carries the passcode in its fragment.
    #[serde(rename = "viewUrl")]
    pub view_url: String,
    #[serde(rename = "wsUrl")]
    pub ws_url: String,
    /// What newcomers must send; `None` for a session anyone with the link
    /// can join (and from servers older than passcodes).
    #[serde(default)]
    pub passcode: Option<String>,
}

/// `POST /api/sessions` on `server`.
pub fn create_session(
    http: &dyn HttpClient,
    server: &str,
    title: Option<&str>,
) -> Result<Created, String> {
    let body = serde_json::json!({ "title": title }).to_string();
    let req = HttpRequest::with_text(Method::Post, format!("{server}/api/sessions"), Some(body))
        .header("Content-Type", "application/json");
    let resp = http.request(req).map_err(|e| format!("{e:?}"))?;
    serde_json::from_slice(&resp.body).map_err(|e| format!("unexpected reply: {e}"))
}

/// `DELETE /api/sessions/:id`, as the host.
pub fn end_session(
    http: &dyn HttpClient,
    server: &str,
    id: &str,
    host_token: &str,
) -> Result<(), String> {
    let req = HttpRequest::with_text(Method::Delete, format!("{server}/api/sessions/{id}"), None)
        .bearer(host_token);
    http.request(req).map(|_| ()).map_err(|e| format!("{e:?}"))
}

/// A session link, taken apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionLink {
    /// `scheme://host`.
    pub server: String,
    pub id: String,
    /// From the fragment's `p=`: the session's passcode.
    pub passcode: Option<String>,
    /// From the fragment's `host=` (the starter's own link).
    pub host_token: Option<String>,
}

/// A pasted session link (`https://host/s/<id>`, with or without a trailing
/// slash, query or fragment). The fragment may carry the passcode
/// (`#p=…`) and the host token (`#host=…&p=…`).
pub fn parse_session_link(link: &str) -> Option<SessionLink> {
    let link = link.trim();
    let (scheme, rest) = link.split_once("://")?;
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let (rest, fragment) = match rest.split_once('#') {
        Some((r, f)) => (r, f),
        None => (rest, ""),
    };
    let rest = rest.split('?').next()?;
    let (host, path) = rest.split_once('/')?;
    let id = path.strip_prefix("s/")?.trim_end_matches('/');
    let valid = !host.is_empty()
        && (8..=64).contains(&id.len())
        && id.chars().all(|c| c.is_ascii_alphanumeric());
    if !valid {
        return None;
    }
    let mut passcode = None;
    let mut host_token = None;
    for pair in fragment.split('&') {
        let Some((k, v)) = pair.split_once('=') else {
            continue;
        };
        // As the web viewer reads it (URLSearchParams): `+` is a space.
        let spaced = v.replace('+', " ");
        let Ok(v) = urlencoding::decode(&spaced) else {
            continue;
        };
        let printable = |s: &str| s.chars().all(|c| !c.is_control());
        match k {
            "p" if !v.is_empty() && v.chars().count() <= 64 && printable(&v) => {
                passcode = Some(v.into_owned());
            }
            "host"
                if !v.is_empty() && v.len() <= 256 && v.chars().all(|c| c.is_ascii_graphic()) =>
            {
                host_token = Some(v.into_owned());
            }
            _ => {}
        }
    }
    Some(SessionLink {
        server: format!("{scheme}://{host}"),
        id: id.to_string(),
        passcode,
        host_token,
    })
}

/// The viewer link of session `id` on `server`, with `passcode` in its
/// fragment (as the server writes it) when there is one.
pub fn share_link(server: &str, id: &str, passcode: Option<&str>) -> String {
    match passcode {
        Some(p) => format!("{server}/s/{id}#p={}", urlencoding::encode(p)),
        None => format!("{server}/s/{id}"),
    }
}

/// `link` without its fragment, where the passcode and host token go: what
/// may be shown or logged.
pub fn link_without_secrets(link: &str) -> &str {
    link.split('#').next().unwrap_or(link)
}

/// The socket URL of session `id` on `server`.
pub fn ws_url(server: &str, id: &str) -> String {
    let ws = if let Some(rest) = server.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = server.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        server.to_string()
    };
    format!("{ws}/api/sessions/{id}/ws")
}

/// A random secret for `hello.key`.
pub fn new_client_key() -> String {
    (0..32)
        .map(|_| char::from_digit(rand::random::<u32>() % 36, 36).unwrap())
        .collect()
}

// ---------------------------------------------------------------------------
// Sessions joined before
// ---------------------------------------------------------------------------

/// What this app keeps about a session it has been in, so coming back (after
/// leaving, or a restart) is the same person: the same `key` (so the same
/// peer, colour and stored edits), the host token (so the starter is host
/// again) and the passcode (for the link it shares). All three are secrets,
/// so the file is owner-only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedSession {
    pub server: String,
    pub id: String,
    pub key: String,
    #[serde(default)]
    pub host_token: Option<String>,
    #[serde(default)]
    pub passcode: Option<String>,
    /// The name chosen in the session, if it was changed there.
    #[serde(default)]
    pub name: Option<String>,
    /// When it was last joined, ms since the epoch.
    #[serde(default)]
    pub used: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct SavedSessions {
    #[serde(default)]
    sessions: Vec<SavedSession>,
}

/// How long a session is remembered after it was last joined. The server
/// deletes a session a day after the last person leaves.
const REMEMBER_FOR_MS: i64 = 3 * 24 * 60 * 60 * 1000;

fn saved_sessions_path() -> Option<std::path::PathBuf> {
    crate::persist::config_file("live-sessions.json")
}

/// Run `f` on the remembered sessions: read once from disk, then changed
/// here and written through. Where nothing may touch the saved state (every
/// test) they live on the calling thread only, so tests running side by
/// side do not see each other's.
fn with_saved_sessions<R>(f: impl FnOnce(&mut SavedSessions) -> R) -> R {
    if crate::persist::policy() == crate::persist::Policy::Disabled {
        thread_local! {
            static LOCAL: std::cell::RefCell<SavedSessions> = Default::default();
        }
        return LOCAL.with(|s| f(&mut s.borrow_mut()));
    }
    static SAVED: std::sync::OnceLock<Mutex<SavedSessions>> = std::sync::OnceLock::new();
    let saved = SAVED.get_or_init(|| {
        Mutex::new(
            saved_sessions_path()
                .map(|p| crate::persist::load_json(&p, "live sessions"))
                .unwrap_or_default(),
        )
    });
    f(&mut saved.lock().unwrap())
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn store_saved_sessions(saved: &SavedSessions) {
    if let Some(path) = saved_sessions_path() {
        if let Err(e) = crate::persist::save_json(
            &path,
            saved,
            crate::persist::WriteOpts::new().restrict_permissions(),
        ) {
            eprintln!("live sessions: save failed: {e}");
        }
    }
}

/// `list` with `entry` put in place of any entry for the same session, and
/// sessions not joined for a while dropped.
fn with_saved(mut list: Vec<SavedSession>, entry: SavedSession, now: i64) -> Vec<SavedSession> {
    list.retain(|s| {
        !(s.server == entry.server && s.id == entry.id) && now - s.used < REMEMBER_FOR_MS
    });
    list.push(entry);
    list
}

/// What this app kept about session `id` on `server`, if it has been in it
/// lately.
pub fn saved_session(server: &str, id: &str) -> Option<SavedSession> {
    let now = now_ms();
    with_saved_sessions(|saved| {
        saved
            .sessions
            .iter()
            .find(|s| s.server == server && s.id == id && now - s.used < REMEMBER_FOR_MS)
            .cloned()
    })
}

/// Keep `entry` (replacing what was kept for that session).
pub fn remember_session(mut entry: SavedSession) {
    let now = now_ms();
    entry.used = now;
    with_saved_sessions(|saved| {
        saved.sessions = with_saved(std::mem::take(&mut saved.sessions), entry, now);
        store_saved_sessions(saved);
    });
}

/// Forget session `id` on `server` (it ended).
pub fn forget_session(server: &str, id: &str) {
    with_saved_sessions(|saved| {
        let before = saved.sessions.len();
        saved
            .sessions
            .retain(|s| !(s.server == server && s.id == id));
        if saved.sessions.len() != before {
            store_saved_sessions(saved);
        }
    });
}

/// The session this app joined last, if any is still remembered: the Join
/// dialog offers its link.
pub fn last_saved_session() -> Option<SavedSession> {
    let now = now_ms();
    with_saved_sessions(|saved| {
        saved
            .sessions
            .iter()
            .filter(|s| now - s.used < REMEMBER_FOR_MS)
            .max_by_key(|s| s.used)
            .cloned()
    })
}

// ---------------------------------------------------------------------------
// The connection
// ---------------------------------------------------------------------------

/// Who this client says it is, sent in every `hello`.
#[derive(Debug, Clone)]
pub struct Identity {
    pub name: String,
    pub key: String,
    pub editor: bool,
    pub osm_user: Option<OsmUser>,
    /// The session's passcode, for a newcomer to a private session.
    pub passcode: Option<String>,
}

/// Called (from the connection thread) whenever the shared state changed.
pub type Notify = Arc<dyn Fn() + Send + Sync>;

/// What the app hands the connection thread.
enum Out {
    Msg(ClientMsg),
    /// Send what is queued, then disconnect.
    Close,
}

/// The open session: a background thread that owns the socket.
pub struct Connection {
    tx: mpsc::Sender<Out>,
    stop: Arc<AtomicBool>,
    /// Set by [`Self::finish`]: the thread sends what is queued and stops.
    draining: Arc<AtomicBool>,
    pub state: Arc<Mutex<LiveState>>,
    /// An offline connection keeps what is sent here.
    offline: Option<Mutex<mpsc::Receiver<Out>>>,
}

/// How long a finishing connection may take to send its last messages.
const DRAIN_FOR: Duration = Duration::from_secs(3);

/// How long a read waits before the thread looks at its outgoing queue.
const POLL: Duration = Duration::from_millis(30);
const KEEPALIVE: Duration = Duration::from_secs(25);

impl Connection {
    /// Start connecting to `ws_url`; keeps reconnecting until [`Self::close`]
    /// or the session ends.
    pub fn open(
        ws_url: String,
        identity: Identity,
        state: Arc<Mutex<LiveState>>,
        notify: Notify,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let draining = Arc::new(AtomicBool::new(false));
        {
            let state = state.clone();
            let flags = Flags {
                stop: stop.clone(),
                draining: draining.clone(),
            };
            std::thread::Builder::new()
                .name("live-session".into())
                .spawn(move || run(ws_url, identity, state, notify, rx, flags))
                .expect("spawn live-session thread");
        }
        Self {
            tx,
            stop,
            draining,
            state,
            offline: None,
        }
    }

    /// A connection that never connects: what is sent is only kept, for
    /// [`Self::sent`], and no thread runs. For testing the app side, where a
    /// thread waking UI tasks would upset the test executor.
    pub fn offline(state: Arc<Mutex<LiveState>>) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            stop: Arc::new(AtomicBool::new(true)),
            draining: Arc::new(AtomicBool::new(false)),
            state,
            offline: Some(Mutex::new(rx)),
        }
    }

    /// What has been sent on an offline connection since last asked (as
    /// JSON, the way the server would get it); empty for a real one.
    pub fn sent(&self) -> Vec<String> {
        let Some(rx) = &self.offline else {
            return Vec::new();
        };
        rx.lock()
            .unwrap()
            .try_iter()
            .filter_map(|out| match out {
                Out::Msg(msg) => serde_json::to_string(&msg).ok(),
                Out::Close => None,
            })
            .collect()
    }

    pub fn send(&self, msg: ClientMsg) {
        let _ = self.tx.send(Out::Msg(msg));
    }

    /// Send `last` (after anything already queued), then disconnect: for
    /// leaving with a last word, such as handing the session to someone.
    /// Dropping the connection afterwards does not cut that short.
    pub fn finish(&self, last: Vec<ClientMsg>) {
        for msg in last {
            self.send(msg);
        }
        let _ = self.tx.send(Out::Close);
        self.draining.store(true, Ordering::SeqCst);
    }

    /// Publish this client's current edit features: a patch from what was
    /// last published (nothing, when nothing changed).
    pub fn publish_edits(&self, mut features: Vec<EditFeature>) {
        let frames = {
            let mut st = self.state.lock().unwrap();
            // The server keeps at most so many: send the first of them, in
            // key order so the same ones go each time, and say so.
            let total = features.len();
            if total > MAX_EDIT_FEATURES {
                features.sort_by(|a, b| a.k.cmp(&b.k));
                features.truncate(MAX_EDIT_FEATURES);
            }
            let over = (total > MAX_EDIT_FEATURES).then_some(total);
            if st.edits_over_limit != over {
                st.edits_over_limit = over;
                st.revision += 1;
            }
            let (put, del) = diff_features(&st.published, &features);
            if put.is_empty() && del.is_empty() {
                return;
            }
            st.published = features.iter().map(|f| (f.k.clone(), f.clone())).collect();
            // A patch bigger than the whole set goes as a reset.
            if put.len() + del.len() > features.len() {
                edits_frames(true, features, Vec::new())
            } else {
                edits_frames(false, put, del)
            }
        };
        for frame in frames {
            self.send(frame);
        }
    }

    /// Disconnect now; after [`Self::finish`], once its messages are sent
    /// (or a few seconds have passed).
    pub fn close(&self) {
        if !self.draining.load(Ordering::SeqCst) {
            self.stop.store(true, Ordering::SeqCst);
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.close();
    }
}

/// The thread's stop signals.
struct Flags {
    /// Stop now.
    stop: Arc<AtomicBool>,
    /// Send what is queued, then stop.
    draining: Arc<AtomicBool>,
}

impl Flags {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    fn draining(&self) -> bool {
        self.draining.load(Ordering::SeqCst)
    }
}

type Socket = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<TcpStream>>;

fn tcp_of(socket: &mut Socket) -> Option<&TcpStream> {
    use tungstenite::stream::MaybeTlsStream;
    match socket.get_ref() {
        MaybeTlsStream::Plain(s) => Some(s),
        MaybeTlsStream::Rustls(s) => Some(&s.sock),
        _ => None,
    }
}

fn set_status(state: &Mutex<LiveState>, notify: &Notify, status: Status) {
    {
        let mut st = state.lock().unwrap();
        st.status = status;
        st.revision += 1;
    }
    notify();
}

fn run(
    ws_url: String,
    identity: Identity,
    state: Arc<Mutex<LiveState>>,
    notify: Notify,
    rx: mpsc::Receiver<Out>,
    flags: Flags,
) {
    let mut backoff = Duration::from_millis(500);
    // Kept across reconnects, so a reconnect cannot burst past the server's
    // limits either.
    let mut out = Outbox::new();
    while !flags.stopped() && !flags.draining() {
        match tungstenite::connect(ws_url.as_str()) {
            Ok((mut socket, _)) => {
                backoff = Duration::from_millis(500);
                if let Some(tcp) = tcp_of(&mut socket) {
                    let _ = tcp.set_read_timeout(Some(POLL));
                    let _ = tcp.set_nodelay(true);
                }
                let end = session_loop(
                    &mut socket,
                    &identity,
                    &state,
                    &notify,
                    &rx,
                    &flags,
                    &mut out,
                );
                let _ = socket.close(None);
                let _ = socket.flush();
                match end {
                    LoopEnd::Stopped => return,
                    LoopEnd::Closed(CloseMeaning::Ended) => {
                        set_status(&state, &notify, Status::Ended);
                        return;
                    }
                    LoopEnd::Closed(CloseMeaning::NeedsPasscode) => {
                        let wrong = identity.passcode.is_some();
                        set_status(&state, &notify, Status::NeedsPasscode { wrong });
                        return;
                    }
                    LoopEnd::Closed(CloseMeaning::Refused(why)) => {
                        set_status(&state, &notify, Status::Refused(why));
                        return;
                    }
                    LoopEnd::Closed(CloseMeaning::Reconnect) => set_status(
                        &state,
                        &notify,
                        Status::Reconnecting("the server closed the connection".into()),
                    ),
                    LoopEnd::Lost(why) => {
                        set_status(&state, &notify, Status::Reconnecting(why));
                    }
                }
            }
            Err(tungstenite::Error::Http(resp)) if resp.status().as_u16() == 404 => {
                set_status(
                    &state,
                    &notify,
                    Status::Failed("This live session does not exist or has ended.".into()),
                );
                return;
            }
            Err(e) => set_status(&state, &notify, Status::Reconnecting(e.to_string())),
        }
        // Wait before trying again, still watching for `close`.
        let until = Instant::now() + backoff;
        while Instant::now() < until {
            if flags.stopped() || flags.draining() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        backoff = (backoff * 2).min(Duration::from_secs(15));
    }
}

enum LoopEnd {
    Stopped,
    /// The server closed the socket, with a code that says what to do.
    Closed(CloseMeaning),
    Lost(String),
}

fn send_now(socket: &mut Socket, msg: &ClientMsg) -> Result<(), tungstenite::Error> {
    let text = serde_json::to_string(msg).expect("client messages serialize");
    socket.send(tungstenite::Message::text(text))
}

/// What waits to be sent: one queue per rate class, each let out no faster
/// than the server allows that class, so nothing is dropped there and the
/// socket is never closed for flooding.
struct Outbox {
    queues: [VecDeque<ClientMsg>; 3],
    buckets: [RateBucket; 3],
    /// The app asked to disconnect once the queues are empty.
    close: bool,
    /// The latest view and selection the app gave, said again after a
    /// reconnect: the server forgets them when the socket drops, and the
    /// app only sends them when they change.
    last_view: Option<ClientMsg>,
    last_select: Option<ClientMsg>,
}

impl Outbox {
    fn new() -> Self {
        Self {
            queues: Default::default(),
            buckets: [
                RateBucket::new(60.0, 40.0),
                RateBucket::chat(),
                RateBucket::new(60.0, 20.0),
            ],
            close: false,
            last_view: None,
            last_select: None,
        }
    }

    /// After a reconnect's `welcome`: queue the view and selection again,
    /// unless newer ones are queued already.
    fn resend_presence(&mut self) {
        for msg in [self.last_view.clone(), self.last_select.clone()]
            .into_iter()
            .flatten()
        {
            let kind = std::mem::discriminant(&msg);
            let queued = self.queues[Self::slot(msg.rate_class())]
                .iter()
                .any(|m| std::mem::discriminant(m) == kind);
            if !queued {
                self.push(msg);
            }
        }
    }

    fn slot(class: RateClass) -> usize {
        match class {
            RateClass::Presence => 0,
            RateClass::Chat => 1,
            RateClass::Other => 2,
        }
    }

    fn push(&mut self, msg: ClientMsg) {
        match &msg {
            ClientMsg::View { .. } => self.last_view = Some(msg.clone()),
            ClientMsg::Select { .. } => self.last_select = Some(msg.clone()),
            _ => {}
        }
        let class = msg.rate_class();
        let queue = &mut self.queues[Self::slot(class)];
        if class == RateClass::Presence {
            // Only the latest pointer and view matter.
            let kind = std::mem::discriminant(&msg);
            queue.retain(|m| std::mem::discriminant(m) != kind);
        }
        queue.push_back(msg);
    }

    /// Edits queued before a reconnect, which its `edits.reset` replaces.
    fn drop_edits(&mut self) {
        self.queues[Self::slot(RateClass::Other)].retain(|m| !m.is_edits());
    }

    /// The next message the limits let out at `now`.
    fn pop_ready(&mut self, now: Instant) -> Option<ClientMsg> {
        for (queue, bucket) in self.queues.iter_mut().zip(self.buckets.iter_mut()) {
            if !queue.is_empty() && bucket.take_at(now) {
                return queue.pop_front();
            }
        }
        None
    }

    fn is_empty(&self) -> bool {
        self.queues.iter().all(|q| q.is_empty())
    }
}

fn session_loop(
    socket: &mut Socket,
    identity: &Identity,
    state: &Mutex<LiveState>,
    notify: &Notify,
    rx: &mpsc::Receiver<Out>,
    flags: &Flags,
    out: &mut Outbox,
) -> LoopEnd {
    let (host_token, name) = {
        let st = state.lock().unwrap();
        // Coming back after a `rename`: keep the name chosen, which `hello`
        // would otherwise put back.
        let name = st
            .me
            .as_ref()
            .and_then(|me| st.peer(me))
            .map(|p| p.name.clone());
        (st.host_token.clone(), name)
    };
    let hello = ClientMsg::Hello {
        name: name.unwrap_or_else(|| identity.name.clone()),
        client: crate::USER_AGENT
            .split_whitespace()
            .next()
            .unwrap_or("osm-gpui")
            .to_string(),
        key: identity.key.clone(),
        editor: identity.editor,
        host_token,
        passcode: identity.passcode.clone(),
        osm_user: identity.osm_user.clone(),
    };
    if let Err(e) = send_now(socket, &hello) {
        return LoopEnd::Lost(e.to_string());
    }
    let mut welcomed = false;
    let mut last_sent = Instant::now();
    let mut draining_since: Option<Instant> = None;
    let mut app_gone = false;
    loop {
        if flags.stopped() {
            return LoopEnd::Stopped;
        }
        // What the app has asked to send.
        loop {
            match rx.try_recv() {
                Ok(Out::Msg(msg)) => out.push(msg),
                Ok(Out::Close) => out.close = true,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    app_gone = true;
                    break;
                }
            }
        }
        if flags.draining() || out.close {
            let since = *draining_since.get_or_insert_with(Instant::now);
            // Nothing can be delivered before the welcome, and a last word
            // that cannot get out in time is given up.
            if !welcomed || (out.close && out.is_empty()) || since.elapsed() > DRAIN_FOR {
                return LoopEnd::Stopped;
            }
        } else if app_gone {
            return LoopEnd::Stopped;
        }
        // Then send, once the server has said hello back.
        if welcomed {
            while let Some(msg) = out.pop_ready(Instant::now()) {
                if let Err(e) = send_now(socket, &msg) {
                    return LoopEnd::Lost(e.to_string());
                }
                last_sent = Instant::now();
            }
            if last_sent.elapsed() > KEEPALIVE {
                if let Err(e) = socket.send(tungstenite::Message::text("ping")) {
                    return LoopEnd::Lost(e.to_string());
                }
                last_sent = Instant::now();
            }
        }
        match socket.read() {
            Ok(tungstenite::Message::Text(text)) => {
                if text.as_str() == "pong" {
                    continue;
                }
                let msg: ServerMsg = match serde_json::from_str(text.as_str()) {
                    Ok(m) => m,
                    Err(e) => {
                        eprintln!("live session: unreadable message: {e}");
                        continue;
                    }
                };
                let is_welcome = matches!(msg, ServerMsg::Welcome(_));
                let ended = matches!(msg, ServerMsg::SessionEnd);
                let published: Vec<EditFeature> = {
                    let mut st = state.lock().unwrap();
                    st.apply(msg);
                    if is_welcome {
                        st.published.values().cloned().collect()
                    } else {
                        Vec::new()
                    }
                };
                notify();
                if ended {
                    return LoopEnd::Closed(CloseMeaning::Ended);
                }
                if is_welcome {
                    welcomed = true;
                    // Queued edits describe an older state: the reset
                    // replaces them. Anything else still goes.
                    out.drop_edits();
                    out.resend_presence();
                    let mut features = published;
                    features.sort_by(|a, b| a.k.cmp(&b.k));
                    for frame in edits_frames(true, features, Vec::new()) {
                        out.buckets[Outbox::slot(RateClass::Other)].take_at(Instant::now());
                        if let Err(e) = send_now(socket, &frame) {
                            return LoopEnd::Lost(e.to_string());
                        }
                    }
                    last_sent = Instant::now();
                }
            }
            Ok(tungstenite::Message::Close(frame)) => {
                let code = frame.as_ref().map(|f| u16::from(f.code));
                return LoopEnd::Closed(close_meaning(code));
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) => return LoopEnd::Lost(e.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{NodeId, RelationId, WayId};
    use crate::osm::{OsmNode, OsmRelation, OsmWay};
    use crate::tags::Tags;

    fn node(id: i64, lon: f64, lat: f64, tags: &[(&str, &str)]) -> OsmNode {
        OsmNode {
            id: NodeId(id),
            lat,
            lon,
            version: 1,
            tags: Tags::from_pairs(tags.iter().map(|(k, v)| (k.to_string(), v.to_string()))),
        }
    }

    fn way(id: i64, nodes: &[i64], tags: &[(&str, &str)]) -> OsmWay {
        OsmWay {
            id: WayId(id),
            nodes: nodes.iter().map(|n| NodeId(*n)).collect(),
            version: 1,
            tags: Tags::from_pairs(tags.iter().map(|(k, v)| (k.to_string(), v.to_string()))),
        }
    }

    fn data(nodes: Vec<OsmNode>, ways: Vec<OsmWay>) -> OsmData {
        OsmData {
            nodes: nodes.into_iter().map(|n| (n.id, n)).collect(),
            ways: ways.into_iter().map(|w| (w.id, w)).collect(),
            relations: Vec::new(),
            bounds: Vec::new(),
        }
    }

    fn base() -> OsmData {
        data(
            vec![
                node(1, 0.0, 0.0, &[]),
                node(2, 1.0, 0.0, &[]),
                node(3, 1.0, 1.0, &[]),
                node(4, 5.0, 5.0, &[("amenity", "cafe")]),
            ],
            vec![way(10, &[1, 2, 3], &[("highway", "residential")])],
        )
    }

    fn keys(fs: &[EditFeature]) -> Vec<(String, EditStatus)> {
        let mut v: Vec<_> = fs.iter().map(|f| (f.k.clone(), f.s)).collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }

    #[test]
    fn nothing_changed_means_no_features() {
        assert!(edit_features(&base(), &base(), "").is_empty());
    }

    #[test]
    fn a_new_building_is_one_way_without_its_vertices() {
        let mut cur = base();
        for (i, (lon, lat)) in [(2.0, 2.0), (3.0, 2.0), (3.0, 3.0)].iter().enumerate() {
            let n = node(-(i as i64) - 1, *lon, *lat, &[]);
            cur.nodes.insert(n.id, n);
        }
        let w = way(-1, &[-1, -2, -3, -1], &[("building", "yes")]);
        cur.ways.insert(w.id, w);
        let fs = edit_features(&base(), &cur, "");
        assert_eq!(keys(&fs), vec![("w-1".into(), EditStatus::Created)]);
        match &fs[0].g {
            Some(Geometry::LineString { coordinates }) => {
                assert_eq!(coordinates.len(), 4);
                assert_eq!(coordinates[0], coordinates[3]);
            }
            g => panic!("want a closed line, got {g:?}"),
        }
        assert_eq!(fs[0].tags.get("building").map(String::as_str), Some("yes"));
    }

    #[test]
    fn moving_a_vertex_resends_its_way_with_the_new_shape() {
        let mut cur = base();
        cur.nodes.get_mut(&NodeId(2)).unwrap().lat = 0.5;
        let fs = edit_features(&base(), &cur, "");
        assert_eq!(keys(&fs), vec![("w10".into(), EditStatus::Modified)]);
        let Some(Geometry::LineString { coordinates }) = &fs[0].g else {
            panic!()
        };
        assert_eq!(coordinates[1], [1.0, 0.5]);
    }

    #[test]
    fn retagging_and_deleting_points() {
        let mut cur = base();
        cur.nodes
            .get_mut(&NodeId(4))
            .unwrap()
            .tags
            .extend([("name".to_string(), "Joe's".to_string())]);
        let mut cur2 = cur.clone();
        let fs = edit_features(&base(), &cur, "");
        assert_eq!(keys(&fs), vec![("n4".into(), EditStatus::Modified)]);
        cur2.nodes.remove(&NodeId(4));
        let fs = edit_features(&base(), &cur2, "");
        assert_eq!(keys(&fs), vec![("n4".into(), EditStatus::Deleted)]);
        assert_eq!(
            fs[0].g,
            Some(Geometry::Point {
                coordinates: [5.0, 5.0]
            })
        );
    }

    #[test]
    fn a_deleted_way_keeps_its_old_shape_and_its_vertices_stay_quiet() {
        let mut cur = base();
        cur.ways.remove(&WayId(10));
        for n in [1, 2, 3] {
            cur.nodes.remove(&NodeId(n));
        }
        let fs = edit_features(&base(), &cur, "@2");
        assert_eq!(keys(&fs), vec![("w10@2".into(), EditStatus::Deleted)]);
        assert!(
            matches!(&fs[0].g, Some(Geometry::LineString { coordinates }) if coordinates.len() == 3)
        );
    }

    #[test]
    fn relations_are_listed_without_geometry() {
        let mut cur = base();
        cur.relations.push(OsmRelation {
            id: RelationId(-1),
            members: Vec::new(),
            version: 0,
            tags: Tags::from_pairs([("type".to_string(), "multipolygon".to_string())]),
        });
        let fs = edit_features(&base(), &cur, "");
        assert_eq!(keys(&fs), vec![("r-1".into(), EditStatus::Created)]);
        assert_eq!(fs[0].g, None);
    }

    #[test]
    fn big_edit_sets_go_in_frames_the_server_takes_and_stop_at_its_limit() {
        // ~1 KiB a feature: 1,000 of them need a few frames.
        let f = |i: usize| EditFeature {
            k: format!("n-{i:05}"),
            s: EditStatus::Created,
            tags: [("note".to_string(), "x".repeat(1000))].into(),
            g: None,
        };
        let frames = edits_frames(true, (0..1000).map(f).collect(), Vec::new());
        assert!(frames.len() >= 3, "{} frames", frames.len());
        assert!(matches!(frames[0], ClientMsg::EditsReset { .. }));
        let mut seen = 0;
        for frame in &frames {
            assert!(serde_json::to_string(frame).unwrap().len() < 512 * 1024);
            seen += match frame {
                ClientMsg::EditsReset { features } => features.len(),
                ClientMsg::EditsPatch { put, del } => {
                    assert!(del.is_empty());
                    put.len()
                }
                _ => panic!("not an edits frame"),
            };
        }
        assert_eq!(seen, 1000);
        // A small patch stays one frame, deletions and all.
        let frames = edits_frames(false, vec![f(1)], vec!["w-1".into()]);
        assert_eq!(frames.len(), 1);

        // Over the server's limit: the first ones by key go, and it says so.
        let state = Arc::new(Mutex::new(LiveState::new("s".into(), "x".into())));
        let conn = Connection::offline(state.clone());
        let small = |i: usize| EditFeature {
            k: format!("n-{i:05}"),
            s: EditStatus::Created,
            tags: BTreeMap::new(),
            g: None,
        };
        conn.publish_edits((0..MAX_EDIT_FEATURES + 5).rev().map(small).collect());
        {
            let st = state.lock().unwrap();
            assert_eq!(st.published.len(), MAX_EDIT_FEATURES);
            assert!(st.published.contains_key("n-00000"));
            assert_eq!(st.edits_over_limit, Some(MAX_EDIT_FEATURES + 5));
        }
        conn.publish_edits(vec![small(1)]);
        assert_eq!(state.lock().unwrap().edits_over_limit, None);
    }

    #[test]
    fn diff_features_puts_changes_and_deletes_what_went() {
        let f = |k: &str, v: &str| EditFeature {
            k: k.into(),
            s: EditStatus::Modified,
            tags: [("name".to_string(), v.to_string())].into(),
            g: None,
        };
        let prev: HashMap<String, EditFeature> = [
            ("a".to_string(), f("a", "1")),
            ("b".to_string(), f("b", "1")),
        ]
        .into();
        let (put, del) = diff_features(&prev, &[f("a", "1"), f("c", "1"), f("b", "2")]);
        assert_eq!(
            put.iter().map(|f| f.k.as_str()).collect::<Vec<_>>(),
            ["c", "b"]
        );
        assert!(del.is_empty());
        let (put, del) = diff_features(&prev, &[f("b", "1")]);
        assert!(put.is_empty());
        assert_eq!(del, ["a"]);
    }

    #[test]
    fn server_messages_parse_and_apply() {
        let mut st = LiveState::new("abc".into(), String::new());
        let welcome = r##"{"t":"welcome","self":"p2","session":{"id":"abc","title":"Mapathon","createdAt":1},
            "peers":[{"id":"p1","name":"ian","color":"#e6194b","client":"osm-gpui/0.23.0","editor":true,"host":true,"online":true,"osmUser":null},
                     {"id":"p2","name":"me","color":"#3cb44b","client":"osm-gpui","editor":true,"host":false,"online":true}],
            "edits":{"p1":[{"k":"w-1","s":"created","tags":{"building":"yes"},"g":{"type":"LineString","coordinates":[[0,0],[1,1]]}}]},
            "drawings":[],"chat":[],"cursors":{"p1":[-93.2,44.9]},"views":{}}"##;
        st.apply(serde_json::from_str(welcome).unwrap());
        assert_eq!(st.status, Status::Connected);
        assert!(st.is_me("p2"));
        assert_eq!(st.edits["p1"].len(), 1);
        assert_eq!(st.cursors["p1"].at, [-93.2, 44.9]);
        assert_eq!(st.peer("p1").unwrap().rgb(), 0xe6194b);

        let patch = r#"{"t":"edits.patch","from":"p1","put":[{"k":"n-5","s":"created","tags":{},"g":{"type":"Point","coordinates":[2,2]}}],"del":["w-1"]}"#;
        st.apply(serde_json::from_str(patch).unwrap());
        assert_eq!(st.edits["p1"].keys().collect::<Vec<_>>(), ["n-5"]);

        let chat = r#"{"t":"chat","msg":{"id":"m1","from":"p1","ts":5,"text":"hi","kind":"chat"}}"#;
        st.apply(serde_json::from_str(chat).unwrap());
        assert_eq!(st.unread, 1);

        let draw = r##"{"t":"draw.add","drawing":{"id":"d-p1-1","from":"p1","kind":"arrow","coords":[[0,0],[1,1]],"color":"#000","width":3,"label":null}}"##;
        st.apply(serde_json::from_str(draw).unwrap());
        st.apply(serde_json::from_str(r#"{"t":"draw.clear","from":"p1","mine":true}"#).unwrap());
        assert!(st.drawings.is_empty());

        st.apply(serde_json::from_str(r#"{"t":"something.new","x":1}"#).unwrap());
        st.apply(serde_json::from_str(r#"{"t":"session.end"}"#).unwrap());
        assert_eq!(st.status, Status::Ended);
    }

    #[test]
    fn photos_come_and_go() {
        let mut st = LiveState::new("abc".into(), "https://live.example".into());
        let welcome = r#"{"t":"welcome","self":"p2",
            "photos":[{"id":"ph0000000000000a","from":"p1","ts":5,"at":[-93.2,44.9],"caption":"Bridge","w":4,"h":3}]}"#;
        st.apply(serde_json::from_str(welcome).unwrap());
        assert_eq!(st.photos.len(), 1);
        assert_eq!(
            st.photo("ph0000000000000a").unwrap().caption.as_deref(),
            Some("Bridge")
        );
        assert_eq!(
            st.photo_url("ph0000000000000a", true),
            "https://live.example/api/sessions/abc/photos/ph0000000000000a?thumb"
        );
        let add = r#"{"t":"photo.add","photo":{"id":"ph0000000000000b","from":"p3","ts":6,"at":[0,0],"caption":null,"w":1,"h":1}}"#;
        st.apply(serde_json::from_str(add).unwrap());
        assert_eq!(st.photos.len(), 2);
        st.apply(
            serde_json::from_str(r#"{"t":"photo.remove","id":"ph0000000000000a","from":"p1"}"#)
                .unwrap(),
        );
        assert_eq!(
            st.photos.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            ["ph0000000000000b"]
        );
    }

    #[test]
    fn shared_locations_come_and_go() {
        let mut st = LiveState::new("abc".into(), String::new());
        let welcome = r##"{"t":"welcome","self":"p2",
            "peers":[{"id":"p1","name":"ann","color":"#e6194b","client":"web","editor":false,"host":false,"online":true}],
            "locations":{"p1":{"at":[-93.2,44.9],"acc":8.5}}}"##;
        st.apply(serde_json::from_str(welcome).unwrap());
        assert_eq!(
            st.locations["p1"],
            Location {
                at: [-93.2, 44.9],
                acc: Some(8.5)
            }
        );
        st.apply(
            serde_json::from_str(r#"{"t":"location","from":"p1","loc":{"at":[-93.3,44.8]}}"#)
                .unwrap(),
        );
        assert_eq!(st.locations["p1"].acc, None);
        st.apply(serde_json::from_str(r#"{"t":"location","from":"p1","loc":null}"#).unwrap());
        assert!(st.locations.is_empty());
        st.apply(
            serde_json::from_str(r#"{"t":"location","from":"p1","loc":{"at":[0,0],"acc":3}}"#)
                .unwrap(),
        );
        let offline = r##"{"t":"peer","peer":{"id":"p1","name":"ann","color":"#e6194b","client":"web","editor":false,"host":false,"online":false}}"##;
        st.apply(serde_json::from_str(offline).unwrap());
        assert!(st.locations.is_empty());
    }

    #[test]
    fn client_messages_use_the_wire_names() {
        let s = serde_json::to_string(&ClientMsg::EditsPatch {
            put: vec![],
            del: vec!["n1".into()],
        })
        .unwrap();
        assert_eq!(s, r#"{"t":"edits.patch","put":[],"del":["n1"]}"#);
        let s = serde_json::to_string(&ClientMsg::Cursor { at: None }).unwrap();
        assert_eq!(s, r#"{"t":"cursor","at":null}"#);
        let s = serde_json::to_string(&ClientMsg::Hello {
            name: "a".into(),
            client: "osm-gpui/1".into(),
            key: "k".into(),
            editor: true,
            host_token: None,
            passcode: Some("s3cret".into()),
            osm_user: None,
        })
        .unwrap();
        assert_eq!(
            s,
            r#"{"t":"hello","name":"a","client":"osm-gpui/1","key":"k","editor":true,"passcode":"s3cret"}"#
        );
        let wire = |m: ClientMsg| serde_json::to_string(&m).unwrap();
        assert_eq!(
            wire(ClientMsg::Promote { peer: "p3".into() }),
            r#"{"t":"promote","peer":"p3"}"#
        );
        assert_eq!(wire(ClientMsg::End), r#"{"t":"end"}"#);
        assert_eq!(
            wire(ClientMsg::SessionSet { locked: true }),
            r#"{"t":"session.set","locked":true}"#
        );
    }

    #[test]
    fn links_carry_the_passcode_in_the_fragment() {
        let link =
            parse_session_link("https://live.mapki.com/s/abcdef0123456789#p=k7x%20q%2B2").unwrap();
        assert_eq!(link.id, "abcdef0123456789");
        assert_eq!(link.passcode.as_deref(), Some("k7x q+2"));
        assert_eq!(link.host_token, None);
        // The host's own link, and `+` as the viewer reads it.
        let link =
            parse_session_link("https://live.mapki.com/s/abcdef0123456789#host=tok123&p=a+b")
                .unwrap();
        assert_eq!(link.passcode.as_deref(), Some("a b"));
        assert_eq!(link.host_token.as_deref(), Some("tok123"));
        // No passcode, an empty one, or a fragment of something else.
        for bare in [
            "https://live.mapki.com/s/abcdef0123456789",
            "https://live.mapki.com/s/abcdef0123456789#",
            "https://live.mapki.com/s/abcdef0123456789#p=",
            "https://live.mapki.com/s/abcdef0123456789#top",
        ] {
            assert_eq!(parse_session_link(bare).unwrap().passcode, None, "{bare}");
        }
        // Round trip, as the server writes it.
        let shared = share_link(
            "https://live.mapki.com",
            "abcdef0123456789",
            Some("k7x q+2"),
        );
        assert_eq!(
            shared,
            "https://live.mapki.com/s/abcdef0123456789#p=k7x%20q%2B2"
        );
        assert_eq!(
            parse_session_link(&shared).unwrap().passcode.as_deref(),
            Some("k7x q+2")
        );
        // What may be shown keeps the secrets out.
        assert_eq!(
            link_without_secrets("https://live.mapki.com/s/abcdef0123456789#host=tok&p=x"),
            "https://live.mapki.com/s/abcdef0123456789"
        );
    }

    #[test]
    fn the_shared_link_carries_the_passcode_and_locking_leaves_it() {
        let mut st = LiveState::new("abcdef0123456789".into(), "https://live.example".into());
        st.passcode = Some("abcd2345".into());
        st.apply(
            serde_json::from_str(
                r#"{"t":"welcome","self":"p1","session":{"id":"abcdef0123456789","locked":false,"passcode":true}}"#,
            )
            .unwrap(),
        );
        assert_eq!(
            st.share_link(),
            "https://live.example/s/abcdef0123456789#p=abcd2345"
        );
        st.apply(
            serde_json::from_str(r#"{"t":"session.settings","locked":true,"passcode":true}"#)
                .unwrap(),
        );
        assert!(st.locked);
        assert_eq!(
            st.share_link(),
            "https://live.example/s/abcdef0123456789#p=abcd2345"
        );

        // A session anyone with the link can join has a bare link.
        let mut open = LiveState::new("abcdef0123456789".into(), "https://live.example".into());
        open.apply(
            serde_json::from_str(
                r#"{"t":"welcome","self":"p1","session":{"id":"abcdef0123456789","passcode":false}}"#,
            )
            .unwrap(),
        );
        assert_eq!(open.share_link(), "https://live.example/s/abcdef0123456789");
    }

    #[test]
    fn close_codes() {
        assert_eq!(close_meaning(Some(4001)), CloseMeaning::Ended);
        assert_eq!(
            close_meaning(Some(4002)),
            CloseMeaning::Refused(Refusal::Removed)
        );
        assert_eq!(close_meaning(Some(4003)), CloseMeaning::NeedsPasscode);
        assert_eq!(
            close_meaning(Some(4004)),
            CloseMeaning::Refused(Refusal::Locked)
        );
        assert_eq!(
            close_meaning(Some(4005)),
            CloseMeaning::Refused(Refusal::Full)
        );
        assert_eq!(
            close_meaning(Some(4008)),
            CloseMeaning::Refused(Refusal::TooFast)
        );
        // A missed hello, a restart, a dropped network: try again.
        assert_eq!(close_meaning(Some(4000)), CloseMeaning::Reconnect);
        assert_eq!(close_meaning(Some(1006)), CloseMeaning::Reconnect);
        assert_eq!(close_meaning(None), CloseMeaning::Reconnect);
    }

    #[test]
    fn hosts_owners_and_bans() {
        let mut st = LiveState::new("abc".into(), String::new());
        st.host_token = Some("tok".into());
        // Before the welcome, the token is what says so.
        assert!(st.is_host() && st.is_owner());
        let welcome = r##"{"t":"welcome","self":"p1",
            "peers":[{"id":"p1","name":"ian","color":"#111111","host":true,"owner":true,"online":true},
                     {"id":"p2","name":"ana","color":"#222222","online":true},
                     {"id":"p3","name":"bob","color":"#333333","online":true}],
            "edits":{"p3":[{"k":"n-1","s":"created","tags":{},"g":{"type":"Point","coordinates":[1,2]}}]},
            "drawings":[{"id":"d-p3-1","from":"p3","kind":"pin","coords":[[1,2]],"color":"#333333","width":3},
                        {"id":"d-p2-1","from":"p2","kind":"pin","coords":[[1,2]],"color":"#222222","width":3}],
            "chat":[{"id":"m1","from":"p3","ts":1,"text":"spam"},{"id":"m2","from":"p2","ts":2,"text":"hi"}],
            "cursors":{"p3":[1,2]},
            "photos":[{"id":"ph0000000000000a","from":"p3","ts":1,"at":[1,2]}]}"##;
        st.apply(serde_json::from_str(welcome).unwrap());
        assert_eq!(
            st.others_online()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>(),
            ["p2", "p3"]
        );
        st.apply(serde_json::from_str(r#"{"t":"peer.banned","peer":"p3","from":"p1"}"#).unwrap());
        assert!(st.peer("p3").is_none());
        assert!(!st.edits.contains_key("p3") && !st.cursors.contains_key("p3"));
        assert_eq!(st.drawings.len(), 1);
        assert_eq!(
            st.chat.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["m2"]
        );
        assert!(st.photos.is_empty());

        // A promoted host is a host but not the owner, whatever the token.
        let mut st = LiveState::new("abc".into(), String::new());
        st.apply(
            serde_json::from_str(
                r##"{"t":"welcome","self":"p2","peers":[{"id":"p2","name":"ana","color":"#222222","host":true,"online":true}]}"##,
            )
            .unwrap(),
        );
        assert!(st.is_host() && !st.is_owner());
    }

    #[test]
    fn saved_sessions_replace_their_own_entry_and_age_out() {
        let entry = |id: &str, key: &str, used: i64| SavedSession {
            server: "https://live.example".into(),
            id: id.into(),
            key: key.into(),
            host_token: None,
            passcode: None,
            name: None,
            used,
        };
        let day = 24 * 60 * 60 * 1000;
        let list = vec![
            entry("a", "k1", 0),
            entry("b", "k2", 0),
            entry("c", "k3", 0),
        ];
        // Four days on, "a" is joined again: its old entry goes, and so do
        // the others, not joined for too long.
        let list = with_saved(list, entry("a", "k1", 4 * day), 4 * day);
        assert_eq!(list, vec![entry("a", "k1", 4 * day)]);
        // A day later another session is joined; "a" is still kept.
        let list = with_saved(list, entry("d", "k4", 5 * day), 5 * day);
        assert_eq!(list.len(), 2);
    }

    #[test]
    fn a_reconnect_says_the_view_and_selection_again() {
        let view = |zoom: f64| ClientMsg::View {
            view: View {
                bbox: [0.0, 0.0, 1.0, 1.0],
                zoom,
            },
        };
        let mut out = Outbox::new();
        out.push(view(10.0));
        out.push(ClientMsg::Select {
            ids: vec!["w1".into()],
        });
        out.push(view(12.0));
        let now = Instant::now();
        while out.pop_ready(now).is_some() {}
        assert!(out.is_empty());

        // The socket dropped and came back: both go again, the latest view.
        out.resend_presence();
        let mut sent: Vec<String> = std::iter::from_fn(|| out.pop_ready(now))
            .map(|m| serde_json::to_string(&m).unwrap())
            .collect();
        sent.sort();
        assert_eq!(
            sent,
            vec![
                r#"{"t":"select","ids":["w1"]}"#.to_string(),
                r#"{"t":"view","view":{"bbox":[0.0,0.0,1.0,1.0],"zoom":12.0}}"#.to_string(),
            ]
        );
    }

    #[test]
    fn rate_buckets_hold_to_the_servers_limits() {
        let start = Instant::now();
        let mut chat = RateBucket::chat();
        assert!((0..5).all(|_| chat.take_at(start)));
        assert!(!chat.take_at(start));
        assert!(!chat.take_at(start + Duration::from_millis(1500)));
        assert!(chat.take_at(start + Duration::from_millis(2100)));

        // The outbox lets the pointer through at once and keeps only its
        // latest position; chat over the burst waits its turn.
        let mut out = Outbox::new();
        for i in 0..7 {
            out.push(ClientMsg::Chat {
                text: i.to_string(),
            });
        }
        out.push(ClientMsg::Cursor {
            at: Some([1.0, 2.0]),
        });
        out.push(ClientMsg::Cursor {
            at: Some([3.0, 4.0]),
        });
        let mut sent = Vec::new();
        while let Some(m) = out.pop_ready(start) {
            sent.push(serde_json::to_string(&m).unwrap());
        }
        assert_eq!(sent.len(), 6, "{sent:?}");
        assert_eq!(sent[0], r#"{"t":"cursor","at":[3.0,4.0]}"#);
        assert!(!out.is_empty());
        assert!(out.pop_ready(start + Duration::from_secs(2)).is_some());
        assert!(out.pop_ready(start + Duration::from_secs(4)).is_some());
        assert!(out.is_empty());
    }

    #[test]
    fn session_links() {
        let plain = |server: &str| SessionLink {
            server: server.into(),
            id: "abcdef0123456789".into(),
            passcode: None,
            host_token: None,
        };
        assert_eq!(
            parse_session_link("https://live.mapki.com/s/abcdef0123456789"),
            Some(plain("https://live.mapki.com"))
        );
        assert_eq!(
            parse_session_link(" http://localhost:8787/s/abcdef0123456789/?x=1 "),
            Some(plain("http://localhost:8787"))
        );
        assert_eq!(
            parse_session_link("https://live.mapki.com/x/abcdef0123"),
            None
        );
        assert_eq!(parse_session_link("abcdef0123456789"), None);
        assert_eq!(
            ws_url("https://live.mapki.com", "abc"),
            "wss://live.mapki.com/api/sessions/abc/ws"
        );
        assert_eq!(
            ws_url("http://localhost:8787", "abc"),
            "ws://localhost:8787/api/sessions/abc/ws"
        );
    }

    #[test]
    fn colours() {
        assert_eq!(parse_hex_color("#e6194b"), Some(0xe6194b));
        assert_eq!(parse_hex_color("#fff"), Some(0xffffff));
        assert_eq!(parse_hex_color("red"), None);
    }
}
