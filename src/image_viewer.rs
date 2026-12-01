//! A picture shown full size in a pane above the map, with zoom (wheel, Cmd or Ctrl +
//! trackpad scroll, pinch, double-click to reset) and pan (drag, or trackpad
//! scroll). Escape or the close button closes it. Extension panels open it
//! with a double-click on a picture. A 360° photo (an equirectangular
//! picture, twice as wide as tall) opens as a look-around view instead:
//! drag or scroll to turn, wheel or pinch to change the field of view.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{div, img, prelude::*, px, AnyElement, Context, RenderImage, Window};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    IconName,
};
use osm_gpui::settings_store;
use osm_gpui::tr;

use osm_gpui::extensions::runtime::Neighbor;

use crate::panorama::{self, Look};
use crate::MapViewer;

const MAX_ZOOM: f32 = 12.0;

/// Decode downloaded image bytes into what gpui draws (BGRA).
pub(crate) fn decode(bytes: &[u8]) -> Result<RenderImage, String> {
    let img = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    let mut rgba = img.to_rgba8();
    for px in rgba.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    let mut frames = smallvec::SmallVec::new();
    frames.push(image::Frame::new(rgba));
    Ok(RenderImage::new(frames))
}

/// Zoom and pan of the full-size picture. It is drawn in a box the size of
/// the window, scaled by `zoom` about the window's top-left and shifted by
/// `(x, y)`; at zoom 1 it is fitted whole and cannot be moved.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct View {
    zoom: f32,
    x: f32,
    y: f32,
    /// A drag in progress: where it started and the offset then.
    drag: Option<((f32, f32), (f32, f32))>,
}

impl Default for View {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            x: 0.0,
            y: 0.0,
            drag: None,
        }
    }
}

impl View {
    /// Keep the scaled box covering the window.
    fn clamp(&mut self, w: f32, h: f32) {
        self.zoom = self.zoom.clamp(1.0, MAX_ZOOM);
        self.x = self.x.clamp(w - w * self.zoom, 0.0);
        self.y = self.y.clamp(h - h * self.zoom, 0.0);
    }

    /// Multiply the zoom by `factor`, keeping the point under `(px, py)`
    /// (window pixels) where it is.
    fn zoom_at(&mut self, px: f32, py: f32, factor: f32, w: f32, h: f32) {
        let old = self.zoom;
        let new = (old * factor).clamp(1.0, MAX_ZOOM);
        let k = new / old;
        self.x = px - (px - self.x) * k;
        self.y = py - (py - self.y) * k;
        self.zoom = new;
        self.clamp(w, h);
    }

    fn pan_by(&mut self, dx: f32, dy: f32, w: f32, h: f32) {
        self.x += dx;
        self.y += dy;
        self.clamp(w, h);
    }
}

/// A 360° photo's look-around state, and the flat picture last drawn from it.
struct Pano {
    look: Look,
    /// A drag in progress: where it started and the look then.
    drag: Option<((f32, f32), Look)>,
    frame: Option<(Look, (u32, u32), Arc<RenderImage>)>,
    /// When the look last changed.
    moved: Instant,
}

/// Where a picture opened from an extension's panel comes from, so the
/// viewer can follow the panel when the extension shows another picture
/// (a neighbour's arrow was clicked).
#[derive(Clone, Debug)]
pub(crate) struct ViewerSource {
    pub extension: String,
    pub panel: String,
    pub url: String,
    /// The compass direction the picture faces, when known.
    pub heading: Option<f32>,
    pub neighbors: Vec<Neighbor>,
}

/// A side of the view an arrow to a neighbour sits on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Side {
    Forward,
    Right,
    Back,
    Left,
}

impl Side {
    /// Its place in the array [`sides`] returns.
    pub(crate) fn index(self) -> usize {
        self as usize
    }

    /// How far round from straight ahead it is, degrees (clockwise).
    fn centre(self) -> f32 {
        match self {
            Side::Forward => 0.0,
            Side::Right => 90.0,
            Side::Back => 180.0,
            Side::Left => -90.0,
        }
    }

    pub(crate) fn tooltip(self) -> gpui::SharedString {
        match self {
            Side::Forward => tr!("image_viewer.forward"),
            Side::Right => tr!("image_viewer.right"),
            Side::Back => tr!("image_viewer.back"),
            Side::Left => tr!("image_viewer.left"),
        }
    }
}

