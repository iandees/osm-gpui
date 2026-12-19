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

use std::collections::{BTreeMap, HashMap, HashSet};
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
    #[serde(default)]
    pub host: bool,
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
    #[serde(default)]
    pub at: Option<LonLat>,
    #[serde(default = "chat_kind")]
    pub kind: String,
}

fn chat_kind() -> String {
    "chat".to_string()
}

/// How long a pinned chat message stays on the map; the chat list keeps it.
pub const CHAT_ON_MAP_MS: i64 = 2 * 60 * 1000;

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
    /// The server's clock (ms), to age chat by.
    #[serde(default)]
    pub now: Option<i64>,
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
    Chat { text: String, at: Option<LonLat> },
    #[serde(rename = "draw.add")]
    DrawAdd { drawing: Drawing },
    #[serde(rename = "draw.remove")]
    DrawRemove { id: String },
    #[serde(rename = "draw.clear")]
    DrawClear { mine: bool },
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
    /// Refused for good (the session does not exist, …).
    Failed(String),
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
    /// The `/s/<id>` page, to share.
    pub view_url: String,
    pub server: String,
    pub host_token: Option<String>,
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
    /// Pinned messages brought back onto the map, until this server time.
    pub chat_shown_until: HashMap<String, i64>,
    /// The server's clock minus ours, in ms.
    pub clock_offset_ms: i64,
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
    /// The last error the server reported.
    pub last_error: Option<String>,
    /// This client's drawing in progress (not sent until it is done).
    pub draft: Option<Drawing>,
    /// Bumped on every change, so a view can tell it needs repainting.
    pub revision: u64,
}

