//! The object history view: the versions the OSM server has of the selected
//! node, way or relation, newest first, with what each one changed.
//!
//! A card floating over the top-left of the map rather than a modal: it does
//! not dim or block the map, so a mapper can keep editing (and selecting
//! other things) while it is open. It scrolls on its own, and shows only the
//! newest versions until "Show more" is pressed, so a history of hundreds of
//! versions stays cheap to draw.
//!
//! Not the app's undo history (the side panel's "Edit History" section).

use crate::tags::Tags;

use gpui::{
    div, prelude::*, px, relative, AnyElement, App, Context, ElementId, EventEmitter, FocusHandle,
    Focusable, SharedString, Window,
};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    label::Label,
    tooltip::Tooltip,
    v_flex, ActiveTheme as _, Icon, IconName, Sizable as _,
};

use crate::geometry_change::Shape;
use crate::object_history::{
    build_entries, format_date, format_distance, redacted_text, web_changeset_url, web_history_url,
    web_user_url, HistoryEntry, HistoryError, HistoryVersion, LastEdit, LocalObject, ObjectHistory,
    StateChange, TagChange, INITIAL_VERSIONS_SHOWN, SHOW_MORE_STEP,
};
use crate::selection::FeatureKind;
use crate::ui::restore_dialog::age_phrase;
use crate::ui::style::{body_text_size, hint, muted_text_size};
use crate::{tr, tr_count};

/// The entry whose geometry change is drawn on the map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Which {
    Local,
    Version(u32),
}

#[derive(Debug, Clone, PartialEq)]
enum Geometry {
    Loading,
    /// Local edits are drawn from `local`, which stays current.
    Local,
    Ready(Shape),
    Failed(HistoryError),
}

pub enum ViewEvent {
    /// A way version is to be drawn: its old node positions are needed.
    FetchGeometry { version: u32 },
    /// What is drawn on the map changed.
    GeometryChanged,
    /// Closed by the user (this also cancels a running request).
    Close,
    /// The Retry button after a network failure.
    Retry,
    /// "Revert tags to this version": set the object's tags to these.
    RevertTags { version: u32, tags: Tags },
}

/// Where the view is in loading the history.
#[derive(Debug, Clone, PartialEq)]
pub enum LoadState {
    Loading,
    Loaded(ObjectHistory),
    Failed(HistoryError),
}

pub struct ObjectHistoryView {
    kind: FeatureKind,
    id: i64,
    state: LoadState,
    /// The object as it is in the editor now, for "your unsaved changes".
    local: Option<LocalObject>,
    entries: Vec<HistoryEntry>,
    geometry: Option<(Which, Geometry)>,
    /// How many of `entries` are drawn.
    shown: usize,
    /// The website matching the API server, for links.
    web_base: String,
    /// The API server, for messages.
    server: String,
    focus_handle: FocusHandle,
}

impl EventEmitter<ViewEvent> for ObjectHistoryView {}

impl Focusable for ObjectHistoryView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// A clickable piece of text that opens `url` in the browser.
fn link(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    url: String,
    cx: &App,
) -> AnyElement {
    crate::ui::style::link(id, text, cx)
        .on_click(move |_, _, _| {
            let _ = open::that(&url);
        })
        .into_any_element()
}

/// The widest the last-edit line's user name gets before it is cut short
/// (the full name is in its tooltip).
const LAST_EDIT_USER_MAX_WIDTH: f32 = 140.0;

/// The width of the tag key column, so that values line up.
const TAG_KEY_WIDTH: f32 = 130.0;

/// The short form of a last edit for a row in the multi-selection list:
/// `Name · 3 months ago`.
pub fn last_edit_summary(edit: &LastEdit, now: i64) -> String {
    let user = edit
        .user
        .clone()
        .unwrap_or_else(|| tr!("object_history.unknown_user").to_string());
    match edit.timestamp {
        Some(ts) => format!(
            "{user} · {}",
            age_phrase(now.max(0) as u64, ts.max(0) as u64)
        ),
        None => user,
    }
}

