//! The status bar along the bottom of the main window.
//!
//! Left side: what the app is doing or expects next — a running background
//! operation (with a spinner), else the latest transient status message,
//! else a hint for the current edit mode. Right side: pending-edit count,
//! signed-in account, cursor coordinates, and zoom level.

use gpui::{div, prelude::*, px, AnyElement, Context, SharedString};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    progress::Progress,
    spinner::Spinner,
    ActiveTheme, Disableable as _, IconName, Sizable,
};

use osm_gpui::auth;
use osm_gpui::coordinates::LatLon;
use osm_gpui::settings_store;
use osm_gpui::tr;
use osm_gpui::tr_count;
use osm_gpui::ui::style::muted_text_size;

use crate::{EditMode, MapViewer};

/// Fixed height of the status bar, shared with the map-size math in
/// `MapViewer::render`.
pub(crate) const STATUS_BAR_HEIGHT: f32 = 24.0;

/// How far along the current mode's multi-click gesture is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ModeProgress {
    /// Nothing placed yet.
    Idle,
    /// Add: a way is being drawn. Building: the first corner is placed.
    /// Arc: the start is placed. Improve: a way is chosen.
    Started,
    /// Building: both corners of the first edge are placed. Arc: start and
    /// end are placed.
    EdgePlaced,
}

/// One-line description of what the mouse and keyboard do right now.
pub(crate) fn mode_hint(
    mode: EditMode,
    progress: ModeProgress,
    has_selection: bool,
    oriented: bool,
) -> SharedString {
    match (mode, progress) {
        (EditMode::Building, ModeProgress::Idle) if oriented => {
            tr!("status.hint.building_oriented_idle")
        }
        (EditMode::Building, _) if oriented => tr!("status.hint.building_oriented_started"),
        (EditMode::Select, _) if has_selection => tr!("status.hint.select_selection"),
        (EditMode::Select, _) => tr!("status.hint.select_empty"),
        (EditMode::Add, ModeProgress::Idle) => tr!("status.hint.add_idle"),
        (EditMode::Add, _) => tr!("status.hint.add_started"),
        (EditMode::Building, ModeProgress::Idle) => tr!("status.hint.building_idle"),
        (EditMode::Building, ModeProgress::Started) => tr!("status.hint.building_started"),
        (EditMode::Building, ModeProgress::EdgePlaced) => tr!("status.hint.building_edge_placed"),
        (EditMode::Extrude, _) => tr!("status.hint.extrude"),
        (EditMode::Arc, ModeProgress::Idle) => tr!("status.hint.arc_idle"),
        (EditMode::Arc, ModeProgress::Started) => tr!("status.hint.arc_started"),
        (EditMode::Arc, ModeProgress::EdgePlaced) => tr!("status.hint.arc_end_placed"),
        (EditMode::Circle, ModeProgress::Idle) => tr!("status.hint.circle_idle"),
        (EditMode::Circle, _) => tr!("status.hint.circle_started", sides = 0),
        (EditMode::Improve, ModeProgress::Idle) => tr!("status.hint.improve_idle"),
        (EditMode::Improve, _) => tr!("status.hint.improve_way_chosen"),
        (EditMode::Fillet, _) => tr!("status.hint.fillet_idle"),
        (EditMode::Smooth, ModeProgress::Idle) => tr!("status.hint.smooth_idle"),
        (EditMode::Smooth, _) => tr!("status.hint.smooth_started"),
    }
}

/// A button's label at the status bar's own text size: `gpui-component`
/// buttons pick a fixed size of their own (12 px for `.xsmall()`), which
/// matches the bar only at the default text size.
fn bar_text(label: impl Into<SharedString>) -> gpui::Div {
    div()
        .flex_none()
        .line_height(gpui::relative(1.))
        .text_size(muted_text_size())
        .child(label.into())
}

/// "N edit(s) to upload", or `None` when there's nothing to upload.
pub(crate) fn pending_edits_label(count: usize) -> Option<SharedString> {
    match count {
        0 => None,
        n => Some(tr_count!("status.pending_edits", n)),
    }
}

