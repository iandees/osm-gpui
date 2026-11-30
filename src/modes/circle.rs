//! Circle mode: one click places the centre, a second sets the radius and
//! makes a closed way of evenly spaced nodes. While the centre is placed, the
//! scroll wheel and `[` / `]` change how many nodes the circle will have.

use gpui::{px, CursorStyle, Pixels, Point, Window};
use osm_gpui::circle;
use osm_gpui::coordinates::LatLon;
use osm_gpui::edit_mode::EditMode;
use osm_gpui::layers::LayerId;

use super::preview::{blue, fill_square, line_width, stroke_polyline, PreviewFrame};
use crate::undo::{EditLabel, UndoableAction};
use crate::{MapViewer, Tags};
use osm_gpui::edit_ops::Recording;

/// The circle being drawn: its centre, fixed by the first click.
#[derive(Clone, Copy)]
pub(crate) struct CircleProgress {
    pub(crate) center: LatLon,
}

#[derive(Default)]
pub(crate) struct CircleState {
    pub(crate) progress: Option<CircleProgress>,
    /// Trackpad scroll not yet worth a whole step of the vertex count.
    scroll_remainder: f32,
}

impl CircleState {
    pub(super) fn is_drawing(&self) -> bool {
        self.progress.is_some()
    }
}

/// Click 1 places the centre (snapped onto a node unless `no_snap`); click 2
/// sets the radius and commits the circle.
pub(crate) fn click(view: &mut MapViewer, screen_pt: Point<Pixels>, no_snap: bool) {
    let Some(layer_id) = view.active_layer else {
        return;
    };
    match view.circle_progress().copied() {
        None => {
            let center = view.arc_point_at(layer_id, screen_pt, no_snap).geo;
            view.set_circle_progress(Some(CircleProgress { center }));
        }
        Some(CircleProgress { center }) => {
            // A click on top of the centre makes no circle; keep waiting.
            let Some(points) = view.circle_from_geo(center, view.viewport.screen_to_geo(screen_pt))
            else {
                return;
            };
            if view.commit_circle(layer_id, points) {
                view.take_circle_progress();
            }
        }
    }
}

/// Escape drops the circle being drawn, or else leaves the mode.
pub(super) fn escape(view: &mut MapViewer) {
    if view.take_circle_progress().is_none() {
        view.enter_mode(EditMode::Select);
    }
}

pub(super) fn cursor() -> CursorStyle {
    CursorStyle::Crosshair
}

/// The centre, the radius rubber band and the circle through the cursor.
pub(super) fn paint_preview(view: &MapViewer, frame: &PreviewFrame<'_>, window: &mut Window) {
    let Some(progress) = view.circle_progress().copied() else {
        return;
    };
    fill_square(window, frame.geo(progress.center), px(4.0), blue());
    let Some(cursor) = view
        .pointer
        .last_mouse_pos
        .map(|p| view.viewport.screen_to_geo(p))
    else {
        return;
    };
    stroke_polyline(
        window,
        [frame.geo(progress.center), frame.geo(cursor)],
        px(1.0),
        blue(),
    );
    if let Some(points) = view.circle_from_geo(progress.center, cursor) {
        let ring = points.iter().chain(points.first());
        stroke_polyline(window, ring.map(|g| frame.geo(*g)), line_width(), blue());
        for g in &points {
            fill_square(window, frame.geo(*g), px(2.5), blue());
        }
    }
}

impl MapViewer {
    /// Change the number of nodes the next circle gets by `delta`.
    pub(crate) fn step_circle_sides(&mut self, delta: i32) {
        self.circle_sides = circle::step_sides(self.circle_sides, delta);
    }

    /// While a circle's centre is placed, a scroll over the map changes the
    /// vertex count rather than zooming. Returns whether it did. A notched
    /// wheel steps once per notch; a trackpad steps per 24 px scrolled.
    /// Cmd/Ctrl-scroll still zooms.
    pub(crate) fn circle_scroll(&mut self, event: &gpui::ScrollWheelEvent) -> bool {
        if self.circle_progress().is_none() || event.modifiers.platform || event.modifiers.control {
            return false;
        }
        let (dy, per_step) = match event.delta {
            gpui::ScrollDelta::Lines(d) => (d.y, 1.0),
            gpui::ScrollDelta::Pixels(d) => (d.y.to_f64() as f32, 24.0),
        };
        let total = self.mode_state.circle().map_or(0.0, |s| s.scroll_remainder) + dy / per_step;
        let whole = total.trunc();
        if let Some(state) = self.mode_state.circle_mut() {
            state.scroll_remainder = total - whole;
        }
        // Scrolling up (positive delta on a natural-scrolling wheel) adds
        // vertices; the invert-scroll setting flips it like it does zoom.
        let sign = if osm_gpui::settings_store::snapshot().invert_scroll_zoom {
            -1
        } else {
            1
        };
        self.step_circle_sides(whole as i32 * sign);
        true
    }

    /// The circle around `center` through `edge` (geo coordinates), as geo
    /// points in order, with the current vertex count. The polygon is worked
    /// out in screen-pixel space, which is isotropic, so it is a true circle
    /// on screen. `None` if `edge` is too close to `center`.
    pub(crate) fn circle_from_geo(&self, center: LatLon, edge: LatLon) -> Option<Vec<LatLon>> {
        let to_screen = |g: LatLon| {
            let p = self.viewport.geo_to_screen(g);
            (p.x.to_f64(), p.y.to_f64())
        };
        let points = circle::circle_points(to_screen(center), to_screen(edge), self.circle_sides)?;
        Some(
            points
                .into_iter()
                .map(|(x, y)| {
                    self.viewport
                        .screen_to_geo(gpui::point(px(x as f32), px(y as f32)))
                })
                .collect(),
        )
    }

    /// Create the circle's nodes and one closed, untagged way through them as
    /// one undo action, and select the new way. Returns whether it did.
    pub(crate) fn commit_circle(&mut self, layer_id: LayerId, points: Vec<LatLon>) -> bool {
        if self.refuse_edit_during_upload() {
            return false;
        }
        let Some(editable) = self
            .layer_manager
            .find_layer_mut(layer_id)
            .and_then(|layer| layer.as_editable_mut())
        else {
            return false;
        };
        let mut rec = Recording::new(layer_id, editable);
        let mut ids: Vec<_> = points.iter().map(|&at| rec.add_node(at)).collect();
        ids.push(ids[0]);
        let way_id = rec.add_way(ids, Tags::new());
        let way = osm_gpui::selection::FeatureRef {
            layer_id,
            kind: osm_gpui::selection::FeatureKind::Way,
            id: way_id.get(),
        };
        self.undo_stack.push(
            UndoableAction::edit(layer_id, EditLabel::CreatedCircle, rec.into_ops())
                .selecting(vec![way]),
        );
        self.selected = vec![way];
        self.fields_panel.fields_text_inputs.clear();
        self.fields_panel.fields_text_subscribed.clear();
        self.fields_panel.fields_open_combo = None;
        self.fields_panel.fields_promoted_more_fields.clear();
        true
    }
}