/// The Selection header's muted "last edit" line: `Name · 3 months ago`, with
/// the user as a link to their website profile. Each part is a unit that never
/// splits; a long user name is cut with its full text in a tooltip. (The
/// version and changeset are in Object History.)
pub fn last_edit_line(edit: &LastEdit, web_base: &str, now: i64, cx: &App) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let mut units: Vec<AnyElement> = Vec::new();
    units.push(match &edit.user {
        Some(user) => {
            let url = web_user_url(web_base, user);
            let full = SharedString::from(user.clone());
            crate::ui::style::link("last-edit-user", full.clone(), cx)
                .max_w(px(LAST_EDIT_USER_MAX_WIDTH))
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .tooltip({
                    let full = full.clone();
                    move |window, cx| Tooltip::new(full.clone()).build(window, cx)
                })
                .on_click(move |_, _, _| {
                    let _ = open::that(&url);
                })
                .into_any_element()
        }
        None => div()
            .child(tr!("object_history.unknown_user"))
            .into_any_element(),
    });
    if let Some(ts) = edit.timestamp {
        units.push(
            div()
                .child(age_phrase(now.max(0) as u64, ts.max(0) as u64))
                .into_any_element(),
        );
    }
    let last = units.len() - 1;
    h_flex()
        .flex_wrap()
        .gap_x_1()
        .text_size(muted_text_size())
        .text_color(muted)
        .children(units.into_iter().enumerate().map(|(i, unit)| {
            h_flex()
                .gap_x_1()
                .whitespace_nowrap()
                .min_w_0()
                .child(unit)
                .when(i != last, |this| this.child("·"))
        }))
        .into_any_element()
}

/// Where a node was before and after version `number`.
fn node_shape(history: &ObjectHistory, number: u32) -> Shape {
    let Some(index) = history.versions.iter().position(|v| v.version == number) else {
        return Shape::default();
    };
    let at = |i: usize| history.versions[i].state.position.into_iter().collect();
    Shape {
        before: index.checked_sub(1).map_or_else(Vec::new, at),
        after: at(index),
    }
}

impl ObjectHistoryView {
    pub fn new(
        kind: FeatureKind,
        id: i64,
        web_base: String,
        server: String,
        cx: &mut Context<Self>,
    ) -> Self {
        ObjectHistoryView {
            kind,
            id,
            state: LoadState::Loading,
            local: None,
            entries: Vec::new(),
            geometry: None,
            shown: INITIAL_VERSIONS_SHOWN,
            web_base,
            server,
            focus_handle: cx.focus_handle(),
        }
    }

    pub fn kind_and_id(&self) -> (FeatureKind, i64) {
        (self.kind, self.id)
    }

    pub fn state(&self) -> &LoadState {
        &self.state
    }

    /// How many server versions the loaded history has (0 until loaded).
    pub fn version_count(&self) -> usize {
        match &self.state {
            LoadState::Loaded(h) => h.versions.len(),
            _ => 0,
        }
    }

    /// Whether the "Your unsaved changes" row is showing.
    pub fn has_local_row(&self) -> bool {
        self.entries
            .iter()
            .any(|e| matches!(e, HistoryEntry::Local { .. }))
    }

    pub fn set_loading(&mut self, cx: &mut Context<Self>) {
        self.state = LoadState::Loading;
        self.geometry = None;
        self.entries.clear();
        cx.notify();
    }

    pub fn set_loaded(
        &mut self,
        history: ObjectHistory,
        local: Option<LocalObject>,
        cx: &mut Context<Self>,
    ) {
        self.local = local;
        self.entries = build_entries(&history, self.local.as_ref());
        self.shown = INITIAL_VERSIONS_SHOWN;
        self.state = LoadState::Loaded(history);
        cx.notify();
    }

    pub fn set_failed(&mut self, error: HistoryError, cx: &mut Context<Self>) {
        self.state = LoadState::Failed(error);
        self.entries.clear();
        cx.notify();
    }