/// The neighbour to show on each side (indexed by [`Side::index`]) of a
/// view facing compass `heading`: of those whose bearing lies in a side's
/// quarter, the one closest to straight that way.
pub(crate) fn sides(neighbors: &[Neighbor], heading: f32) -> [Option<&Neighbor>; 4] {
    let mut out: [Option<(f32, &Neighbor)>; 4] = [None; 4];
    for n in neighbors {
        let relative = (n.bearing - heading + 540.0).rem_euclid(360.0) - 180.0;
        let side = match relative.abs() {
            a if a <= 45.0 => Side::Forward,
            a if a > 135.0 => Side::Back,
            _ if relative > 0.0 => Side::Right,
            _ => Side::Left,
        };
        let off = ((relative - side.centre() + 540.0).rem_euclid(360.0) - 180.0).abs();
        if out[side.index()].is_none_or(|(best, _)| off < best) {
            out[side.index()] = Some((off, n));
        }
    }
    out.map(|o| o.map(|(_, n)| n))
}

/// The picture open full size, if any.
pub(crate) struct Open {
    image: Arc<RenderImage>,
    view: View,
    /// Set for a 360° photo, which ignores `view`.
    pano: Option<Pano>,
    /// The size of the pane the picture is drawn in, as of the last frame.
    pane: (f32, f32),
    /// The panel picture shown, followed as the panel changes.
    pub(crate) source: Option<ViewerSource>,
    /// The panel shows another picture that is still downloading.
    pub(crate) loading: bool,
}

/// Window position of the pane's top-left corner.
pub(crate) fn pane_origin() -> (f32, f32) {
    (
        MapViewer::MODE_PANEL_WIDTH,
        crate::menu::top_chrome_height().as_f32(),
    )
}

impl Open {
    fn new(image: Arc<RenderImage>, source: Option<ViewerSource>) -> Self {
        let size = image.size(0);
        let pano =
            panorama::is_equirectangular(size.width.0.max(0) as u32, size.height.0.max(0) as u32)
                .then(|| Pano {
                    look: Look::default(),
                    drag: None,
                    frame: None,
                    moved: Instant::now() - Duration::from_secs(1),
                });
        Self {
            image,
            view: View::default(),
            pano,
            pane: (1.0, 1.0),
            source,
            loading: false,
        }
    }

    /// The picture being shown.
    pub(crate) fn image(&self) -> &Arc<RenderImage> {
        &self.image
    }

    /// Show another picture in place of this one, keeping the pane.
    pub(crate) fn show(&mut self, image: Arc<RenderImage>, source: ViewerSource) {
        let pane = self.pane;
        *self = Open::new(image, Some(source));
        self.pane = pane;
    }

    /// Window position to pane-local.
    fn local(x: f32, y: f32) -> (f32, f32) {
        let (ox, oy) = pane_origin();
        (x - ox, y - oy)
    }

    fn zoom_at(&mut self, x: f32, y: f32, factor: f32) {
        let (w, h) = self.pane;
        let (x, y) = Self::local(x, y);
        match &mut self.pano {
            Some(p) => p.look.zoom_by(factor),
            None => self.view.zoom_at(x, y, factor, w, h),
        }
    }

    fn pan_by(&mut self, dx: f32, dy: f32) {
        let (w, h) = self.pane;
        match &mut self.pano {
            Some(p) => p.look.turn_by_pixels(dx, dy, w),
            None => self.view.pan_by(dx, dy, w, h),
        }
    }

    fn reset(&mut self) {
        self.view = View::default();
        if let Some(p) = &mut self.pano {
            p.look = Look::default();
        }
    }

    fn press(&mut self, x: f32, y: f32) {
        match &mut self.pano {
            Some(p) => p.drag = Some(((x, y), p.look)),
            None => self.view.drag = Some(((x, y), (self.view.x, self.view.y))),
        }
    }

    fn drag_to(&mut self, x: f32, y: f32) {
        let (w, h) = self.pane;
        match &mut self.pano {
            Some(Pano {
                look,
                drag: Some(((sx, sy), start)),
                ..
            }) => {
                *look = *start;
                look.turn_by_pixels(x - *sx, y - *sy, w);
            }
            Some(_) => {}
            None => {
                let Some(((sx, sy), (ox, oy))) = self.view.drag else {
                    return;
                };
                self.view.x = ox + (x - sx);
                self.view.y = oy + (y - sy);
                self.view.clamp(w, h);
            }
        }
    }