impl LiveState {
    pub fn new(session_id: String, view_url: String, server: String) -> Self {
        Self {
            status: Status::Connecting,
            session_id,
            view_url,
            server,
            host_token: None,
            me: None,
            title: None,
            peers: Vec::new(),
            edits: HashMap::new(),
            cursors: HashMap::new(),
            views: HashMap::new(),
            selections: HashMap::new(),
            drawings: Vec::new(),
            chat: Vec::new(),
            chat_shown_until: HashMap::new(),
            clock_offset_ms: 0,
            locations: HashMap::new(),
            photos: Vec::new(),
            thumbs: HashMap::new(),
            unread: 0,
            published: HashMap::new(),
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

    pub fn is_host(&self) -> bool {
        self.host_token.is_some()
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

    /// Now, by the server's clock (ms since the epoch).
    pub fn server_now_ms(&self) -> i64 {
        let local = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        local + self.clock_offset_ms
    }

    /// When (server ms) a pinned message leaves the map.
    pub fn off_map_at(&self, m: &ChatMessage) -> i64 {
        let shown = self.chat_shown_until.get(&m.id).copied().unwrap_or(0);
        (m.ts + CHAT_ON_MAP_MS).max(shown)
    }

    /// The pinned messages still on the map at server time `now`, oldest
    /// first.
    pub fn chat_on_map(&self, now: i64) -> Vec<&ChatMessage> {
        self.chat
            .iter()
            .filter(|m| m.at.is_some() && self.off_map_at(m) > now)
            .collect()
    }

    /// Put a pinned message back on the map for a while.
    pub fn show_chat_again(&mut self, id: &str) {
        let until = self.server_now_ms() + CHAT_ON_MAP_MS;
        self.chat_shown_until.insert(id.to_string(), until);
        self.revision += 1;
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
                    now,
                } = *w;
                self.thumbs
                    .retain(|id, _| photos.iter().any(|p| &p.id == id));
                self.photos = photos;
                if let Some(now) = now {
                    self.clock_offset_ms = 0;
                    self.clock_offset_ms = now - self.server_now_ms();
                }
                self.locations = locations;
                self.status = Status::Connected;
                self.me = Some(me);
                self.title = session.title;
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
    #[serde(rename = "viewUrl")]
    pub view_url: String,
    #[serde(rename = "wsUrl")]
    pub ws_url: String,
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

/// A pasted session link (`https://host/s/<id>`, with or without a trailing
/// slash or query) as `(server, id)`.
pub fn parse_session_link(link: &str) -> Option<(String, String)> {
    let link = link.trim();
    let (scheme, rest) = link.split_once("://")?;
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let rest = rest.split(['?', '#']).next()?;
    let (host, path) = rest.split_once('/')?;
    let id = path.strip_prefix("s/")?.trim_end_matches('/');
    let valid = !host.is_empty()
        && (8..=64).contains(&id.len())
        && id.chars().all(|c| c.is_ascii_alphanumeric());
    valid.then(|| (format!("{scheme}://{host}"), id.to_string()))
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
// The connection
// ---------------------------------------------------------------------------

/// Who this client says it is, sent in every `hello`.
#[derive(Debug, Clone)]
pub struct Identity {
    pub name: String,
    pub key: String,
    pub editor: bool,
    pub osm_user: Option<OsmUser>,
}

/// Called (from the connection thread) whenever the shared state changed.
pub type Notify = Arc<dyn Fn() + Send + Sync>;

/// The open session: a background thread that owns the socket.
pub struct Connection {
    tx: mpsc::Sender<ClientMsg>,
    stop: Arc<AtomicBool>,
    pub state: Arc<Mutex<LiveState>>,
}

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
        {
            let state = state.clone();
            let stop = stop.clone();
            std::thread::Builder::new()
                .name("live-session".into())
                .spawn(move || run(ws_url, identity, state, notify, rx, stop))
                .expect("spawn live-session thread");
        }
        Self { tx, stop, state }
    }

    /// A connection that never connects: what is sent goes nowhere, and no
    /// thread runs. For testing the app side, where a thread waking UI tasks
    /// would upset the test executor.
    pub fn offline(state: Arc<Mutex<LiveState>>) -> Self {
        let (tx, _rx) = mpsc::channel();
        Self {
            tx,
            stop: Arc::new(AtomicBool::new(true)),
            state,
        }
    }

    pub fn send(&self, msg: ClientMsg) {
        let _ = self.tx.send(msg);
    }

    /// Publish this client's current edit features: a patch from what was
    /// last published (nothing, when nothing changed).
    pub fn publish_edits(&self, features: Vec<EditFeature>) {
        let msg = {
            let mut st = self.state.lock().unwrap();
            let (put, del) = diff_features(&st.published, &features);
            if put.is_empty() && del.is_empty() {
                return;
            }
            st.published = features.iter().map(|f| (f.k.clone(), f.clone())).collect();
            // A patch bigger than the whole set goes as a reset.
            if put.len() + del.len() > features.len() {
                ClientMsg::EditsReset { features }
            } else {
                ClientMsg::EditsPatch { put, del }
            }
        };
        self.send(msg);
    }

    pub fn close(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.close();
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
    rx: mpsc::Receiver<ClientMsg>,
    stop: Arc<AtomicBool>,
) {
    let mut backoff = Duration::from_millis(500);
    while !stop.load(Ordering::SeqCst) {
        match tungstenite::connect(ws_url.as_str()) {
            Ok((mut socket, _)) => {
                backoff = Duration::from_millis(500);
                if let Some(tcp) = tcp_of(&mut socket) {
                    let _ = tcp.set_read_timeout(Some(POLL));
                    let _ = tcp.set_nodelay(true);
                }
                let end = session_loop(&mut socket, &identity, &state, &notify, &rx, &stop);
                let _ = socket.close(None);
                let _ = socket.flush();
                match end {
                    LoopEnd::Stopped => return,
                    LoopEnd::Ended => {
                        set_status(&state, &notify, Status::Ended);
                        return;
                    }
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
            if stop.load(Ordering::SeqCst) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        backoff = (backoff * 2).min(Duration::from_secs(15));
    }
}

enum LoopEnd {
    Stopped,
    Ended,
    Lost(String),
}

fn send_now(socket: &mut Socket, msg: &ClientMsg) -> Result<(), tungstenite::Error> {
    let text = serde_json::to_string(msg).expect("client messages serialize");
    socket.send(tungstenite::Message::text(text))
}

fn session_loop(
    socket: &mut Socket,
    identity: &Identity,
    state: &Mutex<LiveState>,
    notify: &Notify,
    rx: &mpsc::Receiver<ClientMsg>,
    stop: &AtomicBool,
) -> LoopEnd {
    let host_token = state.lock().unwrap().host_token.clone();
    let hello = ClientMsg::Hello {
        name: identity.name.clone(),
        client: crate::USER_AGENT
            .split_whitespace()
            .next()
            .unwrap_or("osm-gpui")
            .to_string(),
        key: identity.key.clone(),
        editor: identity.editor,
        host_token,
        osm_user: identity.osm_user.clone(),
    };
    if let Err(e) = send_now(socket, &hello) {
        return LoopEnd::Lost(e.to_string());
    }
    let mut welcomed = false;
    let mut last_sent = Instant::now();
    loop {
        if stop.load(Ordering::SeqCst) {
            return LoopEnd::Stopped;
        }
        // Outgoing first, once the server has said hello back.
        if welcomed {
            loop {
                match rx.try_recv() {
                    Ok(msg) => {
                        if let Err(e) = send_now(socket, &msg) {
                            return LoopEnd::Lost(e.to_string());
                        }
                        last_sent = Instant::now();
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => return LoopEnd::Stopped,
                }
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
                    return LoopEnd::Ended;
                }
                if is_welcome {
                    welcomed = true;
                    // Queued edits describe an older state: the reset
                    // replaces them. Anything else still goes.
                    let rest: Vec<ClientMsg> = rx.try_iter().filter(|m| !m.is_edits()).collect();
                    let mut features = published;
                    features.sort_by(|a, b| a.k.cmp(&b.k));
                    if let Err(e) = send_now(socket, &ClientMsg::EditsReset { features }) {
                        return LoopEnd::Lost(e.to_string());
                    }
                    for msg in rest {
                        if let Err(e) = send_now(socket, &msg) {
                            return LoopEnd::Lost(e.to_string());
                        }
                    }
                    last_sent = Instant::now();
                }
            }
            Ok(tungstenite::Message::Close(frame)) => {
                if frame.as_ref().map(|f| u16::from(f.code)) == Some(4001) {
                    return LoopEnd::Ended;
                }
                return LoopEnd::Lost("the server closed the connection".into());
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
        let mut st = LiveState::new("abc".into(), String::new(), String::new());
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

        let chat = r#"{"t":"chat","msg":{"id":"m1","from":"p1","ts":5,"text":"hi","at":null,"kind":"chat"}}"#;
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
    fn pinned_chat_leaves_the_map_after_a_while_by_the_servers_clock() {
        let mut st = LiveState::new("abc".into(), String::new(), String::new());
        // The server's clock is an hour ahead of ours.
        let server_now = st.server_now_ms() + 3_600_000;
        let msg = |id: &str, age: i64, at: bool| {
            serde_json::json!({"id": id, "from": "p1", "ts": server_now - age, "text": "x",
                               "at": if at { serde_json::json!([1.0, 2.0]) } else { serde_json::Value::Null }})
        };
        let welcome = serde_json::json!({"t": "welcome", "self": "p2", "now": server_now,
            "chat": [msg("m1", CHAT_ON_MAP_MS + 1000, true), msg("m2", 1000, true), msg("m3", 1000, false)]});
        st.apply(serde_json::from_value(welcome).unwrap());
        let ids = |st: &LiveState| {
            st.chat_on_map(st.server_now_ms())
                .iter()
                .map(|m| m.id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&st), ["m2"]);
        // Later, m2 has gone too.
        let later = st.server_now_ms() + CHAT_ON_MAP_MS;
        assert!(st.chat_on_map(later).is_empty());
        // Asked for again, the old one comes back for a while.
        st.show_chat_again("m1");
        assert_eq!(ids(&st), ["m1", "m2"]);
    }

    #[test]
    fn photos_come_and_go() {
        let mut st = LiveState::new("abc".into(), String::new(), "https://live.example".into());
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
        let mut st = LiveState::new("abc".into(), String::new(), String::new());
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
            osm_user: None,
        })
        .unwrap();
        assert_eq!(
            s,
            r#"{"t":"hello","name":"a","client":"osm-gpui/1","key":"k","editor":true}"#
        );
    }

    #[test]
    fn session_links() {
        assert_eq!(
            parse_session_link("https://live.mapki.com/s/abcdef0123456789"),
            Some(("https://live.mapki.com".into(), "abcdef0123456789".into()))
        );
        assert_eq!(
            parse_session_link(" http://localhost:8787/s/abcdef0123456789/?x=1 "),
            Some(("http://localhost:8787".into(), "abcdef0123456789".into()))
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