    /// The object changed locally (a revert, an undo): redo the diff.
    pub fn set_local(&mut self, local: Option<LocalObject>, cx: &mut Context<Self>) {
        if self.local == local {
            return;
        }
        self.local = local;
        if let LoadState::Loaded(history) = &self.state {
            self.entries = build_entries(history, self.local.as_ref());
        }
        cx.notify();
    }

    pub fn press_close(&mut self, cx: &mut Context<Self>) {
        cx.emit(ViewEvent::Close);
    }

    pub fn press_retry(&mut self, cx: &mut Context<Self>) {
        cx.emit(ViewEvent::Retry);
    }

    /// The geometry change to draw over the map, if any.
    pub fn shape_to_draw(&self) -> Option<&Shape> {
        match &self.geometry.as_ref()?.1 {
            Geometry::Ready(shape) => Some(shape),
            // Gone once the edits are undone or uploaded.
            Geometry::Local if self.has_local_row() => self.local.as_ref().map(|l| &l.shape),
            _ => None,
        }
    }

    /// "Show on map" / "Hide from map" on the entry `which`.
    pub fn press_geometry(&mut self, which: Which, cx: &mut Context<Self>) {
        if self.geometry.as_ref().is_some_and(|(w, _)| *w == which) {
            self.geometry = None;
        } else {
            let geometry = match which {
                Which::Local => Geometry::Local,
                Which::Version(version) => match (&self.state, self.kind) {
                    (LoadState::Loaded(history), FeatureKind::Node) => {
                        Geometry::Ready(node_shape(history, version))
                    }
                    (LoadState::Loaded(_), FeatureKind::Way) => {
                        cx.emit(ViewEvent::FetchGeometry { version });
                        Geometry::Loading
                    }
                    _ => return,
                },
            };
            self.geometry = Some((which, geometry));
        }
        cx.emit(ViewEvent::GeometryChanged);
        cx.notify();
    }

    /// The answer to `ViewEvent::FetchGeometry`.
    pub fn set_geometry(
        &mut self,
        version: u32,
        result: Result<Shape, HistoryError>,
        cx: &mut Context<Self>,
    ) {
        let waiting = Some((Which::Version(version), Geometry::Loading));
        if self.geometry != waiting {
            return;
        }
        let geometry = match result {
            Ok(shape) => Geometry::Ready(shape),
            Err(error) => Geometry::Failed(error),
        };
        self.geometry = Some((Which::Version(version), geometry));
        cx.emit(ViewEvent::GeometryChanged);
        cx.notify();
    }

    /// The "Show on map" button of an entry, and under it what the map is
    /// showing or why it cannot.
    fn geometry_controls(
        &self,
        which: Which,
        cx: &mut Context<Self>,
    ) -> (AnyElement, Option<AnyElement>) {
        let selected = self.geometry.as_ref().filter(|(w, _)| *w == which);
        let id = match which {
            Which::Local => 0,
            Which::Version(version) => version as usize,
        };
        let button = Button::new(("history-geometry", id))
            .outline()
            .small()
            .icon(IconName::Map)
            .label(if selected.is_some() {
                tr!("object_history.hide_geometry")
            } else {
                tr!("object_history.show_geometry")
            })
            .on_click(cx.listener(move |this, _, _, cx| this.press_geometry(which, cx)))
            .into_any_element();
        let note = selected.map(|(_, geometry)| {
            let text = match geometry {
                Geometry::Loading => tr!("object_history.geometry_loading").to_string(),
                Geometry::Failed(error) => error.message(&self.server),
                Geometry::Ready(shape) if shape.before == shape.after => {
                    tr!("object_history.geometry_same").to_string()
                }
                Geometry::Ready(_) | Geometry::Local => {
                    tr!("object_history.geometry_legend").to_string()
                }
            };
            hint(text, cx).into_any_element()
        });
        (button, note)
    }

