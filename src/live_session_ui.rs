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
use osm_gpui::layers::live_layer::LiveLayer;
use osm_gpui::layers::LayerId;
use osm_gpui::live_session::{
    self as live, ClientMsg, Connection, Drawing, DrawingKind, Identity, LiveState, LonLat, Status,
    View,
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
/// The server allows at most 512 KiB for a thumbnail and 8 MiB for a photo.
const MAX_THUMB_BYTES: u64 = 1024 * 1024;
const MAX_PHOTO_BYTES: u64 = 10 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum DrawTool {
    Pen,
    Arrow,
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
    pin_next: bool,
    tool: Option<DrawTool>,
    drawing_seq: u64,
    /// The peer whose view the map follows.
    follow: Option<String>,
    followed_view: Option<View>,
    collapsed: bool,
    /// Ids of the pinned messages on the map at the last tick, to repaint
    /// when one ages off.
    pins_on_map: Vec<String>,
    /// Photos whose thumbnail has been asked for (once each).
    thumbs_requested: std::collections::HashSet<String>,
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
                        this.open_live(server, c.id, c.view_url.clone(), Some(c.host_token), cx);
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
            .filter(|t| live::parse_session_link(t).is_some());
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
        let Some((server, id)) = live::parse_session_link(link) else {
            self.set_status(tr!("live.status.no_link"));
            cx.notify();
            return;
        };
        if self.live.is_active() {
            self.leave_live(false, cx);
        }
        let view_url = format!("{server}/s/{id}");
        self.open_live(server, id, view_url, None, cx);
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
            .map(|s| s.lock().unwrap().view_url.clone())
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
        self.leave_live(false, cx);
    }

    /// Connect to session `id` on `server` and show it.
    fn open_live(
        &mut self,
        server: String,
        id: String,
        view_url: String,
        host_token: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.live.epoch += 1;
        let epoch = self.live.epoch;
        let mut st = LiveState::new(id.clone(), view_url, server.clone());
        st.host_token = host_token;
        let state = Arc::new(Mutex::new(st));

        let (wake_tx, mut wake_rx) = futures::channel::mpsc::unbounded::<()>();
        let wake = Mutex::new(wake_tx);
        let notify: live::Notify = Arc::new(move || {
            let _ = wake.lock().unwrap().unbounded_send(());
        });
        let (name, osm_user) = my_name();
        let identity = Identity {
            name,
            key: live::new_client_key(),
            editor: true,
            osm_user,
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
        conn.close();
        if end {
            let (server, id, token) = {
                let st = conn.state.lock().unwrap();
                (
                    st.server.clone(),
                    st.session_id.clone(),
                    st.host_token.clone(),
                )
            };
            if let Some(token) = token {
                let http = self.http.clone();
                cx.background_executor()
                    .spawn(async move {
                        if let Err(e) = live::end_session(http.as_ref(), &server, &id, &token) {
                            eprintln!("ending the live session failed: {e}");
                        }
                    })
                    .detach();
            }
        }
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
                self.set_status(tr!("live.status.ended"));
                self.leave_live(false, cx);
                return false;
            }
            Status::Failed(why) => {
                self.set_status(why);
                self.leave_live(false, cx);
                return false;
            }
            _ => {}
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
        // Pinned chat ages off the map with nothing arriving to repaint it.
        if let Some(state) = &self.live.state {
            let pins: Vec<String> = {
                let st = state.lock().unwrap();
                st.chat_on_map(st.server_now_ms())
                    .iter()
                    .map(|m| m.id.clone())
                    .collect()
            };
            if pins != self.live.pins_on_map {
                self.live.pins_on_map = pins;
                cx.notify();
            }
        }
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
            },
            coords: vec![at],
            color,
            width: 4.0,
            label: None,
        });
        drop(st);
        cx.notify();
        true
    }

    /// A left release: finishes and sends a sketch in progress.
    pub(crate) fn live_draw_release(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(state) = self.live.state.clone() else {
            return false;
        };
        let mut st = state.lock().unwrap();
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
        let at = self.live.pin_next.then(|| {
            let pos = self.pointer.last_mouse_pos;
            lonlat(pos.map_or_else(
                || self.viewport.center(),
                |p| self.viewport.screen_to_geo(p),
            ))
        });
        if let Some(conn) = &self.live.conn {
            conn.send(ClientMsg::Chat {
                text: text.chars().take(1000).collect(),
                at,
            });
        }
        self.live.pin_next = false;
        input.update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
    }

    /// The chat box, once the panel has drawn it; for tests.
    #[cfg(test)]
    pub(crate) fn live_chat_input(&self) -> Option<Entity<InputState>> {
        self.live.chat_input.clone()
    }

    /// Whether the Live panel's chat box has focus. It sits over the map, so
    /// the map's single-key shortcuts must leave its keys alone.
    pub(crate) fn live_chat_focused(&self, window: &Window, cx: &gpui::App) -> bool {
        self.live.chat_input.as_ref().is_some_and(|input| {
            gpui::Focusable::focus_handle(input.read(cx), cx).is_focused(window)
        })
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
        self.viewport.pan_to(LatLon::new(at[1], at[0]));
        if self.viewport.zoom_level() < 16.0 {
            self.viewport.set_zoom(17.0);
        }
        cx.notify();
    }

    /// The floating Live panel, over the map's top-left corner.
    pub(crate) fn render_live_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let state = self.live.state.clone()?;
        let input = self.ensure_chat_input(window, cx);
        let theme = cx.theme().clone();
        let st = state.lock().unwrap();
        let me = st.me.clone().unwrap_or_default();
        let online = st.peers.iter().filter(|p| p.online).count();

        let (dot, status_text): (u32, SharedString) = match &st.status {
            Status::Connected => (0x2f9e44, tr_count!("live.panel.people", online)),
            Status::Connecting => (0xf08c00, tr!("live.panel.connecting")),
            Status::Reconnecting(_) => (0xf08c00, tr!("live.panel.reconnecting")),
            Status::Ended | Status::Failed(_) => (0xe03131, tr!("live.panel.ended")),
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
                    .tooltip(if st.is_host() {
                        tr!("live.panel.end")
                    } else {
                        tr!("live.panel.leave")
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        let host = this
                            .live
                            .state
                            .as_ref()
                            .is_some_and(|s| s.lock().unwrap().is_host());
                        this.leave_live(host, cx);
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

        // People: click one to follow their view.
        let mut people = h_flex().flex_wrap().gap_1();
        for peer in &st.peers {
            let following = self.live.follow.as_deref() == Some(peer.id.as_str());
            let is_me = peer.id == me;
            let mut label = peer.name.clone();
            if is_me {
                label.push_str(&format!(" ({})", tr!("live.panel.you")));
            } else if !peer.editor {
                label.push_str(&format!(" · {}", tr!("live.panel.watching")));
            }
            let id = peer.id.clone();
            people = people.child(
                h_flex()
                    .id(SharedString::from(format!("live-peer-{}", peer.id)))
                    .gap_1()
                    .items_center()
                    .px_1p5()
                    .py_0p5()
                    .rounded_md()
                    .border_1()
                    .border_color(if following {
                        gpui::rgb(peer.rgb()).into()
                    } else {
                        theme.border
                    })
                    .when(!peer.online, |c| c.opacity(0.45))
                    .when(!is_me, |c| {
                        c.cursor_pointer()
                            .hover(|s| s.bg(theme.accent))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_follow(id.clone(), cx);
                            }))
                    })
                    .child(div().size(px(8.0)).rounded_full().bg(gpui::rgb(peer.rgb())))
                    .child(div().text_xs().child(label))
                    .when(peer.host, |c| {
                        c.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(tr!("live.panel.host")),
                        )
                    })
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
                )
                .child(div().flex_1())
                .when(tool.is_some(), |row| {
                    row.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(tr!("live.panel.draw_hint")),
                    )
                }),
        );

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
            let at = m.at;
            let mut line = v_flex()
                .id(("live-chat", i))
                .px_1()
                .rounded_sm()
                .child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(gpui::rgb(rgb))
                                .child(name),
                        )
                        .when(at.is_some(), |r| {
                            r.child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(tr!("live.panel.pinned")),
                            )
                        }),
                )
                .child(
                    div()
                        .text_xs()
                        .when(system, |d| d.italic().text_color(theme.muted_foreground))
                        .child(m.text.clone()),
                );
            if let Some(at) = at {
                let id = m.id.clone();
                line = line
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.accent))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        // Back on the map for a while, if it had aged off.
                        if let Some(state) = &this.live.state {
                            state.lock().unwrap().show_chat_again(&id);
                        }
                        this.fly_to(at, cx);
                    }));
            }
            lines = lines.child(line);
        }
        panel = panel.child(
            div()
                .id("live-chat-scroll")
                .max_h(px(220.0))
                .overflow_y_scroll()
                .child(lines),
        );
        let pin_next = self.live.pin_next;
        panel = panel.child(
            h_flex()
                .gap_1()
                .items_center()
                .child(div().flex_1().child(Input::new(&input).small()))
                .child({
                    let b = Button::new("live-pin")
                        .icon(IconName::Map)
                        .xsmall()
                        .tooltip(tr!("live.panel.pin"));
                    let b = if pin_next { b.primary() } else { b.ghost() };
                    b.on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.live.pin_next = !this.live.pin_next;
                        cx.notify();
                    }))
                }),
        );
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