impl MapViewer {
    pub(crate) fn mode_progress(&self) -> ModeProgress {
        match self.mode() {
            EditMode::Add => {
                if self.add_progress().is_some() {
                    ModeProgress::Started
                } else {
                    ModeProgress::Idle
                }
            }
            EditMode::Building => match self.building_progress() {
                None => ModeProgress::Idle,
                Some(progress) if progress.corner_b.is_none() => ModeProgress::Started,
                Some(_) => ModeProgress::EdgePlaced,
            },
            EditMode::Arc => match self.arc_progress() {
                None => ModeProgress::Idle,
                Some(progress) if progress.end.is_none() => ModeProgress::Started,
                Some(_) => ModeProgress::EdgePlaced,
            },
            EditMode::Circle => {
                if self.circle_progress().is_some() {
                    ModeProgress::Started
                } else {
                    ModeProgress::Idle
                }
            }
            EditMode::Improve => {
                if self.improve_target().is_some() {
                    ModeProgress::Started
                } else {
                    ModeProgress::Idle
                }
            }
            EditMode::Smooth => {
                if self.mode_state.is_drawing() {
                    ModeProgress::Started
                } else {
                    ModeProgress::Idle
                }
            }
            EditMode::Select | EditMode::Extrude | EditMode::Fillet => ModeProgress::Idle,
        }
    }

    /// Whether the selection is exactly one way that belongs to a relation,
    /// so the status bar can point at the side panel's Relations row (the
    /// way from a member to its relation).
    fn selected_way_is_relation_member(&self) -> bool {
        let [only] = self.selected.as_slice() else {
            return false;
        };
        only.kind == osm_gpui::selection::FeatureKind::Way
            && self
                .layer_manager
                .find_layer(only.layer_id)
                .and_then(|layer| layer.as_editable())
                .is_some_and(|editable| {
                    !editable
                        .relations_containing_way(osm_gpui::ids::WayId(only.id))
                        .is_empty()
                })
    }

    /// Total created + modified + deleted objects across all layers. The
    /// underlying diff walks the whole dataset, so it's cached and only
    /// recomputed after an edit, undo/redo, upload, or layer change.
    fn pending_edit_count(&mut self) -> usize {
        let key = (self.undo_stack.revision, self.data_generation);
        if let Some((cached_key, count)) = self.pending_edits {
            if cached_key == key {
                return count;
            }
        }
        let count = self
            .layer_manager
            .layers()
            .iter()
            .filter_map(|layer| layer.as_osm())
            .filter(|layer| layer.is_modified())
            .map(|layer| {
                let (created, modified, deleted) = layer.diff_for_upload().counts();
                created + modified + deleted
            })
            .sum();
        self.pending_edits = Some((key, count));
        count
    }

    pub(crate) fn render_status_bar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let foreground = cx.theme().foreground;