    fn release(&mut self) {
        self.view.drag = None;
        if let Some(p) = &mut self.pano {
            p.drag = None;
        }
    }

    fn dragging(&self) -> bool {
        self.view.drag.is_some() || self.pano.as_ref().is_some_and(|p| p.drag.is_some())
    }

    /// The compass direction the viewer looks: the way the picture faces,
    /// turned by where a 360 photo is looked at.
    fn view_heading(&self) -> f32 {
        let facing = self.source.as_ref().and_then(|s| s.heading).unwrap_or(0.0);
        facing + self.pano.as_ref().map_or(0.0, |p| p.look.yaw.to_degrees())
    }

    /// The neighbour to go to on `side` of what is in view, if there is one.
    fn neighbor(&self, side: Side) -> Option<&Neighbor> {
        let source = self.source.as_ref()?;
        sides(&source.neighbors, self.view_heading())[side.index()]
    }
}

impl MapViewer {
    /// Open a picture that has no panel behind it (no arrows, nothing to
    /// follow).
    #[allow(dead_code)]
    pub(crate) fn open_image_viewer(&mut self, image: Arc<RenderImage>, cx: &mut Context<Self>) {
        self.image_viewer = Some(Open::new(image, None));
        self.retire_canvas();
        cx.notify();
    }

    /// Open a picture from an extension's panel; the viewer follows that
    /// panel and shows arrows for the picture's neighbours.
    pub(crate) fn open_image_viewer_from(
        &mut self,
        image: Arc<RenderImage>,
        source: ViewerSource,
        cx: &mut Context<Self>,
    ) {
        self.image_viewer = Some(Open::new(image, Some(source)));
        self.retire_canvas();
        cx.notify();
    }

    /// Escape closes the viewer. Returns whether one was open.
    pub(crate) fn close_image_viewer(&mut self) -> bool {
        self.image_viewer.take().is_some()
    }

    /// The pane's size in the window: the map column's width, half its
    /// height when a picture is open, none otherwise.
    pub(crate) fn image_viewer_pane_size(
        &self,
        window_size: gpui::Size<gpui::Pixels>,
    ) -> (f32, f32) {
        if self.image_viewer.is_none() && self.extension_canvas.is_none() {
            return (0.0, 0.0);
        }
        let width = window_size.width.as_f32() - self.side_panel_width - Self::MODE_PANEL_WIDTH;
        let column = window_size.height.as_f32()
            - crate::status_bar::STATUS_BAR_HEIGHT
            - crate::menu::top_chrome_height().as_f32();
        (width.max(1.0), (column * 0.5).floor().max(1.0))
    }

