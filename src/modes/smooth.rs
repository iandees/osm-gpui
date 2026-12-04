//! Smooth mode: build a curved line quickly. Each click adds a point the
//! curve passes through, smoothly; a press-and-drag adds a point and pulls out
//! the direction (and strength) the curve leaves it in, like a drawing
//! program's pen tool. The curve so far is re-smoothed as each point goes
//! down and shown live, with the cursor as the next point. Double-click or
//! Enter finishes it as a way with nodes along the curve; clicking the first
//! point closes it into a ring. Points snap onto nearby nodes and ways
//! (hold Alt to not snap), so the curve can start from, end on or pass
//! through existing features.

use gpui::{px, CursorStyle, Pixels, Point, Window};
use osm_gpui::coordinates::LatLon;
use osm_gpui::edit_mode::EditMode;
use osm_gpui::geometry::LocalProjection;
use osm_gpui::interaction;
use osm_gpui::smooth_curve::{self, Anchor};

use super::arc::ArcPoint;
use super::preview::{blue, fill_square, stroke_polyline, stroke_ring, PreviewFrame};
use crate::undo::EditLabel;
use crate::MapViewer;

/// A placed point of the curve, and the outgoing control point a drag gave
/// it.
#[derive(Clone, Copy)]
pub(crate) struct SmoothAnchor {
    pub(crate) point: ArcPoint,
    pub(crate) handle: Option<LatLon>,
}

/// The curve being drawn: its points so far (at least one).
#[derive(Clone, Default)]
pub(crate) struct SmoothProgress {
    pub(crate) anchors: Vec<SmoothAnchor>,
}

/// The left button is down: the point the press will place, and whether it
/// is on the curve's first point (which closes the curve).
#[derive(Clone, Copy)]
pub(crate) struct SmoothPress {
    pub(crate) down: Point<Pixels>,
    pub(crate) point: ArcPoint,
    pub(crate) closes: bool,
}

#[derive(Default)]
pub(crate) struct SmoothState {
    pub(crate) progress: Option<SmoothProgress>,
    pub(crate) press: Option<SmoothPress>,
}

impl SmoothState {
    pub(super) fn is_drawing(&self) -> bool {
        self.progress.is_some()
    }
}

/// A new point this close (screen pixels) to the last one is the same point.
const SAME_POINT_PX: f64 = 3.0;

fn screen_dist(view: &MapViewer, a: LatLon, b: Point<Pixels>) -> f64 {
    let p = view.viewport.geo_to_screen(a);
    (p.x - b.x).to_f64().hypot((p.y - b.y).to_f64())
}

/// Every press in Smooth mode is the mode's: it places a point on release.
pub(super) fn press(view: &mut MapViewer, position: Point<Pixels>, modifiers: gpui::Modifiers) {
    let Some(layer_id) = view.active_layer else {
        return;
    };
    let no_snap = osm_gpui::snap::snapping_disabled(modifiers.alt, modifiers.control);
    let first = view
        .smooth_progress()
        .filter(|p| p.anchors.len() >= 3)
        .map(|p| p.anchors[0]);
    let closes = first.is_some_and(|f| {
        screen_dist(view, f.point.geo, position)
            <= osm_gpui::layers::node_markers::FULL_HIT_RADIUS as f64
    });
    let point = match first {
        Some(f) if closes => f.point,
        _ => view.arc_point_at(layer_id, position, no_snap),
    };
    view.set_smooth_press(Some(SmoothPress {
        down: position,
        point,
        closes,
    }));
}

/// Place the pressed point: with its handle at `up_pos` if the press was
/// dragged. The second click of a double-click finishes the curve, and a
/// click on the first point closes it.
pub(super) fn release(view: &mut MapViewer, click_count: usize, up_pos: Point<Pixels>) -> bool {
    let Some(press) = view.take_smooth_press() else {
        return false;
    };
    let dragged = (up_pos - press.down).magnitude() >= interaction::DRAG_THRESHOLD as f64;
    if !dragged && click_count >= 2 && view.smooth_progress().is_some() {
        view.finish_smooth(false);
        return true;
    }
    if press.closes && !dragged {
        view.finish_smooth(true);
        return true;
    }
    let handle = dragged.then(|| view.viewport.screen_to_geo(up_pos));
    let mut progress = view.take_smooth_progress().unwrap_or_default();
    match progress.anchors.last_mut() {
        // Pressing on the last point again: a drag re-aims its handle, a
        // click does nothing (no zero-length span).
        Some(last) if screen_dist(view, last.point.geo, press.down) < SAME_POINT_PX => {
            if handle.is_some() {
                last.handle = handle;
            }
        }
        _ => progress.anchors.push(SmoothAnchor {
            point: press.point,
            handle,
        }),
    }
    view.set_smooth_progress(Some(progress));
    true
}

/// Presses are handled by `press`/`release`; there is no separate click.
pub(super) fn click() {}

/// Escape drops the curve being drawn, or else leaves the mode.
pub(super) fn escape(view: &mut MapViewer) {
    let had_press = view.take_smooth_press().is_some();
    if view.take_smooth_progress().is_none() && !had_press {
        view.enter_mode(EditMode::Select);
    }
}

pub(super) fn cursor() -> CursorStyle {
    CursorStyle::Crosshair
}

