//! The app side of live sessions (see `osm_gpui::live_session` and
//! `docs/live-sessions.md`): starting, joining and leaving one, publishing
//! this mapper's pointer, view, selection and pending edits, sketching on
//! the map, and the floating Live panel with the people and the chat.
//!
//! Others' edits are drawn by the Live session layer and never touch the
//! data layers.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{
    actions, div, prelude::*, px, Action, AnyElement, ClipboardItem, Context, Entity, Pixels,
    Point, SharedString, Subscription, Window,
};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex, ActiveTheme, IconName, Sizable,
};
use schemars::JsonSchema;
use serde::Deserialize;

use osm_gpui::coordinates::LatLon;
use osm_gpui::layers::live_layer::{LiveLayer, SketchHit};
use osm_gpui::layers::LayerId;
use osm_gpui::live_session::{
    self as live, ClientMsg, Connection, Drawing, DrawingKind, Identity, LiveState, LonLat,
    Refusal, Status, View,
};
use osm_gpui::selection::FeatureKind;
use osm_gpui::{auth, settings_store, tr, tr_count};

use crate::MapViewer;

actions!(
    osm_gpui,
    [
        StartLiveSession,
        OpenJoinLiveSession,
        CopyLiveSessionLink,
        LeaveLiveSession,
    ]
);

/// Join the session at `url` (a `…/s/<id>` link) without asking. For scripts;
/// people use [`OpenJoinLiveSession`] (a dialog) or Remote Control's
/// `join_live_session`.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = osm_gpui)]
#[serde(deny_unknown_fields)]
pub(crate) struct JoinLiveSession {
    pub url: String,
}

/// How often pending edits, the view and the selection are looked at.
const TICK: Duration = Duration::from_millis(250);
/// Pointer updates at most this often.
const CURSOR_EVERY: Duration = Duration::from_millis(60);
/// Chat lines the panel shows.
const CHAT_SHOWN: usize = 60;
const PANEL_WIDTH: f32 = 300.0;
/// The people list scrolls past this: four people and half of a fifth, so
/// the cut-off row shows there are more.
const PEOPLE_MAX_HEIGHT: f32 = 212.0;
/// The server allows at most 512 KiB for a thumbnail and 8 MiB for a photo.
const MAX_THUMB_BYTES: u64 = 1024 * 1024;
const MAX_PHOTO_BYTES: u64 = 10 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum DrawTool {
    Pen,
    Arrow,
    /// Drop a pin with a label: a click places it, the panel asks for
    /// the label.
    Pin,
    /// Click a sketch, pin or photo to take it off the map: one's own, or
    /// anyone's for a host.
    Erase,
}

#[derive(Default)]
pub(crate) struct LiveUi {
    conn: Option<Connection>,
    state: Option<Arc<Mutex<LiveState>>>,
    layer: Option<LayerId>,
    /// Bumped on every start and leave, so tasks of an earlier session stop.
    epoch: u64,
    starting: bool,
    last_cursor_sent: Option<Instant>,
    last_view: Option<View>,
    /// Data layers' edit revisions as last published.
    revisions: Vec<(LayerId, u64)>,
    publishing: bool,
    last_selection: Vec<String>,
    chat_input: Option<Entity<InputState>>,
    _chat_subscription: Option<Subscription>,
    tool: Option<DrawTool>,
    drawing_seq: u64,
    /// The peer whose view the map follows.
    follow: Option<String>,
    followed_view: Option<View>,
    collapsed: bool,
    /// Photos whose thumbnail has been asked for (once each).
    thumbs_requested: std::collections::HashSet<String>,
    /// The passcode box, while a private session asks for one.
    passcode_input: Option<Entity<InputState>>,
    _passcode_subscription: Option<Subscription>,
    /// A host leaving with others here: the panel offers to hand over.
    leaving: bool,
    /// The panel shows the host controls.
    managing: bool,
    /// The peer whose Ban button was pressed once (a second press bans).
    ban_armed: Option<String>,
    /// The host panel shows the passcode instead of dots.
    show_passcode: bool,
    /// The label box for a pin about to be dropped.
    pin_input: Option<Entity<InputState>>,
    _pin_subscription: Option<Subscription>,
    /// A pin was just placed: the label box takes focus on the next draw.
    focus_pin_label: bool,
    /// The panel shows the name and colour editor.
    renaming: bool,
    rename_input: Option<Entity<InputState>>,
    _rename_subscription: Option<Subscription>,
    /// The colour picked in the editor.
    rename_color: Option<String>,
    /// Keeps chat under the server's limit, so a message is never dropped.
    chat_bucket: Option<live::RateBucket>,
}

impl LiveUi {
    pub(crate) fn is_active(&self) -> bool {
        self.conn.is_some()
    }
}

/// This mapper's name for others: the OSM account, else the login name.
fn my_name() -> (String, Option<live::OsmUser>) {
    let osm = auth::stored_display_name(&auth::oauth_base_for(&settings_store::api_base_url()));
    match osm {
        Some(name) => (name.clone(), None),
        None => (
            std::env::var("USER")
                .ok()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Mapper".to_string()),
            None,
        ),
    }
}

/// What a peer's `client` (`osm-gpui/0.23.0`, `josm/…`, `web`) is called
/// in the people list.
fn client_label(client: &str) -> String {
    let name = client.split('/').next().unwrap_or("").trim();
    match name.to_ascii_lowercase().as_str() {
        "" => tr!("live.panel.client_unknown").to_string(),
        "web" => tr!("live.panel.client_web").to_string(),
        "josm" => "JOSM".to_string(),
        _ => name.to_string(),
    }
}

fn feature_key(kind: FeatureKind, id: i64) -> String {
    let c = match kind {
        FeatureKind::Node => 'n',
        FeatureKind::Way => 'w',
        FeatureKind::Relation => 'r',
    };
    live::element_key(c, id, "")
}

fn lonlat(at: LatLon) -> LonLat {
    [at.lon, at.lat]
}