        // A status message is never cut off: it wraps onto more lines (the
        // bar grows) instead of ending in an ellipsis. The mode hints and
        // transfer progress keep the single-line form.
        let wraps = self.transfer.is_none() && self.status_message.is_some();
        let left = if let Some(progress) = self.transfer.as_ref().map(|t| t.snapshot()) {
            let cancellable = progress.is_cancellable();
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1p5()
                .text_color(foreground)
                .child(Spinner::new().xsmall())
                .child(progress.label())
                // A known total (the server sent Content-Length) gets a
                // determinate bar; otherwise the spinner and byte count do.
                .children(progress.fraction().map(|fraction| {
                    Progress::new("transfer-progress")
                        .w(px(80.0))
                        .h(px(4.0))
                        .value(fraction * 100.0)
                }))
                .when(cancellable, |row| {
                    row.child(
                        Button::new("transfer-cancel")
                            .ghost()
                            .xsmall()
                            .child(bar_text(tr!("dialog.cancel")))
                            .on_click(cx.listener(|this, _, _window, cx| this.cancel_transfer(cx))),
                    )
                })
        } else if let Some(rotating) = self.transform_status() {
            div().child(rotating)
        } else if let Some((message, _)) = self.status_message.clone() {
            div().text_color(foreground).child(message)
        } else if let Some(hint) = self.part_tool_hint() {
            div().child(hint)
        } else if self.offset_adjust.is_some() {
            div().child(tr!("status.hint.adjust_offset"))
        } else if self.photo_adjust.is_some() {
            div().child(tr!("status.hint.adjust_photo"))
        } else if let Some((id, _, _)) = self
            .selected_building_3d()
            .filter(|_| self.mode() == EditMode::Select)
        {
            // A building on the tilted map: its face handles' shortcuts.
            div().child(if id.relation {
                tr!("status.hint.select_building_3d_relation")
            } else {
                tr!("status.hint.select_building_3d")
            })
        } else if self.mode() == EditMode::Select
            && !self.selected.is_empty()
            && self
                .selected
                .iter()
                .all(|f| f.kind == osm_gpui::selection::FeatureKind::Relation)
        {
            // Relations don't move or delete; say what does work instead.
            div().child(tr!("status.hint.select_relation"))
        } else if self.mode() == EditMode::Select && self.selected_way_is_relation_member() {
            div().child(tr!("status.hint.select_member_way"))
        } else if self.mode() == EditMode::Circle && self.circle_progress().is_some() {
            div().child(tr!("status.hint.circle_started", sides = self.circle_sides))
        } else if let Some(radius) = self.fillet_preview_radius() {
            let radius = format!("{radius:.1}");
            if self.fillet_drag().is_some_and(|d| d.bend.is_some()) {
                div().child(tr!("status.hint.fillet_dragging_bend", radius = radius))
            } else {
                div().child(tr!("status.hint.fillet_dragging", radius = radius))
            }
        } else {
            div().child(mode_hint(
                self.mode(),
                self.mode_progress(),
                !self.selected.is_empty(),
                self.building_reference().is_some(),
            ))
        };

        let uploading = self.transfer.is_some();
        let pending = pending_edits_label(self.pending_edit_count());
        let server_host = settings_store::non_primary_host_label(&settings_store::api_base_url());
        let account =
            auth::stored_display_name(&auth::oauth_base_for(&settings_store::api_base_url()));
        let cursor = self
            .pointer
            .last_mouse_pos
            .map(|position| self.viewport.screen_to_geo(position));
        // The OSM API refuses downloads above the server's maximum area; say
        // so up front rather than only after a Download attempt fails.
        let too_large_to_download =
            crate::welcome::download_state(&self.viewport.visible_bounds(), false)
                == crate::welcome::DownloadState::ZoomIn;

        let segment = || div().flex_shrink_0();
        // A thin rule before each right-hand segment.
        let border = cx.theme().border;
        let sep = move || div().flex_shrink_0().w(px(1.0)).h(px(12.0)).bg(border);
        let with_sep = move |child: gpui::Div| {
            div()
                .flex()
                .flex_row()
                .flex_shrink_0()
                .items_center()
                .gap_4()
                .child(sep())
                .child(child)
        };