    /// An arrow to the neighbour on `side`, or a blank of its size.
    fn viewer_arrow(&self, side: Side, icon: IconName, cx: &mut Context<Self>) -> AnyElement {
        let Some(open) = self.image_viewer.as_ref() else {
            return div().size_8().into_any_element();
        };
        let (Some(neighbor), Some(source)) = (open.neighbor(side), open.source.as_ref()) else {
            return div().size_8().into_any_element();
        };
        let (extension, id) = (source.extension.clone(), neighbor.id.clone());
        Button::new(("image-viewer-go", side.index()))
            .icon(icon)
            .tooltip(side.tooltip())
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(open) = this.image_viewer.as_mut() {
                    open.loading = true;
                }
                this.extension_marker_clicked(&extension, &id, cx);
                cx.notify();
            }))
            .into_any_element()
    }

    pub(crate) fn render_image_viewer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (w, h) = self.image_viewer_pane_size(window.viewport_size());
        let open = self.image_viewer.as_mut()?;
        open.pane = (w, h);
        let dragging = open.dragging();
        let loading = open.loading;

        let picture = if let Some(pano) = &mut open.pano {
            // While the look is changing, draw small so it keeps up; a
            // moment after it stops, draw it sharp.
            if !matches!(&pano.frame, Some((l, _, _)) if *l == pano.look) {
                pano.moved = Instant::now();
            }
            let settle = Duration::from_millis(200);
            let draft = pano.moved.elapsed() < settle;
            let out = panorama::out_size(w, h, draft);
            let fresh = matches!(&pano.frame, Some((l, o, _)) if *l == pano.look && *o == out);
            if draft {
                let wait = settle.saturating_sub(pano.moved.elapsed()) + Duration::from_millis(20);
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(wait).await;
                    let _ = this.update(cx, |_, cx| cx.notify());
                })
                .detach();
            }
            if !fresh {
                if let Some(image) = panorama::render(&open.image, pano.look, out.0, out.1) {
                    let new = (pano.look, out, Arc::new(image));
                    if let Some((_, _, old)) = pano.frame.replace(new) {
                        let _ = window.drop_image(old);
                    }
                }
            }
            pano.frame.as_ref().map(|(_, _, f)| {
                img(f.clone())
                    .absolute()
                    .left(px(0.0))
                    .top(px(0.0))
                    .w(px(w))
                    .h(px(h))
                    .object_fit(gpui::ObjectFit::Fill)
            })
        } else {
            let view = open.view;
            Some(
                img(open.image.clone())
                    .absolute()
                    .left(px(view.x))
                    .top(px(view.y))
                    .w(px(w * view.zoom))
                    .h(px(h * view.zoom))
                    .object_fit(gpui::ObjectFit::Contain),
            )
        };

        let has_neighbors = self
            .image_viewer
            .as_ref()
            .and_then(|o| o.source.as_ref())
            .is_some_and(|s| !s.neighbors.is_empty());
        let arrows = has_neighbors.then(|| {
            div()
                .absolute()
                .bottom_3()
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_1()
                        .when(loading, |d| d.opacity(0.5))
                        .child(self.viewer_arrow(Side::Forward, IconName::ArrowUp, cx))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .gap_1()
                                .child(self.viewer_arrow(Side::Left, IconName::ArrowLeft, cx))
                                .child(self.viewer_arrow(Side::Back, IconName::ArrowDown, cx))
                                .child(self.viewer_arrow(Side::Right, IconName::ArrowRight, cx)),
                        ),
                )
        });

        Some(
            div()
                .id("image-viewer")
                .relative()
                .flex_shrink_0()
                .w_full()
                .h(px(h))
                .overflow_hidden()
                .bg(gpui::rgb(0x101010))
                .when(dragging, |d| d.cursor_grabbing())
                .when(!dragging, |d| d.cursor_grab())
                .on_scroll_wheel(cx.listener(|this, ev: &gpui::ScrollWheelEvent, _, cx| {
                    let (px_, py_) = (ev.position.x.as_f32(), ev.position.y.as_f32());
                    let sign = if settings_store::snapshot().invert_scroll_zoom {
                        -1.0
                    } else {
                        1.0
                    };
                    let zoom_modifier = ev.modifiers.platform || ev.modifiers.control;
                    let Some(view) = this.image_viewer.as_mut() else {
                        return;
                    };
                    match ev.delta {
                        gpui::ScrollDelta::Lines(d) => {
                            view.zoom_at(px_, py_, (sign * d.y * 0.15).exp())
                        }
                        gpui::ScrollDelta::Pixels(d) if zoom_modifier => {
                            view.zoom_at(px_, py_, (sign * d.y.as_f32() * 0.01).exp())
                        }
                        gpui::ScrollDelta::Pixels(d) => view.pan_by(d.x.as_f32(), d.y.as_f32()),
                    }
                    cx.notify();
                }))
                .on_pinch(cx.listener(|this, ev: &gpui::PinchEvent, _, cx| {
                    if let Some(view) = this.image_viewer.as_mut() {
                        view.zoom_at(
                            ev.position.x.as_f32(),
                            ev.position.y.as_f32(),
                            ev.delta.exp(),
                        );
                    }
                    cx.notify();
                }))
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                        let Some(open) = this.image_viewer.as_mut() else {
                            return;
                        };
                        if ev.click_count >= 2 {
                            open.reset();
                        } else {
                            let (x, y) =
                                Open::local(ev.position.x.as_f32(), ev.position.y.as_f32());
                            open.press(x, y);
                        }
                        cx.notify();
                    }),
                )
                .on_mouse_move(cx.listener(|this, ev: &gpui::MouseMoveEvent, _, cx| {
                    let Some(open) = this.image_viewer.as_mut() else {
                        return;
                    };
                    if !open.dragging() {
                        return;
                    }
                    let (x, y) = Open::local(ev.position.x.as_f32(), ev.position.y.as_f32());
                    open.drag_to(x, y);
                    cx.notify();
                }))
                .on_mouse_up(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        if let Some(open) = this.image_viewer.as_mut() {
                            open.release();
                        }
                        cx.notify();
                    }),
                )
                .on_mouse_up_out(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        if let Some(open) = this.image_viewer.as_mut() {
                            open.release();
                        }
                        cx.notify();
                    }),
                )
                .children(picture)
                .when(loading, |d| {
                    d.child(
                        div()
                            .absolute()
                            .top_3()
                            .left_3()
                            .text_color(gpui::rgb(0xcccccc))
                            .child(tr!("image_viewer.loading")),
                    )
                })
                .children(arrows)
                .child(
                    div()
                        .absolute()
                        .top_3()
                        .right_3()
                        .rounded_full()
                        .bg(gpui::rgba(0x3c3c3cf2))
                        .border_1()
                        .border_color(gpui::rgba(0xffffff73))
                        .child(
                            Button::new("image-viewer-close")
                                .ghost()
                                .text_color(gpui::white())
                                .icon(IconName::Close)
                                .tooltip(tr!("image_viewer.close"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.image_viewer = None;
                                    cx.notify();
                                })),
                        ),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_keeps_the_point_under_the_cursor_and_stays_covering_the_window() {
        let (w, h) = (800.0, 600.0);
        let mut v = View::default();
        // Zooming out at fit does nothing; no panning at fit either.
        v.zoom_at(400.0, 300.0, 0.5, w, h);
        assert_eq!(v, View::default());
        v.pan_by(50.0, 50.0, w, h);
        assert_eq!((v.x, v.y), (0.0, 0.0));
        // Zoom 2x about (600, 150): that point of the picture stays there.
        v.zoom_at(600.0, 150.0, 2.0, w, h);
        assert_eq!(v.zoom, 2.0);
        let picture_x = (600.0 - v.x) / v.zoom;
        assert!((picture_x - 600.0).abs() < 0.01);
        // Panning is limited to the picture's edges.
        v.pan_by(10_000.0, 10_000.0, w, h);
        assert_eq!((v.x, v.y), (0.0, 0.0));
        v.pan_by(-10_000.0, -10_000.0, w, h);
        assert_eq!((v.x, v.y), (-800.0, -600.0));
        // The zoom is capped.
        v.zoom_at(0.0, 0.0, 1000.0, w, h);
        assert_eq!(v.zoom, MAX_ZOOM);
    }

    fn n(id: &str, bearing: f32) -> Neighbor {
        Neighbor {
            id: id.into(),
            bearing,
        }
    }

    fn ids(shown: [Option<&Neighbor>; 4]) -> Vec<Option<&str>> {
        shown.map(|s| s.map(|n| n.id.as_str())).to_vec()
    }

    #[test]
    fn arrows_follow_where_the_view_looks() {
        // A street running north-south: the next photo is north, the
        // previous south.
        let along = [n("next", 0.0), n("prev", 180.0)];
        // Looking north: next is ahead, previous behind.
        assert_eq!(
            ids(sides(&along, 0.0)),
            [Some("next"), None, Some("prev"), None]
        );
        // Turning to look east (a sideways camera, or a 360 photo turned):
        // next is on the left, previous on the right.
        assert_eq!(
            ids(sides(&along, 90.0)),
            [None, Some("prev"), None, Some("next")]
        );
        // Looking south swaps ahead and behind; the compass wraps round.
        assert_eq!(
            ids(sides(&along, 180.0)),
            [Some("prev"), None, Some("next"), None]
        );
        assert_eq!(
            ids(sides(&[n("a", 359.0)], 2.0)),
            [Some("a"), None, None, None]
        );
        // Two in one quarter: the one closer to straight wins.
        let two = [n("off", 30.0), n("straight", 5.0)];
        assert_eq!(ids(sides(&two, 0.0)), [Some("straight"), None, None, None]);
        assert_eq!(ids(sides(&[], 0.0)), [None; 4]);
    }

    #[test]
    fn decode_swaps_to_bgra() {
        let mut png = Vec::new();
        let img = image::RgbaImage::from_pixel(1, 1, image::Rgba([10, 20, 30, 255]));
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let out = decode(&png).unwrap();
        assert_eq!(out.as_bytes(0).unwrap()[..3], [30, 20, 10]);
        assert!(decode(b"not an image").is_err());
    }
}