/// The curve so far, continued to the cursor (or to the point being pressed,
/// bent by its drag), with the placed points and drag handles marked.
pub(super) fn paint_preview(view: &MapViewer, frame: &PreviewFrame<'_>, window: &mut Window) {
    let Some(mouse) = view.pointer.last_mouse_pos else {
        return;
    };
    let Some(layer_id) = view.active_layer else {
        return;
    };
    let mut anchors: Vec<SmoothAnchor> = view
        .smooth_progress()
        .map(|p| p.anchors.clone())
        .unwrap_or_default();
    let mut closed = false;
    match view.smooth_press().copied() {
        Some(press) => {
            let dragged = (mouse - press.down).magnitude() >= interaction::DRAG_THRESHOLD as f64;
            let handle = dragged.then(|| view.viewport.screen_to_geo(mouse));
            let on_last = anchors
                .last()
                .is_some_and(|l| screen_dist(view, l.point.geo, press.down) < SAME_POINT_PX);
            if press.closes && !dragged {
                closed = true;
            } else if on_last {
                if let (Some(last), Some(_)) = (anchors.last_mut(), handle) {
                    last.handle = handle;
                }
            } else {
                anchors.push(SmoothAnchor {
                    point: press.point,
                    handle,
                });
            }
        }
        None if !anchors.is_empty() => {
            let first = anchors[0];
            if anchors.len() >= 3
                && screen_dist(view, first.point.geo, mouse)
                    <= osm_gpui::layers::node_markers::FULL_HIT_RADIUS as f64
            {
                closed = true;
                stroke_ring(window, frame.geo(first.point.geo), px(8.0), px(2.0), blue());
            } else {
                let no_snap = osm_gpui::snap::snapping_disabled(
                    view.pointer.last_modifiers.alt,
                    view.pointer.last_modifiers.control,
                );
                anchors.push(SmoothAnchor {
                    point: view.arc_point_at(layer_id, mouse, no_snap),
                    handle: None,
                });
            }
        }
        None => return,
    }
    if let Some((points, _)) = view.smooth_curve_geo(&anchors, closed) {
        let path = points
            .iter()
            .chain(closed.then(|| &points[0]))
            .map(|g| frame.geo(*g));
        stroke_polyline(window, path, px(2.0), blue());
    }
    for a in &anchors {
        let p = frame.geo(a.point.geo);
        fill_square(window, p, px(3.5), blue());
        if let Some(h) = a.handle {
            let h = frame.geo(h);
            let mirror = gpui::point(p.x * 2.0 - h.x, p.y * 2.0 - h.y);
            stroke_polyline(window, [mirror, p, h], px(1.0), blue());
            stroke_ring(window, h, px(3.0), px(1.5), blue());
            stroke_ring(window, mirror, px(3.0), px(1.5), blue());
        }
    }
}

impl MapViewer {
    /// The curve through `anchors` as geo points, with each anchor's index
    /// among them. The anchors keep their exact positions. Worked out in
    /// metres around the first anchor. `None` for no anchors.
    pub(crate) fn smooth_curve_geo(
        &self,
        anchors: &[SmoothAnchor],
        closed: bool,
    ) -> Option<(Vec<LatLon>, Vec<usize>)> {
        let proj = LocalProjection::new(anchors.first()?.point.geo);
        let planar: Vec<Anchor> = anchors
            .iter()
            .map(|a| Anchor {
                p: proj.project(a.point.geo),
                handle: a.handle.map(|h| proj.project(h)),
            })
            .collect();
        let curve = smooth_curve::flatten(&planar, closed, smooth_curve::TOLERANCE_M);
        let mut points: Vec<LatLon> = curve.points.iter().map(|&p| proj.unproject(p)).collect();
        for (a, &i) in anchors.iter().zip(&curve.anchor_index) {
            points[i] = a.point.geo;
        }
        Some((points, curve.anchor_index))
    }

    /// Finish the curve being drawn: create its way (closed into a ring if
    /// `closed`) when it has at least two points, and stop drawing.
    pub(crate) fn finish_smooth(&mut self, closed: bool) {
        self.set_smooth_press(None);
        let Some(progress) = self.take_smooth_progress() else {
            return;
        };
        let Some(layer_id) = self.active_layer else {
            return;
        };
        let anchors = progress.anchors;
        if anchors.len() < 2 || (closed && anchors.len() < 3) {
            return;
        }
        if self.refuse_edit_during_upload() {
            return;
        }
        let Some((points, index)) = self.smooth_curve_geo(&anchors, closed) else {
            return;
        };
        let snaps: Vec<(usize, ArcPoint)> = anchors
            .iter()
            .zip(index)
            .filter(|(a, _)| a.point.snap.is_some())
            .map(|(a, i)| (i, a.point))
            .collect();
        self.create_way_through(
            layer_id,
            points,
            &snaps,
            closed,
            EditLabel::Text(osm_gpui::tr!("history.drew_curve").to_string()),
        );
    }

    /// Take back the curve's last point (Backspace). Returns whether there
    /// was a point to take back.
    pub(crate) fn remove_last_smooth_anchor(&mut self) -> bool {
        let Some(mut progress) = self.take_smooth_progress() else {
            return false;
        };
        progress.anchors.pop();
        if !progress.anchors.is_empty() {
            self.set_smooth_progress(Some(progress));
        }
        true
    }
}