impl MapViewer {
    pub(crate) fn on_start_live_session(
        &mut self,
        _: &StartLiveSession,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_active() {
            self.copy_live_link(cx);
            return;
        }
        if self.live.starting {
            return;
        }
        self.live.starting = true;
        self.set_status(tr!("live.status.starting"));
        let http = self.http.clone();
        let server = live::server_url();
        cx.spawn(async move |this, cx| {
            let created = cx
                .background_executor()
                .spawn({
                    let server = server.clone();
                    async move { live::create_session(http.as_ref(), &server, None) }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.live.starting = false;
                match created {
                    Ok(c) => {
                        this.open_live(server, c.id, c.passcode, Some(c.host_token), cx);
                        // The server's link carries the passcode, so the
                        // link alone lets people in.
                        cx.write_to_clipboard(ClipboardItem::new_string(c.view_url));
                        this.set_status(tr!("live.status.started"));
                    }
                    Err(error) => this.set_status(tr!("live.status.start_failed", error = error)),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The open session's shared state, for tests.
    #[cfg(test)]
    pub(crate) fn live_session_state(&self) -> Option<Arc<Mutex<LiveState>>> {
        self.live.state.clone()
    }

    /// Whether the panel is offering to hand the session over; for tests.
    #[cfg(test)]
    pub(crate) fn live_leaving(&self) -> bool {
        self.live.leaving
    }

    /// The connection's notice that the state changed, as the app gets it;
    /// for tests, whose connections never run.
    #[cfg(test)]
    pub(crate) fn live_state_changed(&mut self, cx: &mut Context<Self>) -> bool {
        self.live_changed(self.live.epoch, cx)
    }

    pub(crate) fn on_open_join_live_session(
        &mut self,
        _: &OpenJoinLiveSession,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A link on the clipboard is most likely the one to join.
        let initial = cx
            .read_from_clipboard()
            .and_then(|c| c.text())
            .map(|t| t.trim().to_string())
            .filter(|t| live::parse_session_link(t).is_some())
            // Else the session last joined, to come back to it (its
            // passcode is kept, so the link needs none).
            .or_else(|| {
                live::last_saved_session().map(|s| live::share_link(&s.server, &s.id, None))
            });
        self.dialogs
            .request(crate::dialogs::PendingOpen::JoinLive(initial));
        cx.notify();
    }

    pub(crate) fn open_join_live_dialog(
        &mut self,
        initial: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use osm_gpui::ui::join_live_dialog::{DialogEvent, JoinLiveDialog};
        if self.dialogs.join_live_dialog.is_some() {
            return;
        }
        let dialog = cx.new(|cx| JoinLiveDialog::new(initial, window, cx));
        self.open_dialog(
            |d| &mut d.join_live_dialog,
            dialog,
            |this, _, event: &DialogEvent, cx| {
                if let DialogEvent::Submit { link } = event {
                    this.join_live_link(link, cx);
                }
                true
            },
            cx,
        );
    }

    pub(crate) fn on_join_live_session(
        &mut self,
        action: &JoinLiveSession,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.join_live_link(&action.url, cx);
    }

    pub(crate) fn join_live_link(&mut self, link: &str, cx: &mut Context<Self>) {
        let Some(link) = live::parse_session_link(link) else {
            self.set_status(tr!("live.status.no_link"));
            cx.notify();
            return;
        };
        if self.live.is_active() {
            self.leave_live(false, cx);
        }
        self.open_live(link.server, link.id, link.passcode, link.host_token, cx);
        cx.notify();
    }

    /// Try the session that asked for a passcode again, with `passcode`.
    fn retry_live_with_passcode(&mut self, passcode: String, cx: &mut Context<Self>) {
        let Some(state) = self.live.state.clone() else {
            return;
        };
        let (server, id, host_token) = {
            let st = state.lock().unwrap();
            (
                st.server.clone(),
                st.session_id.clone(),
                st.host_token.clone(),
            )
        };
        self.leave_live(false, cx);
        self.open_live(server, id, Some(passcode), host_token, cx);
        cx.notify();
    }

    pub(crate) fn on_copy_live_session_link(
        &mut self,
        _: &CopyLiveSessionLink,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.copy_live_link(cx);
    }

    fn copy_live_link(&mut self, cx: &mut Context<Self>) {
        let Some(url) = self
            .live
            .state
            .as_ref()
            .map(|s| s.lock().unwrap().share_link())
        else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(url));
        self.set_status(tr!("live.panel.copied"));
        cx.notify();
    }

    pub(crate) fn on_leave_live_session(
        &mut self,
        _: &LeaveLiveSession,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.request_leave_live(cx);
    }

    /// Leave as the user asked (the panel's close button, the menu). A host
    /// with others here is offered to hand the session over first; a host
    /// on their own ends it; anyone else just leaves.
    pub(crate) fn request_leave_live(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.live.state.clone() else {
            return;
        };
        let (host, connected) = {
            let st = state.lock().unwrap();
            (st.is_host(), st.status == Status::Connected)
        };
        // A host is asked first: with others here, whether to hand over;
        // alone, whether to end it or leave it open.
        if host && connected {
            self.live.leaving = true;
            self.live.collapsed = false;
            cx.notify();
        } else {
            self.leave_live(false, cx);
        }
    }

    /// Make `peer` a host, then leave without ending the session.
    fn hand_over_and_leave(&mut self, peer: String, cx: &mut Context<Self>) {
        if let Some(conn) = &self.live.conn {
            conn.finish(vec![ClientMsg::Promote { peer }]);
        }
        self.set_status(tr!("live.status.handed_over"));
        self.leave_live(false, cx);
    }

    /// Leave while another host carries on.
    fn leave_live_quietly(&mut self, cx: &mut Context<Self>) {
        if let Some(conn) = &self.live.conn {
            conn.finish(Vec::new());
        }
        self.leave_live(false, cx);
    }

    /// Send a host control.
    fn live_host_send(&mut self, msg: ClientMsg, cx: &mut Context<Self>) {
        if let Some(conn) = &self.live.conn {
            conn.send(msg);
        }
        self.live.ban_armed = None;
        cx.notify();
    }

    /// Connect to session `id` on `server` and show it.
    fn open_live(
        &mut self,
        server: String,
        id: String,
        passcode: Option<String>,
        host_token: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.live.epoch += 1;
        let epoch = self.live.epoch;
        // Coming back to a session: be the same person (key), host again
        // (host token), with the passcode the link needs.
        let saved = live::saved_session(&server, &id);
        let host_token = host_token.or_else(|| saved.as_ref()?.host_token.clone());
        let passcode = passcode.or_else(|| saved.as_ref()?.passcode.clone());
        let chosen_name = saved.as_ref().and_then(|s| s.name.clone());
        let key = saved.map(|s| s.key).unwrap_or_else(live::new_client_key);
        live::remember_session(live::SavedSession {
            server: server.clone(),
            id: id.clone(),
            key: key.clone(),
            host_token: host_token.clone(),
            passcode: passcode.clone(),
            name: chosen_name.clone(),
            used: 0,
        });
        let mut st = LiveState::new(id.clone(), server.clone());
        st.host_token = host_token;
        st.passcode = passcode.clone();
        let state = Arc::new(Mutex::new(st));

        let (wake_tx, mut wake_rx) = futures::channel::mpsc::unbounded::<()>();
        let wake = Mutex::new(wake_tx);
        let notify: live::Notify = Arc::new(move || {
            let _ = wake.lock().unwrap().unbounded_send(());
        });
        let (name, osm_user) = my_name();
        let name = chosen_name.unwrap_or(name);
        let identity = Identity {
            name,
            key,
            editor: true,
            osm_user,
            passcode,
        };
        // Tests drive the state directly: a connection thread waking the UI
        // task would trip gpui's test executor.
        let conn = if cfg!(test) {
            Connection::offline(state.clone())
        } else {
            Connection::open(live::ws_url(&server, &id), identity, state.clone(), notify)
        };

        let layer_id = self.layer_manager.alloc_id();
        self.layer_manager.add_layer(Box::new(LiveLayer::new(
            layer_id,
            tr!("live.layer_name").to_string(),
            state.clone(),
        )));

        self.live.conn = Some(conn);
        self.live.state = Some(state);
        self.live.layer = Some(layer_id);
        self.live.revisions.clear();
        self.live.last_view = None;
        self.live.last_selection.clear();
        self.live.follow = None;
        self.live.collapsed = false;
        self.live.thumbs_requested.clear();
        self.live.leaving = false;
        self.live.managing = false;
        self.live.ban_armed = None;
        self.live.show_passcode = false;
        self.live.chat_bucket = Some(live::RateBucket::chat());

        // Repaint (and react) whenever the connection changes the state.
        cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            while wake_rx.next().await.is_some() {
                while wake_rx.try_recv().is_ok() {}
                let alive = this
                    .update(cx, |this, cx| this.live_changed(epoch, cx))
                    .unwrap_or(false);
                if !alive {
                    break;
                }
            }
        })
        .detach();
        // Publish edits, the view and the selection as they change.
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(TICK).await;
            let alive = this
                .update(cx, |this, cx| this.live_tick(epoch, cx))
                .unwrap_or(false);
            if !alive {
                break;
            }
        })
        .detach();
        self.refresh_live_menus(cx);
    }

    /// Leave the session; `end` ends it for everyone (host only).
    pub(crate) fn leave_live(&mut self, end: bool, cx: &mut Context<Self>) {
        let Some(conn) = self.live.conn.take() else {
            return;
        };
        self.live.epoch += 1;
        if end {
            let (server, id, token) = {
                let st = conn.state.lock().unwrap();
                (
                    st.server.clone(),
                    st.session_id.clone(),
                    st.host_token.clone(),
                )
            };
            live::forget_session(&server, &id);
            match token {
                Some(token) => {
                    let http = self.http.clone();
                    cx.background_executor()
                        .spawn(async move {
                            if let Err(e) = live::end_session(http.as_ref(), &server, &id, &token) {
                                eprintln!("ending the live session failed: {e}");
                            }
                        })
                        .detach();
                }
                // A host made so by another ends it over the socket.
                None => conn.finish(vec![ClientMsg::End]),
            }
        }
        // Stops the connection now, unless it was told to finish sending.
        conn.close();
        if let Some(id) = self.live.layer.take() {
            if let Some(i) = self
                .layer_manager
                .layers()
                .iter()
                .position(|l| l.id() == id)
            {
                self.layer_manager.remove_at(i);
            }
        }
        self.live.state = None;
        self.live.tool = None;
        self.live.follow = None;
        self.live.chat_input = None;
        self.live._chat_subscription = None;
        self.live.passcode_input = None;
        self.live._passcode_subscription = None;
        self.live.leaving = false;
        self.live.managing = false;
        self.live.ban_armed = None;
        self.live.show_passcode = false;
        self.live.pin_input = None;
        self.live._pin_subscription = None;
        self.live.focus_pin_label = false;
        self.live.renaming = false;
        self.live.rename_input = None;
        self.live._rename_subscription = None;
        self.live.rename_color = None;
        self.refresh_live_menus(cx);
        cx.notify();
    }

    fn refresh_live_menus(&mut self, cx: &mut Context<Self>) {
        let (center, state) = self.imagery_menu_context();
        crate::menu::rebuild_menus(&mut *cx, center, state, self.menu_toggles());
    }

    /// The connection changed the state. Returns whether the session is
    /// still the current one.
    fn live_changed(&mut self, epoch: u64, cx: &mut Context<Self>) -> bool {
        if epoch != self.live.epoch {
            return false;
        }
        let Some(state) = self.live.state.clone() else {
            return false;
        };
        let (status, follow_view) = {
            let st = state.lock().unwrap();
            let follow_view = self
                .live
                .follow
                .as_ref()
                .and_then(|p| st.views.get(p).cloned());
            (st.status.clone(), follow_view)
        };
        match status {
            Status::Ended => {
                {
                    let st = state.lock().unwrap();
                    live::forget_session(&st.server, &st.session_id);
                }
                self.set_status(tr!("live.status.ended"));
                self.leave_live(false, cx);
                return false;
            }
            Status::Failed(why) => {
                self.set_status(why);
                self.leave_live(false, cx);
                return false;
            }
            Status::Refused(why) => {
                self.set_status(match why {
                    Refusal::Removed => tr!("live.status.removed"),
                    Refusal::Locked => tr!("live.status.locked"),
                    Refusal::Full => tr!("live.status.full"),
                    Refusal::TooFast => tr!("live.status.too_fast"),
                });
                self.leave_live(false, cx);
                return false;
            }
            // The panel asks for it; the connection has stopped.
            Status::NeedsPasscode { .. } => {}
            _ => {}
        }
        // Someone banned is gone, and so is following them.
        let gone = |p: &String| state.lock().unwrap().peer(p).is_none();
        if self.live.follow.as_ref().is_some_and(gone) {
            self.live.follow = None;
        }
        {
            let st = state.lock().unwrap();
            // Leaving as host, and host controls, are for a host.
            if self.live.leaving && !st.is_host() {
                self.live.leaving = false;
            }
            if self.live.managing && !st.is_host() {
                self.live.managing = false;
            }
        }
        if let Some(view) = follow_view {
            if self.live.followed_view.as_ref() != Some(&view) {
                self.apply_followed_view(&view);
                self.live.followed_view = Some(view);
            }
        }
        if !self.live.collapsed {
            state.lock().unwrap().unread = 0;
        }
        cx.notify();
        true
    }

    fn apply_followed_view(&mut self, view: &View) {
        let [w, s, e, n] = view.bbox;
        self.viewport
            .pan_to(LatLon::new((s + n) / 2.0, (w + e) / 2.0));
        self.viewport.set_zoom(view.zoom);
        // What we show now is theirs; don't echo it back as ours.
        self.live.last_view = Some(self.current_live_view());
    }

    fn current_live_view(&self) -> View {
        let b = self.viewport.visible_bounds();
        let r = |v: f64| (v * 1e6).round() / 1e6;
        View {
            bbox: [r(b.min_lon), r(b.min_lat), r(b.max_lon), r(b.max_lat)],
            zoom: (self.viewport.zoom_level() * 100.0).round() / 100.0,
        }
    }

    /// Periodic publishing. Returns whether the session is still current.
    fn live_tick(&mut self, epoch: u64, cx: &mut Context<Self>) -> bool {
        if epoch != self.live.epoch || self.live.conn.is_none() {
            return false;
        }
        self.fetch_live_thumbs(epoch, cx);
        // The view.
        let view = self.current_live_view();
        if self.live.last_view.as_ref() != Some(&view) {
            self.live.last_view = Some(view.clone());
            if let Some(conn) = &self.live.conn {
                conn.send(ClientMsg::View { view });
            }
        }
        // The selection.
        let selection: Vec<String> = self
            .selected
            .iter()
            .map(|f| feature_key(f.kind, f.id))
            .collect();
        if selection != self.live.last_selection {
            if let Some(conn) = &self.live.conn {
                conn.send(ClientMsg::Select {
                    ids: selection.clone(),
                });
            }
            self.live.last_selection = selection;
        }
        // Pending edits, when any data layer changed.
        if !self.live.publishing {
            // Not every edit moves a layer's `edit_revision` (tag edits
            // don't); the undo revision and data generation, which the
            // status bar keys on too, cover them all.
            let mut revisions: Vec<(LayerId, u64)> = self
                .layer_manager
                .layers()
                .iter()
                .filter_map(|l| l.as_osm().map(|o| (l.id(), o.edit_revision())))
                .collect();
            revisions.push((LayerId(u64::MAX), self.undo_stack.revision));
            revisions.push((LayerId(u64::MAX - 1), self.data_generation));
            if revisions != self.live.revisions {
                let snapshots: Vec<_> = self
                    .layer_manager
                    .layers()
                    .iter()
                    .filter_map(|l| l.as_osm().and_then(|o| o.autosave_snapshot()))
                    .collect();
                self.live.publishing = true;
                cx.spawn(async move |this, cx| {
                    let features = cx
                        .background_executor()
                        .spawn(async move {
                            let mut out = Vec::new();
                            for (i, (current, original)) in snapshots.iter().enumerate() {
                                let suffix = if i == 0 {
                                    String::new()
                                } else {
                                    format!("@{}", i + 1)
                                };
                                out.extend(live::edit_features(original, current, &suffix));
                            }
                            out
                        })
                        .await;
                    let _ = this.update(cx, |this, _| {
                        this.live.publishing = false;
                        if this.live.epoch != epoch {
                            return;
                        }
                        this.live.revisions = revisions;
                        if let Some(conn) = &this.live.conn {
                            conn.publish_edits(features);
                        }
                    });
                })
                .detach();
            }
        }
        true
    }

    /// Fetch the thumbnails of photos that arrived since the last look.
    fn fetch_live_thumbs(&mut self, epoch: u64, cx: &mut Context<Self>) {
        let Some(state) = self.live.state.clone() else {
            return;
        };
        let wanted: Vec<(String, String)> = {
            let st = state.lock().unwrap();
            st.photos
                .iter()
                .filter(|p| !self.live.thumbs_requested.contains(&p.id))
                .map(|p| (p.id.clone(), st.photo_url(&p.id, true)))
                .collect()
        };
        for (id, url) in wanted {
            self.live.thumbs_requested.insert(id.clone());
            let http = self.http.clone();
            crate::idle_task(true);
            cx.spawn(async move |this, cx| {
                let image = cx
                    .background_executor()
                    .spawn(async move {
                        let resp = http
                            .request_with_progress(
                                osm_gpui::http::HttpRequest::get(&url),
                                &mut |read, _| read <= MAX_THUMB_BYTES,
                            )
                            .map_err(|e| format!("{e:?}"))?;
                        crate::image_viewer::decode(&resp.body)
                    })
                    .await;
                crate::idle_task(false);
                let _ = this.update(cx, |this, cx| {
                    if this.live.epoch != epoch {
                        return;
                    }
                    match image {
                        Ok(image) => {
                            if let Some(state) = &this.live.state {
                                let mut st = state.lock().unwrap();
                                // Still there (not removed while loading)?
                                if st.photo(&id).is_some() {
                                    st.thumbs.insert(id, Arc::new(image));
                                    st.revision += 1;
                                }
                            }
                            cx.notify();
                        }
                        Err(e) => eprintln!("live photo thumbnail {id}: {e}"),
                    }
                });
            })
            .detach();
        }
    }

    /// Open a posted photo full size, with who took it and its caption in
    /// the status bar.
    pub(crate) fn open_live_photo(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(state) = self.live.state.clone() else {
            return;
        };
        let (url, about) = {
            let st = state.lock().unwrap();
            let Some(p) = st.photo(id) else {
                return;
            };
            let who = st.peer(&p.from).map(|p| p.name.clone()).unwrap_or_default();
            let about = match p.caption.as_deref().filter(|c| !c.is_empty()) {
                Some(c) => tr!("live.photo.by_caption", name = who, caption = c.to_string()),
                None => tr!("live.photo.by", name = who),
            };
            (st.photo_url(id, false), about)
        };
        self.set_status(tr!("live.photo.loading"));
        let http = self.http.clone();
        crate::idle_task(true);
        cx.spawn(async move |this, cx| {
            let image = cx
                .background_executor()
                .spawn(async move {
                    let resp = http
                        .request_with_progress(
                            osm_gpui::http::HttpRequest::get(&url),
                            &mut |read, _| read <= MAX_PHOTO_BYTES,
                        )
                        .map_err(|e| format!("{e:?}"))?;
                    crate::image_viewer::decode(&resp.body)
                })
                .await;
            crate::idle_task(false);
            let _ = this.update(cx, |this, cx| match image {
                Ok(image) => {
                    this.set_status(about);
                    this.open_image_viewer(Arc::new(image), cx);
                }
                Err(e) => this.set_status(tr!("live.photo.failed", error = e)),
            });
        })
        .detach();
    }

    /// Tell the session about a finished upload.
    pub(crate) fn live_announce_upload(&self, changeset: u64, count: usize) {
        if let Some(conn) = &self.live.conn {
            conn.send(ClientMsg::Uploaded { changeset, count });
        }
    }

    /// The pointer moved over the map (map-local pixels). Returns whether a
    /// sketch consumed the move.
    pub(crate) fn live_pointer_moved(
        &mut self,
        pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(conn) = &self.live.conn else {
            return false;
        };
        let at = lonlat(self.viewport.screen_to_geo(pos));
        let due = self
            .live
            .last_cursor_sent
            .is_none_or(|t| t.elapsed() >= CURSOR_EVERY);
        if due {
            conn.send(ClientMsg::Cursor { at: Some(at) });
            self.live.last_cursor_sent = Some(Instant::now());
        }
        let Some(state) = &self.live.state else {
            return false;
        };
        let mut st = state.lock().unwrap();
        let Some(draft) = st.draft.as_mut() else {
            return false;
        };
        match draft.kind {
            // A pin waiting for its label stays where it was dropped, and
            // the map goes on taking the pointer.
            DrawingKind::Pin => return false,
            DrawingKind::Arrow => {
                draft.coords.truncate(1);
                draft.coords.push(at);
            }
            _ => {
                let last = *draft.coords.last().unwrap();
                let lp = self.viewport.geo_to_screen(LatLon::new(last[1], last[0]));
                let moved = (lp.x - pos.x).abs() + (lp.y - pos.y).abs();
                if moved >= px(2.0) && draft.coords.len() < 2000 {
                    draft.coords.push(at);
                }
            }
        }
        drop(st);
        cx.notify();
        true
    }

    pub(crate) fn live_pointer_left(&mut self) {
        if let Some(conn) = &self.live.conn {
            conn.send(ClientMsg::Cursor { at: None });
            self.live.last_cursor_sent = Some(Instant::now());
        }
    }

    /// A left press on the map: starts a sketch when a drawing tool is on.
    pub(crate) fn live_draw_press(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) -> bool {
        let (Some(tool), Some(state)) = (self.live.tool, self.live.state.clone()) else {
            return false;
        };
        if tool == DrawTool::Erase {
            self.live_erase_at(pos, cx);
            return true;
        }
        let at = lonlat(self.viewport.screen_to_geo(pos));
        let mut st = state.lock().unwrap();
        let Some(me) = st.me.clone() else {
            return false;
        };
        let color = st
            .peer(&me)
            .map(|p| p.color.clone())
            .unwrap_or_else(|| "#e6194b".into());
        self.live.drawing_seq += 1;
        st.draft = Some(Drawing {
            id: format!("d-{me}-{}", self.live.drawing_seq),
            from: me,
            kind: match tool {
                DrawTool::Pen => DrawingKind::Stroke,
                DrawTool::Arrow => DrawingKind::Arrow,
                DrawTool::Pin => DrawingKind::Pin,
                DrawTool::Erase => unreachable!("erasing draws nothing"),
            },
            coords: vec![at],
            color,
            width: 4.0,
            label: None,
        });
        drop(st);
        if tool == DrawTool::Pin {
            self.live.focus_pin_label = true;
        }
        cx.notify();
        true
    }

    /// Open the panel's name and colour editor, filled in with this
    /// mapper's.
    fn start_live_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.live.state.clone() else {
            return;
        };
        let (name, color) = {
            let st = state.lock().unwrap();
            let Some(me) = st.me.as_ref().and_then(|me| st.peer(me)) else {
                return;
            };
            (me.name.clone(), me.color.clone())
        };
        let input = match &self.live.rename_input {
            Some(input) => input.clone(),
            None => {
                let input = cx.new(|cx| InputState::new(window, cx));
                let sub = cx.subscribe_in(&input, window, |this, _input, event, _window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        this.save_live_rename(cx);
                    }
                });
                self.live.rename_input = Some(input.clone());
                self.live._rename_subscription = Some(sub);
                input
            }
        };
        input.update(cx, |s, cx| {
            s.set_value(name, window, cx);
            s.focus(window, cx);
        });
        self.live.rename_color = Some(color.to_lowercase());
        self.live.renaming = true;
        cx.notify();
    }

    /// Send the name and colour chosen, and keep the name for coming back.
    fn save_live_rename(&mut self, cx: &mut Context<Self>) {
        let (Some(state), Some(input)) = (self.live.state.clone(), self.live.rename_input.clone())
        else {
            return;
        };
        let name: String = input.read(cx).value().trim().chars().take(40).collect();
        if name.is_empty() {
            return;
        }
        let (server, id, current) = {
            let st = state.lock().unwrap();
            let current = st
                .me
                .as_ref()
                .and_then(|me| st.peer(me))
                .map(|p| p.color.to_lowercase());
            (st.server.clone(), st.session_id.clone(), current)
        };
        let color = self
            .live
            .rename_color
            .clone()
            .filter(|c| Some(c) != current.as_ref());
        if let Some(conn) = &self.live.conn {
            conn.send(ClientMsg::Rename {
                name: name.clone(),
                color,
            });
        }
        if let Some(mut saved) = live::saved_session(&server, &id) {
            saved.name = Some(name);
            live::remember_session(saved);
        }
        self.live.renaming = false;
        cx.notify();
    }

    fn render_live_rename(
        &mut self,
        input: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let chosen = self.live.rename_color.clone();
        let mut colors: Vec<String> = live::PEER_COLORS.iter().map(|c| c.to_string()).collect();
        // A colour of one's own (the server's, outside the list) stays on offer.
        if let Some(c) = chosen.as_ref().filter(|c| !colors.contains(c)) {
            colors.push(c.clone());
        }
        let mut swatches = h_flex().flex_wrap().gap_1();
        for (i, color) in colors.into_iter().enumerate() {
            let selected = chosen.as_deref() == Some(color.as_str());
            let rgb = live::parse_hex_color(&color).unwrap_or(0x333333);
            swatches = swatches.child(
                div()
                    .id(("live-swatch", i))
                    .size(px(18.0))
                    .rounded_full()
                    .bg(gpui::rgb(rgb))
                    .border_2()
                    .border_color(if selected {
                        theme.foreground
                    } else {
                        gpui::transparent_black()
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.live.rename_color = Some(color.clone());
                        cx.notify();
                    })),
            );
        }
        v_flex()
            .gap_1()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(tr!("live.rename.title")),
            )
            .child(Input::new(input).small())
            .child(swatches)
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        Button::new("live-rename-save")
                            .label(tr!("live.rename.save"))
                            .primary()
                            .xsmall()
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.save_live_rename(cx);
                            })),
                    )
                    .child(
                        Button::new("live-rename-cancel")
                            .label(tr!("live.rename.cancel"))
                            .ghost()
                            .xsmall()
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.live.renaming = false;
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    /// Take the sketch, pin or photo at `pos` (map-local) off the map, if
    /// this mapper may: their own, or anyone's for a host.
    fn live_erase_at(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(state) = self.live.state.clone() else {
            return;
        };
        let mut st = state.lock().unwrap();
        let me = st.me.clone().unwrap_or_default();
        let host = st.is_host();
        let hit = osm_gpui::layers::live_layer::sketch_at(
            &st,
            &self.viewport,
            (pos.x.as_f32(), pos.y.as_f32()),
            |from| host || from == me,
        );
        let msg = match hit {
            Some(SketchHit::Drawing(id)) => {
                // The server tells everyone, this mapper included; drop it
                // here now so the click is felt at once.
                st.drawings.retain(|d| d.id != id);
                ClientMsg::DrawRemove { id }
            }
            Some(SketchHit::Photo(id)) => {
                st.photos.retain(|p| p.id != id);
                ClientMsg::PhotoRemove { id }
            }
            None => return,
        };
        st.revision += 1;
        drop(st);
        if let Some(conn) = &self.live.conn {
            conn.send(msg);
        }
        cx.notify();
    }

    /// The pin waiting for its label, if one is.
    fn pending_pin(&self) -> bool {
        self.live.state.as_ref().is_some_and(|s| {
            s.lock()
                .unwrap()
                .draft
                .as_ref()
                .is_some_and(|d| d.kind == DrawingKind::Pin)
        })
    }

    /// Drop the pending pin with the label typed for it.
    fn place_live_pin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.live.state.clone() else {
            return;
        };
        let label = self
            .live
            .pin_input
            .as_ref()
            .map(|i| {
                i.read(cx)
                    .value()
                    .trim()
                    .chars()
                    .take(200)
                    .collect::<String>()
            })
            .filter(|l| !l.is_empty());
        let mut st = state.lock().unwrap();
        let Some(mut pin) = st.draft.take_if(|d| d.kind == DrawingKind::Pin) else {
            return;
        };
        pin.label = label;
        st.drawings.retain(|d| d.id != pin.id);
        st.drawings.push(pin.clone());
        st.revision += 1;
        drop(st);
        if let Some(conn) = &self.live.conn {
            conn.send(ClientMsg::DrawAdd { drawing: pin });
        }
        if let Some(input) = &self.live.pin_input {
            input.update(cx, |s, cx| s.set_value("", window, cx));
        }
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// Forget the pending pin.
    fn cancel_live_pin(&mut self, cx: &mut Context<Self>) {
        if let Some(state) = &self.live.state {
            let mut st = state.lock().unwrap();
            if st
                .draft
                .as_ref()
                .is_some_and(|d| d.kind == DrawingKind::Pin)
            {
                st.draft = None;
            }
        }
        cx.notify();
    }

    fn ensure_pin_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(input) = &self.live.pin_input {
            return input.clone();
        }
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder(tr!("live.pin.placeholder")));
        let sub = cx.subscribe_in(&input, window, |this, _input, event, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.place_live_pin(window, cx);
            }
        });
        self.live.pin_input = Some(input.clone());
        self.live._pin_subscription = Some(sub);
        input
    }

    /// A left release: finishes and sends a sketch in progress.
    pub(crate) fn live_draw_release(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(state) = self.live.state.clone() else {
            return false;
        };
        // The press that erased took the click.
        if self.live.tool == Some(DrawTool::Erase) {
            return true;
        }
        let mut st = state.lock().unwrap();
        // A pin stays put until its label is given (or it is cancelled).
        if st
            .draft
            .as_ref()
            .is_some_and(|d| d.kind == DrawingKind::Pin)
        {
            return self.live.tool == Some(DrawTool::Pin);
        }
        let Some(draft) = st.draft.take() else {
            return false;
        };
        if draft.coords.len() >= 2 {
            st.drawings.retain(|d| d.id != draft.id);
            st.drawings.push(draft.clone());
            st.revision += 1;
            if let Some(conn) = &self.live.conn {
                conn.send(ClientMsg::DrawAdd { drawing: draft });
            }
        }
        drop(st);
        cx.notify();
        true
    }

    fn live_send_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = self.live.chat_input.clone() else {
            return;
        };
        let text = input.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        // Over the server's chat limit the message would be dropped: keep
        // it in the box and say so.
        if !self.live.chat_bucket.as_mut().is_none_or(|b| b.take()) {
            self.set_status(tr!("live.status.chat_too_fast"));
            cx.notify();
            return;
        }
        if let Some(conn) = &self.live.conn {
            conn.send(ClientMsg::Chat {
                text: text.chars().take(1000).collect(),
            });
        }
        input.update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
    }

    /// The chat box, once the panel has drawn it; for tests.
    #[cfg(test)]
    pub(crate) fn live_chat_input(&self) -> Option<Entity<InputState>> {
        self.live.chat_input.clone()
    }

    /// What the app has sent to the session since last asked; for tests.
    #[cfg(test)]
    pub(crate) fn live_sent(&self) -> Vec<String> {
        self.live
            .conn
            .as_ref()
            .map(|c| c.sent())
            .unwrap_or_default()
    }

    /// Click one's own name in the panel; for tests.
    #[cfg(test)]
    pub(crate) fn live_click_my_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_live_rename(window, cx);
    }

    /// Press a sketching tool's button; for tests.
    #[cfg(test)]
    pub(crate) fn live_pick_tool(&mut self, tool: DrawTool, cx: &mut Context<Self>) {
        self.toggle_live_tool(tool, cx);
    }

    /// Whether one of the Live panel's text boxes (chat, passcode, pin label)
    /// has focus. It sits over the map, so the map's single-key shortcuts must
    /// leave its keys alone.
    pub(crate) fn live_chat_focused(&self, window: &Window, cx: &gpui::App) -> bool {
        [
            &self.live.chat_input,
            &self.live.passcode_input,
            &self.live.pin_input,
            &self.live.rename_input,
        ]
        .into_iter()
        .flatten()
        .any(|input| gpui::Focusable::focus_handle(input.read(cx), cx).is_focused(window))
    }

    fn ensure_passcode_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(input) = &self.live.passcode_input {
            return input.clone();
        }
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(tr!("live.passcode.placeholder"))
        });
        let sub = cx.subscribe_in(&input, window, |this, _input, event, _window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.submit_live_passcode(cx);
            }
        });
        // Asked for, so typed into next: take the keys from the map.
        input.update(cx, |s, cx| s.focus(window, cx));
        self.live.passcode_input = Some(input.clone());
        self.live._passcode_subscription = Some(sub);
        input
    }

    fn submit_live_passcode(&mut self, cx: &mut Context<Self>) {
        let Some(input) = self.live.passcode_input.clone() else {
            return;
        };
        let code = input.read(cx).value().trim().to_string();
        if !code.is_empty() {
            self.retry_live_with_passcode(code, cx);
        }
    }

    fn ensure_chat_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(input) = &self.live.chat_input {
            return input.clone();
        }
        let input = cx
            .new(|cx| InputState::new(window, cx).placeholder(tr!("live.panel.chat_placeholder")));
        let sub = cx.subscribe_in(&input, window, |this, _input, event, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.live_send_chat(window, cx);
            }
        });
        self.live.chat_input = Some(input.clone());
        self.live._chat_subscription = Some(sub);
        input
    }

    fn toggle_live_tool(&mut self, tool: DrawTool, cx: &mut Context<Self>) {
        // Switching away from the pin tool drops a pin still waiting for
        // its label.
        self.cancel_live_pin(cx);
        self.live.tool = if self.live.tool == Some(tool) {
            None
        } else {
            Some(tool)
        };
        cx.notify();
    }

    fn toggle_follow(&mut self, peer: String, cx: &mut Context<Self>) {
        if self.live.follow.as_deref() == Some(peer.as_str()) {
            self.live.follow = None;
        } else {
            let view = self
                .live
                .state
                .as_ref()
                .and_then(|s| s.lock().unwrap().views.get(&peer).cloned());
            if let Some(view) = &view {
                self.apply_followed_view(view);
            }
            self.live.followed_view = view;
            self.live.follow = Some(peer);
        }
        cx.notify();
    }

    fn fly_to(&mut self, at: LonLat, cx: &mut Context<Self>) {
        self.live.follow = None;
        let zoom = self.viewport.zoom_level();
        let zoom = if zoom < 16.0 { 17.0 } else { zoom };
        self.jump_to(LatLon::new(at[1], at[0]), zoom);
        cx.notify();
    }

    /// The host controls: lock, passcode, and each other person's role.
    fn render_live_host_controls(
        &self,
        st: &LiveState,
        me: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let owner = st.is_owner();
        let locked = st.locked;
        let private = st.private;

        let settings = h_flex()
            .child(
                Button::new("live-lock")
                    .label(if locked {
                        tr!("live.manage.unlock")
                    } else {
                        tr!("live.manage.lock")
                    })
                    .outline()
                    .xsmall()
                    .tooltip(tr!("live.manage.lock_tip"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.live_host_send(ClientMsg::SessionSet { locked: !locked }, cx);
                    })),
            )
            .gap_1()
            .child(
                Button::new("live-clear-all")
                    .label(tr!("live.manage.clear_all"))
                    .outline()
                    .xsmall()
                    .tooltip(tr!("live.manage.clear_all_tip"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.live_host_send(ClientMsg::DrawClear { mine: false }, cx);
                    })),
            );

        // The passcode, to read out or send apart from the link: dots until
        // asked, so it does not show on a shared screen by accident.
        let passcode = st.passcode.clone().filter(|_| private).map(|code| {
            let shown = self.live.show_passcode;
            h_flex()
                .gap_1()
                .items_center()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(tr!("live.manage.passcode")),
                )
                .child(div().text_xs().font_family("monospace").child(if shown {
                    code.clone()
                } else {
                    "•".repeat(code.chars().count())
                }))
                .child(
                    Button::new("live-show-passcode")
                        .icon(if shown {
                            IconName::EyeOff
                        } else {
                            IconName::Eye
                        })
                        .ghost()
                        .xsmall()
                        .tooltip(if shown {
                            tr!("live.manage.hide_passcode")
                        } else {
                            tr!("live.manage.show_passcode")
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.live.show_passcode = !this.live.show_passcode;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("live-copy-passcode")
                        .icon(IconName::Copy)
                        .ghost()
                        .xsmall()
                        .tooltip(tr!("live.manage.copy_passcode"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            cx.write_to_clipboard(ClipboardItem::new_string(code.clone()));
                            this.set_status(tr!("live.manage.passcode_copied"));
                            cx.notify();
                        })),
                )
        });

        let mut note = vec![if private {
            tr!("live.manage.private")
        } else {
            tr!("live.manage.public")
        }];
        if locked {
            note.push(tr!("live.manage.locked_note"));
        }

        let mut rows = v_flex().gap_1();
        for peer in st.peers.iter().filter(|p| p.id != me) {
            let id = peer.id.clone();
            let armed = self.live.ban_armed.as_deref() == Some(peer.id.as_str());
            let mut row = h_flex()
                .gap_1()
                .items_center()
                .child(div().size(px(8.0)).rounded_full().bg(gpui::rgb(peer.rgb())))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .when(!peer.online, |d| d.text_color(theme.muted_foreground))
                        .child(peer.name.clone()),
                );
            if peer.host {
                // Only the starter may take a host's controls away, and
                // never their own.
                if owner && !peer.owner {
                    let id = id.clone();
                    row = row.child(
                        Button::new(SharedString::from(format!("live-demote-{}", peer.id)))
                            .label(tr!("live.manage.remove_host"))
                            .ghost()
                            .xsmall()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.live_host_send(ClientMsg::Demote { peer: id.clone() }, cx);
                            })),
                    );
                } else {
                    row = row.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(tr!("live.panel.host")),
                    );
                }
            } else {
                let (promote, kick) = (id.clone(), id.clone());
                row = row
                    .child(
                        Button::new(SharedString::from(format!("live-promote-{}", peer.id)))
                            .label(tr!("live.manage.make_host"))
                            .ghost()
                            .xsmall()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.live_host_send(
                                    ClientMsg::Promote {
                                        peer: promote.clone(),
                                    },
                                    cx,
                                );
                            })),
                    )
                    .when(peer.online, |r| {
                        r.child(
                            Button::new(SharedString::from(format!("live-kick-{}", peer.id)))
                                .label(tr!("live.manage.kick"))
                                .ghost()
                                .xsmall()
                                .tooltip(tr!("live.manage.kick_tip"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.live_host_send(ClientMsg::Kick { peer: kick.clone() }, cx);
                                })),
                        )
                    })
                    .child({
                        let b = Button::new(SharedString::from(format!("live-ban-{}", peer.id)))
                            .label(if armed {
                                tr!("live.manage.ban_confirm")
                            } else {
                                tr!("live.manage.ban")
                            })
                            .xsmall()
                            .tooltip(tr!("live.manage.ban_tip"));
                        let b = if armed { b.danger() } else { b.ghost() };
                        b.on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            if this.live.ban_armed.as_deref() == Some(id.as_str()) {
                                this.live_host_send(ClientMsg::Ban { peer: id.clone() }, cx);
                            } else {
                                this.live.ban_armed = Some(id.clone());
                                cx.notify();
                            }
                        }))
                    });
            }
            rows = rows.child(row);
        }

        v_flex()
            .gap_1()
            .p_1p5()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .child(settings)
            .children(passcode)
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(note.join(" ")),
            )
            .child(rows)
            .into_any_element()
    }

    /// The floating Live panel, over the map's top-left corner.
    pub(crate) fn render_live_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let state = self.live.state.clone()?;
        let input = self.ensure_chat_input(window, cx);
        let needs_passcode = matches!(state.lock().unwrap().status, Status::NeedsPasscode { .. });
        let passcode_input = needs_passcode.then(|| self.ensure_passcode_input(window, cx));
        let pin_input = self.pending_pin().then(|| {
            let input = self.ensure_pin_input(window, cx);
            if std::mem::take(&mut self.live.focus_pin_label) {
                input.update(cx, |s, cx| s.focus(window, cx));
            }
            input
        });
        let theme = cx.theme().clone();
        let st = state.lock().unwrap();
        let me = st.me.clone().unwrap_or_default();
        let online = st.peers.iter().filter(|p| p.online).count();
        let connected = st.status == Status::Connected;
        let host = st.is_host() && connected;

        let (dot, status_text): (u32, SharedString) = match &st.status {
            Status::Connected if st.locked => (
                0x2f9e44,
                format!(
                    "{} · {}",
                    tr_count!("live.panel.people", online),
                    tr!("live.panel.locked")
                )
                .into(),
            ),
            Status::Connected => (0x2f9e44, tr_count!("live.panel.people", online)),
            Status::Connecting => (0xf08c00, tr!("live.panel.connecting")),
            Status::Reconnecting(_) => (0xf08c00, tr!("live.panel.reconnecting")),
            Status::NeedsPasscode { .. } => (0xf08c00, tr!("live.panel.passcode_needed")),
            Status::Ended | Status::Failed(_) | Status::Refused(_) => {
                (0xe03131, tr!("live.panel.ended"))
            }
        };

        let header = h_flex()
            .gap_1()
            .items_center()
            .child(div().size(px(9.0)).rounded_full().bg(gpui::rgb(dot)))
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(tr!("live.panel.title")),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(theme.muted_foreground)
                    .child(status_text),
            )
            .when(self.live.collapsed && st.unread > 0, |row| {
                row.child(
                    div()
                        .px_1p5()
                        .rounded_full()
                        .bg(gpui::rgb(0xe03131))
                        .text_color(gpui::white())
                        .text_xs()
                        .child(st.unread.to_string()),
                )
            })
            .when(host, |row| {
                let b = Button::new("live-manage")
                    .icon(IconName::Settings)
                    .xsmall()
                    .tooltip(tr!("live.manage.tooltip"));
                let b = if self.live.managing {
                    b.primary()
                } else {
                    b.ghost()
                };
                row.child(b.on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.live.managing = !this.live.managing;
                    this.live.ban_armed = None;
                    this.live.collapsed = false;
                    cx.notify();
                })))
            })
            .child(
                Button::new("live-copy")
                    .icon(IconName::Copy)
                    .ghost()
                    .xsmall()
                    .tooltip(tr!("live.panel.copy_link"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.copy_live_link(cx);
                    })),
            )
            .child(
                Button::new("live-collapse")
                    .icon(if self.live.collapsed {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronUp
                    })
                    .ghost()
                    .xsmall()
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.live.collapsed = !this.live.collapsed;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("live-leave")
                    .icon(IconName::Close)
                    .ghost()
                    .xsmall()
                    .tooltip(tr!("live.panel.leave"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.request_leave_live(cx);
                    })),
            );

        let mut panel = v_flex()
            .id("live-panel")
            .absolute()
            .left(px(12.0))
            .top(px(12.0))
            .w(px(PANEL_WIDTH))
            .p_2()
            .gap_2()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .text_sm()
            .shadow_lg()
            .occlude()
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .child(header);

        if self.live.collapsed {
            return Some(panel.into_any_element());
        }

        // A private session wants its passcode.
        if let (Status::NeedsPasscode { wrong }, Some(passcode_input)) =
            (&st.status, passcode_input)
        {
            let note = if *wrong {
                tr!("live.passcode.wrong")
            } else {
                tr!("live.passcode.prompt")
            };
            panel = panel
                .child(
                    div()
                        .text_xs()
                        .when(*wrong, |d| d.text_color(gpui::rgb(0xe03131)))
                        .child(note),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(div().flex_1().child(Input::new(&passcode_input).small()))
                        .child(
                            Button::new("live-passcode-join")
                                .label(tr!("live.passcode.join"))
                                .primary()
                                .xsmall()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.submit_live_passcode(cx);
                                })),
                        ),
                );
            return Some(panel.into_any_element());
        }

        // A host leaving: hand over, or end it. On their own: leave it open
        // to come back to, or end it, never without asking.
        if self.live.leaving {
            let alone = st.others_online().next().is_none();
            let mut choices = v_flex().gap_1().child(
                div()
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(if alone {
                        tr!("live.leave.alone_title")
                    } else {
                        tr!("live.leave.title")
                    }),
            );
            let another_host = st.others_online().any(|p| p.host);
            if alone {
                choices = choices
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(tr!("live.leave.alone_hint")),
                    )
                    .child(
                        Button::new("live-leave-open")
                            .label(tr!("live.leave.keep_open"))
                            .outline()
                            .xsmall()
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.leave_live_quietly(cx);
                            })),
                    );
            } else if another_host {
                choices = choices.child(
                    Button::new("live-leave-keep")
                        .label(tr!("live.leave.keep"))
                        .outline()
                        .xsmall()
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.leave_live_quietly(cx);
                        })),
                );
            } else {
                choices = choices.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(tr!("live.leave.hint")),
                );
            }
            for peer in st.others_online().filter(|p| !p.host) {
                let id = peer.id.clone();
                choices = choices.child(
                    Button::new(SharedString::from(format!("live-hand-{}", peer.id)))
                        .label(tr!("live.leave.hand_over", name = peer.name.clone()))
                        .outline()
                        .xsmall()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.hand_over_and_leave(id.clone(), cx);
                        })),
                );
            }
            choices = choices.child(
                h_flex()
                    .gap_1()
                    .child(
                        Button::new("live-leave-end")
                            .label(tr!("live.leave.end"))
                            .danger()
                            .xsmall()
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.leave_live(true, cx);
                            })),
                    )
                    .child(
                        Button::new("live-leave-cancel")
                            .label(tr!("live.leave.cancel"))
                            .ghost()
                            .xsmall()
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.live.leaving = false;
                                cx.notify();
                            })),
                    ),
            );
            return Some(panel.child(choices).into_any_element());
        }

        // People, you first, then those online: click one to follow their
        // view, or yourself to change your name or colour.
        let mut order: Vec<&live::Peer> = st.peers.iter().collect();
        order.sort_by_key(|p| (p.id != me, !p.online));
        let mut people = v_flex()
            .id("live-people")
            .max_h(px(PEOPLE_MAX_HEIGHT))
            .overflow_y_scroll()
            .p_0p5()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .gap_0p5();
        for peer in order {
            let following = self.live.follow.as_deref() == Some(peer.id.as_str());
            let is_me = peer.id == me;
            let mut name = peer.name.clone();
            if is_me {
                name.push_str(&format!(" ({})", tr!("live.panel.you")));
            }
            // What they use, and for a mapper how many unuploaded changes.
            let mut about = vec![client_label(&peer.client)];
            if peer.editor {
                let count = if is_me {
                    st.published.len()
                } else {
                    st.edits.get(&peer.id).map_or(0, |e| e.len())
                };
                about.push(tr_count!("live.panel.edits", count).to_string());
            } else {
                about.push(tr!("live.panel.watching").to_string());
            }
            if !peer.online {
                about.push(tr!("live.panel.offline").to_string());
            }
            let id = peer.id.clone();
            people = people.child(
                h_flex()
                    .id(SharedString::from(format!("live-peer-{}", peer.id)))
                    .w_full()
                    .gap_1p5()
                    .items_center()
                    .px_1p5()
                    .py_0p5()
                    .rounded_md()
                    .border_1()
                    .border_color(if following {
                        gpui::rgb(peer.rgb()).into()
                    } else {
                        gpui::transparent_black()
                    })
                    .when(!peer.online, |c| c.opacity(0.5))
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.accent))
                    .when(!is_me, |c| {
                        c.on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_follow(id.clone(), cx);
                        }))
                    })
                    .when(is_me, |c| {
                        c.tooltip(|window, cx| {
                            gpui_component::tooltip::Tooltip::new(tr!("live.rename.tooltip"))
                                .build(window, cx)
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.start_live_rename(window, cx);
                        }))
                    })
                    .child(
                        div()
                            .flex_none()
                            .size(px(8.0))
                            .rounded_full()
                            .bg(gpui::rgb(peer.rgb())),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                h_flex()
                                    .gap_1()
                                    .child(div().text_xs().truncate().child(name))
                                    .when(peer.host, |c| {
                                        c.child(
                                            div()
                                                .flex_none()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(tr!("live.panel.host")),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .truncate()
                                    .text_color(theme.muted_foreground)
                                    .child(about.join(" · ")),
                            ),
                    )
                    .when_some(
                        st.locations
                            .get(&peer.id)
                            .filter(|_| !is_me && peer.online)
                            .map(|l| l.at),
                        |c, at| {
                            c.child(
                                Button::new(SharedString::from(format!("live-locate-{}", peer.id)))
                                    .icon(IconName::Map)
                                    .ghost()
                                    .xsmall()
                                    .tooltip(tr!("live.panel.locate", name = peer.name.clone()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.fly_to(at, cx);
                                    })),
                            )
                        },
                    ),
            );
        }
        panel = panel.child(people);
        if let Some(total) = st.edits_over_limit {
            panel = panel.child(div().text_xs().text_color(gpui::rgb(0xe8590c)).child(tr!(
                "live.panel.edits_over_limit",
                shown = live::MAX_EDIT_FEATURES,
                total = total
            )));
        }
        if let (true, Some(input)) = (self.live.renaming, self.live.rename_input.clone()) {
            panel = panel.child(self.render_live_rename(&input, cx));
        }
        if let Some(name) = self
            .live
            .follow
            .as_ref()
            .and_then(|p| st.peer(p))
            .map(|p| p.name.clone())
        {
            panel = panel.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(tr!("live.panel.following", name = name)),
            );
        }

        if self.live.managing && host {
            panel = panel.child(self.render_live_host_controls(&st, &me, cx));
        }

        // Sketching tools.
        let tool = self.live.tool;
        let tool_button =
            |id: &'static str, label: SharedString, t: DrawTool, cx: &mut Context<Self>| {
                let b = Button::new(id).label(label).xsmall();
                let b = if tool == Some(t) {
                    b.primary()
                } else {
                    b.outline()
                };
                b.on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_live_tool(t, cx);
                }))
            };
        panel = panel.child(
            h_flex()
                .gap_1()
                .items_center()
                .child(tool_button(
                    "live-pen",
                    tr!("live.panel.pen"),
                    DrawTool::Pen,
                    cx,
                ))
                .child(tool_button(
                    "live-arrow",
                    tr!("live.panel.arrow"),
                    DrawTool::Arrow,
                    cx,
                ))
                .child(tool_button(
                    "live-pin",
                    tr!("live.panel.pin"),
                    DrawTool::Pin,
                    cx,
                ))
                .child(tool_button(
                    "live-erase",
                    tr!("live.panel.erase"),
                    DrawTool::Erase,
                    cx,
                ))
                .child(
                    Button::new("live-clear")
                        .icon(IconName::Delete)
                        .ghost()
                        .xsmall()
                        .tooltip(tr!("live.panel.clear"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            if let Some(conn) = &this.live.conn {
                                conn.send(ClientMsg::DrawClear { mine: true });
                            }
                        })),
                ),
        );
        if let (Some(tool), None) = (tool, &pin_input) {
            panel = panel.child(div().text_xs().text_color(theme.muted_foreground).child(
                match tool {
                    DrawTool::Pin => tr!("live.panel.pin_hint"),
                    DrawTool::Erase if host => tr!("live.panel.erase_hint_host"),
                    DrawTool::Erase => tr!("live.panel.erase_hint"),
                    _ => tr!("live.panel.draw_hint"),
                },
            ));
        }

        // The label for a pin just dropped.
        if let Some(pin_input) = &pin_input {
            panel = panel.child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(div().flex_1().child(Input::new(pin_input).small()))
                    .child(
                        Button::new("live-pin-place")
                            .label(tr!("live.pin.place"))
                            .primary()
                            .xsmall()
                            .on_click(cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.place_live_pin(window, cx);
                            })),
                    )
                    .child(
                        Button::new("live-pin-cancel")
                            .icon(IconName::Close)
                            .ghost()
                            .xsmall()
                            .tooltip(tr!("live.pin.cancel"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.cancel_live_pin(cx);
                            })),
                    ),
            );
        }

        // Chat.
        let mut lines = v_flex().gap_1();
        let shown: Vec<_> = st.chat.iter().rev().take(CHAT_SHOWN).rev().collect();
        if shown.is_empty() {
            lines = lines.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(tr!("live.panel.no_messages")),
            );
        }
        for (i, m) in shown.into_iter().enumerate() {
            let (name, rgb) = st
                .peer(&m.from)
                .map(|p| (p.name.clone(), p.rgb()))
                .unwrap_or_else(|| ("?".into(), 0x888888));
            let system = m.kind != "chat";
            let line = v_flex()
                .id(("live-chat", i))
                .px_1()
                .rounded_sm()
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(gpui::rgb(rgb))
                        .child(name),
                )
                .child(
                    div()
                        .text_xs()
                        .when(system, |d| d.italic().text_color(theme.muted_foreground))
                        .child(m.text.clone()),
                );
            lines = lines.child(line);
        }
        panel = panel.child(
            div()
                .id("live-chat-scroll")
                .max_h(px(220.0))
                .overflow_y_scroll()
                .child(lines),
        );
        panel = panel.child(Input::new(&input).small());
        if let Some(err) = &st.last_error {
            panel = panel.child(
                div()
                    .text_xs()
                    .text_color(gpui::rgb(0xe03131))
                    .child(err.clone()),
            );
        }
        drop(st);
        Some(panel.into_any_element())
    }
}