    pub fn press_show_more(&mut self, cx: &mut Context<Self>) {
        self.shown += SHOW_MORE_STEP;
        cx.notify();
    }

    pub fn press_revert(&mut self, version: u32, cx: &mut Context<Self>) {
        if let LoadState::Loaded(history) = &self.state {
            if let Some(v) = history.version(version).filter(|v| v.visible) {
                cx.emit(ViewEvent::RevertTags {
                    version,
                    tags: v.state.tags.clone(),
                });
            }
        }
    }

    /// One tag change as a row of three columns: a `+`, `−` or `~` mark,
    /// the key, and the old and new values.
    fn tag_row(change: &TagChange, cx: &App) -> AnyElement {
        let success = cx.theme().success;
        let danger = cx.theme().danger;
        let muted = cx.theme().muted_foreground;
        let (mark, color, key, old, new) = match change {
            TagChange::Added { key, value } => ("+", success, key, None, Some(value)),
            TagChange::Removed { key, value } => ("\u{2212}", danger, key, Some(value), None),
            TagChange::Changed { key, old, new } => {
                ("~", cx.theme().warning, key, Some(old), Some(new))
            }
        };
        let value = |text: &String, color: gpui::Hsla| {
            div()
                .min_w(px(0.))
                .px_1()
                .rounded_sm()
                .bg(color.opacity(0.15))
                .child(text.clone())
        };
        h_flex()
            .items_start()
            .gap_2()
            .text_size(muted_text_size())
            .child(
                div()
                    .flex_none()
                    .w(px(10.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(color)
                    .child(mark),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(TAG_KEY_WIDTH))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(key.clone()),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w(px(0.))
                    .flex_wrap()
                    .items_start()
                    .gap_1()
                    .when_some(old, |this, old| {
                        this.child(value(old, danger).line_through().text_color(muted))
                    })
                    .when(old.is_some() && new.is_some(), |this| {
                        this.child(div().text_color(muted).child("\u{2192}"))
                    })
                    .when_some(new, |this, new| this.child(value(new, success))),
            )
            .into_any_element()
    }

    /// The tag changes as rows, then what else changed, in words.
    fn change_lines(&self, change: &StateChange, cx: &App) -> Vec<AnyElement> {
        let muted = cx.theme().muted_foreground;
        let mut lines: Vec<AnyElement> = change.tags.iter().map(|t| Self::tag_row(t, cx)).collect();

        let mut other: Vec<String> = Vec::new();
        if let Some(m) = change.moved_m {
            other.push(tr!("object_history.moved", distance = format_distance(m)).to_string());
        }
        if change.nodes_added > 0 {
            other.push(tr_count!("object_history.nodes_added", change.nodes_added).to_string());
        }
        if change.nodes_removed > 0 {
            other.push(tr_count!("object_history.nodes_removed", change.nodes_removed).to_string());
        }
        if change.nodes_moved > 0 {
            other.push(tr_count!("object_history.nodes_moved", change.nodes_moved).to_string());
        }
        if change.nodes_reordered {
            other.push(tr!("object_history.nodes_reordered").to_string());
        }
        if let Some((before, after)) = change.member_counts {
            other.push(
                tr!(
                    "object_history.members_count",
                    before = before,
                    after = after
                )
                .to_string(),
            );
        } else if change.members_changed {
            other.push(tr!("object_history.members_changed").to_string());
        }
        if change.is_empty() && change.unchanged_tags == 0 {
            other.push(tr!("object_history.no_changes").to_string());
        }
        if change.unchanged_tags > 0 {
            other.push(
                tr_count!("object_history.unchanged_tags", change.unchanged_tags).to_string(),
            );
        }
        if !other.is_empty() {
            lines.push(
                div()
                    .text_size(muted_text_size())
                    .text_color(muted)
                    .child(other.join(" \u{00b7} "))
                    .into_any_element(),
            );
        }
        lines
    }

    fn version_row(
        &self,
        index: usize,
        v: &HistoryVersion,
        change: &StateChange,
        now: i64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let size = muted_text_size();

        let mut when = String::new();
        if let Some(ts) = v.timestamp {
            when = format!(
                "{} \u{00b7} {}",
                format_date(ts),
                age_phrase(now.max(0) as u64, ts.max(0) as u64)
            );
        }
        let mut title = h_flex().gap_2().items_baseline().child(
            Label::new(tr!("object_history.version", version = v.version))
                .font_weight(gpui::FontWeight::SEMIBOLD),
        );
        if !v.visible {
            title = title.child(
                div()
                    .text_color(danger)
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(tr!("object_history.deleted")),
            );
        }
        if v.version == 1 && v.visible {
            title = title.child(
                div()
                    .text_color(cx.theme().success)
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(tr!("object_history.created")),
            );
        }
        title = title.child(hint(when, cx));

        let mut who = h_flex()
            .flex_wrap()
            .gap_x_1()
            .text_size(size)
            .text_color(muted);
        who = who.child(match &v.user {
            Some(user) => link(
                ("history-user", index),
                user.clone(),
                web_user_url(&self.web_base, user),
                cx,
            ),
            None => div()
                .child(tr!("object_history.unknown_user"))
                .into_any_element(),
        });
        if let Some(changeset) = v.changeset {
            who = who.child("\u{00b7}").child(link(
                ("history-changeset", index),
                tr!("object_history.changeset", id = changeset),
                web_changeset_url(&self.web_base, changeset),
                cx,
            ));
        }

        let mut col = v_flex().gap_0p5().pb_2().child(title).child(who);
        if v.visible || !change.is_empty() {
            col = col.children(self.change_lines(change, cx));
        }
        let version = v.version;
        // Not when the object is deleted here: there are no tags to set.
        let can_revert = v.visible
            && self.local.as_ref().is_none_or(|local| {
                local
                    .current
                    .as_ref()
                    .is_some_and(|current| current.tags != v.state.tags)
            });
        // A way's nodes can move without its node list changing, so every
        // way version can be drawn. A node only where its position changed.
        let can_draw = match self.kind {
            FeatureKind::Way => true,
            FeatureKind::Node => change.moved_m.is_some() || !v.visible || v.version == 1,
            FeatureKind::Relation => false,
        };
        let geometry = can_draw.then(|| self.geometry_controls(Which::Version(version), cx));
        let (show, note) = geometry.map_or((None, None), |(show, note)| (Some(show), note));
        if show.is_some() || can_revert {
            col = col.child(h_flex().pt_1().gap_2().flex_wrap().children(show).when(
                can_revert,
                |this| {
                    this.child(
                        Button::new(("history-revert", index))
                            .outline()
                            .small()
                            .icon(IconName::Undo)
                            .label(tr!("object_history.revert_tags"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.press_revert(version, cx);
                            })),
                    )
                },
            ));
        }
        col.children(note).into_any_element()
    }