        div()
            .id("status-bar")
            .min_h(px(STATUS_BAR_HEIGHT))
            .w_full()
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap_4()
            .px_3()
            .bg(cx.theme().sidebar)
            .border_t_1()
            .border_color(cx.theme().border)
            .text_size(muted_text_size())
            .text_color(muted)
            .child(
                // No extra padding on a message: one line of it must fit the
                // bar's height exactly as a hint does, or the bar (and the
                // map above it) jumps each time a message comes and goes.
                left.flex_1()
                    .min_w_0()
                    .when(wraps, |left| left.whitespace_normal())
                    .when(!wraps, |left| {
                        left.overflow_hidden().whitespace_nowrap().text_ellipsis()
                    }),
            )
            .when(too_large_to_download, |bar| {
                bar.child(with_sep(segment().child(tr!("status.zoom_in_to_download"))))
            })
            // Uploads go to this server, so say so whenever it is not the
            // production one (a saved choice or `--api-server`).
            .children(server_host.map(|host| {
                with_sep(
                    segment()
                        .text_color(cx.theme().danger)
                        .font_weight(gpui::FontWeight::BOLD)
                        .child(host),
                )
            }))
            // The unsaved-edit count opens the upload dialog (the same path
            // as File > Upload, so sign-in and layer checks still apply).
            .children(pending.map(|label| {
                with_sep(
                    segment().child(
                        Button::new("status-upload")
                            .ghost()
                            .xsmall()
                            .icon(IconName::ArrowUp)
                            .child(bar_text(label))
                            .text_color(cx.theme().primary)
                            .tooltip(tr!("status.upload_tooltip"))
                            .disabled(uploading)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_upload_dialog(window, cx);
                            })),
                    ),
                )
            }))
            .child(with_sep(segment().child(match account {
                Some(name) => name.into(),
                None => tr!("status.not_signed_in"),
            })))
            .children(cursor.map(|LatLon { lat, lon }| {
                // Fixed width so the segments to its left don't jitter as
                // the digits change.
                with_sep(
                    segment()
                        .w(px(150.0))
                        .text_right()
                        .child(format!("{lat:.5}, {lon:.5}")),
                )
            }))
            .child(with_sep(
                segment().child(format!("z{:.1}", self.viewport.zoom_level())),
            ))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_hint_depends_on_selection() {
        let empty = mode_hint(EditMode::Select, ModeProgress::Idle, false, false);
        let selected = mode_hint(EditMode::Select, ModeProgress::Idle, true, false);
        assert!(empty.starts_with("Click to select"));
        assert!(selected.contains("Esc: deselect"));
    }

    #[test]
    fn drawing_hints_follow_progress() {
        assert!(mode_hint(EditMode::Add, ModeProgress::Idle, false, false).contains("start a way"));
        assert!(mode_hint(EditMode::Add, ModeProgress::Started, false, false).contains("finish"));
        assert!(
            mode_hint(EditMode::Building, ModeProgress::Idle, false, false)
                .contains("first corner")
        );
        assert!(
            mode_hint(EditMode::Building, ModeProgress::Started, false, false)
                .contains("second corner")
        );
        assert!(
            mode_hint(EditMode::Building, ModeProgress::EdgePlaced, false, false).contains("depth")
        );
    }

    #[test]
    fn oriented_building_hints() {
        let idle = mode_hint(EditMode::Building, ModeProgress::Idle, true, true);
        assert!(idle.contains("Click or drag"));
        assert!(idle.contains("aligned to the selected way"));
        let started = mode_hint(EditMode::Building, ModeProgress::Started, true, true);
        assert!(started.contains("opposite corner"));
        // Orientation is irrelevant outside Building mode.
        assert_eq!(
            mode_hint(EditMode::Select, ModeProgress::Idle, true, true),
            mode_hint(EditMode::Select, ModeProgress::Idle, true, false)
        );
    }

    #[test]
    fn the_tilted_building_hints_name_their_shortcuts() {
        for key in ["select_building_3d", "select_building_3d_relation"] {
            let hint = match key {
                "select_building_3d" => tr!("status.hint.select_building_3d"),
                _ => tr!("status.hint.select_building_3d_relation"),
            };
            assert!(!hint.starts_with("en.status."), "{hint}");
            assert!(
                hint.contains("Shift") && hint.contains("Cmd/Ctrl"),
                "{hint}"
            );
        }
        assert!(tr!("status.hint.select_building_3d").contains("Alt"));
        assert!(tr!("status.hint.select_building_3d_relation").contains("wall"));
    }

    #[test]
    fn the_member_way_hint_points_at_the_side_panel() {
        let hint = tr!("status.hint.select_member_way");
        assert!(hint.contains("relation"), "{hint}");
        assert!(!hint.starts_with("en.status."), "{hint}");
    }

    #[test]
    fn every_hint_resolves_to_a_message() {
        for mode in EditMode::ALL {
            for progress in [
                ModeProgress::Idle,
                ModeProgress::Started,
                ModeProgress::EdgePlaced,
            ] {
                for (has_selection, oriented) in
                    [(false, false), (true, false), (false, true), (true, true)]
                {
                    let hint = mode_hint(mode, progress, has_selection, oriented);
                    // A missing key renders as "<locale>.<key>".
                    assert!(!hint.starts_with("en.status."), "{hint}");
                    assert!(hint.contains(' '), "{hint}");
                }
            }
        }
    }

    #[test]
    fn pending_edits_label_pluralizes() {
        assert_eq!(pending_edits_label(0), None);
        assert_eq!(pending_edits_label(1).as_deref(), Some("1 edit to upload"));
        assert_eq!(pending_edits_label(3).as_deref(), Some("3 edits to upload"));
    }
}