    fn list(&mut self, history: &ObjectHistory, now: i64, cx: &mut Context<Self>) -> AnyElement {
        let border = cx.theme().border;
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut version_rows = 0usize;
        let mut hidden = 0usize;
        for (i, entry) in self.entries.iter().enumerate() {
            if i >= self.shown {
                if matches!(entry, HistoryEntry::Version { .. }) {
                    hidden += 1;
                }
                continue;
            }
            let row = match entry {
                HistoryEntry::Local { change, deleted } => {
                    let mut col = v_flex().gap_0p5().pb_2().child(
                        Label::new(tr!("object_history.unsaved"))
                            .font_weight(gpui::FontWeight::SEMIBOLD),
                    );
                    col = if *deleted {
                        col.child(
                            div()
                                .text_color(cx.theme().danger)
                                .child(tr!("object_history.deleted_here")),
                        )
                    } else {
                        col.children(self.change_lines(change, cx))
                    };
                    let shaped = *deleted
                        || change.nodes_added + change.nodes_removed + change.nodes_moved > 0
                        || change.nodes_reordered
                        || change.moved_m.is_some();
                    if shaped && self.kind != FeatureKind::Relation {
                        let (show, note) = self.geometry_controls(Which::Local, cx);
                        col = col.child(h_flex().pt_1().child(show)).children(note);
                    }
                    col.into_any_element()
                }
                HistoryEntry::Outdated { copy, latest } => div()
                    .pb_2()
                    .text_size(muted_text_size())
                    .text_color(cx.theme().warning)
                    .child(tr!("object_history.outdated", copy = copy, latest = latest))
                    .into_any_element(),
                HistoryEntry::Version { index, change } => {
                    version_rows += 1;
                    match history.versions.get(*index) {
                        Some(v) => self.version_row(*index, v, change, now, cx),
                        None => continue,
                    }
                }
                HistoryEntry::Redacted { from, to } => hint(redacted_text(*from, *to), cx)
                    .pb_2()
                    .italic()
                    .into_any_element(),
            };
            rows.push(
                div()
                    .border_b_1()
                    .border_color(border)
                    .pt_2()
                    .child(row)
                    .into_any_element(),
            );
        }
        let _ = version_rows;
        if hidden > 0 {
            rows.push(
                div()
                    .py_2()
                    .child(
                        Button::new("history-show-more")
                            .ghost()
                            .small()
                            .label(tr_count!("object_history.show_more", hidden))
                            .on_click(cx.listener(|this, _, _, cx| this.press_show_more(cx))),
                    )
                    .into_any_element(),
            );
        }
        div()
            .id("object-history-list")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .px_3()
            .flex()
            .flex_col()
            .children(rows)
            .into_any_element()
    }
}

impl Render for ObjectHistoryView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = now_secs();
        let muted = cx.theme().muted_foreground;
        let kind_label = match self.kind {
            FeatureKind::Node => tr!("panel.selection.node"),
            FeatureKind::Way => tr!("panel.selection.way"),
            FeatureKind::Relation => tr!("panel.selection.relation"),
        };

        let header = h_flex()
            .px_3()
            .py_2()
            .gap_2()
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(tr!("object_history.title", kind = kind_label, id = self.id)),
            )
            .child(
                Button::new("history-close")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::Close))
                    .tooltip(tr!("dialog.close"))
                    .on_click(cx.listener(|this, _, _, cx| this.press_close(cx))),
            );

        let body: AnyElement = match self.state.clone() {
            LoadState::Loading => div()
                .p_3()
                .text_color(muted)
                .child(tr!("object_history.loading"))
                .into_any_element(),
            LoadState::Failed(error) => {
                let mut col = v_flex().p_3().gap_2().child(
                    div()
                        .text_color(cx.theme().danger)
                        .child(error.message(&self.server)),
                );
                if error.is_retryable() {
                    col = col.child(
                        div().child(
                            Button::new("history-retry")
                                .small()
                                .label(tr!("object_history.retry"))
                                .on_click(cx.listener(|this, _, _, cx| this.press_retry(cx))),
                        ),
                    );
                }
                col.into_any_element()
            }
            LoadState::Loaded(history) => self.list(&history, now, cx),
        };

        let footer = h_flex()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(div().text_size(body_text_size()).child(link(
                "history-open-web",
                tr!("object_history.open_web"),
                web_history_url(&self.web_base, self.kind, self.id),
                cx,
            )));

        v_flex()
            .id("object-history-view")
            .track_focus(&self.focus_handle)
            .absolute()
            .top_4()
            .left_4()
            .w(px(440.))
            .max_h(relative(0.9))
            .bg(cx.theme().popover)
            .text_color(cx.theme().popover_foreground)
            .border_1()
            .border_color(cx.theme().border)
            .rounded_lg()
            .shadow_lg()
            .overflow_hidden()
            .occlude()
            .child(header)
            .child(body)
            .child(footer)
    }
}
