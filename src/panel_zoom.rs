//! Zoom and pan for the small picture an extension shows in a side-panel
//! section: the wheel zooms toward the cursor, a drag pans, and the box keeps
//! its size so the text below does not move. (The same maths as
//! `image_viewer::View`, in the preview's own coordinates.)

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    canvas, div, img, prelude::*, px, relative, AnyElement, Context, ObjectFit, Pixels, RenderImage,
};

use crate::MapViewer;

const MAX_ZOOM: f32 = 8.0;

/// Where the preview's box was last drawn: left, top, width, height.
type BoxRect = Rc<Cell<(f32, f32, f32, f32)>>;

/// How far a picture is zoomed and where. At zoom 1 it is fitted whole in the
/// box; `(x, y)` is where its scaled top-left corner sits in the box.
#[derive(Clone, Copy)]
pub(crate) struct PanelZoom {
    zoom: f32,
    x: f32,
    y: f32,
    /// A drag in progress: where it started and the offset then.
    drag: Option<((f32, f32), (f32, f32))>,
}

impl Default for PanelZoom {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            x: 0.0,
            y: 0.0,
            drag: None,
        }
    }
}

impl PanelZoom {
    /// Keep the scaled picture in view: where it is larger than the box it
    /// cannot be pulled off an edge, and where it is smaller it stays
    /// centred. `a` is the picture's width over its height.
    fn clamp(&mut self, w: f32, h: f32, a: f32) {
        self.zoom = self.zoom.clamp(1.0, MAX_ZOOM);
        // The picture fitted whole in the box, at zoom 1.
        let (fw, fh) = ((h * a).min(w), (w / a).min(h));
        let axis = |pos: f32, box_len: f32, fit: f32, z: f32| {
            let lead = (box_len - fit) / 2.0 * z;
            let len = fit * z;
            if len <= box_len {
                (box_len - box_len * z) / 2.0
            } else {
                pos.clamp(box_len - lead - len, -lead)
            }
        };
        self.x = axis(self.x, w, fw, self.zoom);
        self.y = axis(self.y, h, fh, self.zoom);
    }

    /// Multiply the zoom by `factor`, keeping the point under `(px, py)` (box
    /// pixels) where it is.
    fn zoom_at(&mut self, px: f32, py: f32, factor: f32, w: f32, h: f32, a: f32) {
        let old = self.zoom;
        let new = (old * factor).clamp(1.0, MAX_ZOOM);
        let k = new / old;
        self.x = px - (px - self.x) * k;
        self.y = py - (py - self.y) * k;
        self.zoom = new;
        self.clamp(w, h, a);
    }

    fn drag_to(&mut self, x: f32, y: f32, w: f32, h: f32, a: f32) {
        if let Some(((sx, sy), (ox, oy))) = self.drag {
            self.x = ox + (x - sx);
            self.y = oy + (y - sy);
            self.clamp(w, h, a);
        }
    }
}

/// The picture in a panel: `height` tall, as wide as the panel, with the
/// picture fitted whole until zoomed. `view` is its zoom so far (kept per
/// URL in `ExtensionsState::zooms`); a double-click opens it in the viewer
/// above the map, which follows the panel (`source`) and shows arrows to the
/// picture's neighbours.
pub(crate) fn zoomable_picture(
    id: usize,
    url: &str,
    image: &Arc<RenderImage>,
    view: PanelZoom,
    height: f32,
    source: crate::image_viewer::ViewerSource,
    cx: &mut Context<MapViewer>,
) -> AnyElement {
    let rect: BoxRect = Rc::new(Cell::new((0.0, 0.0, 0.0, 0.0)));
    let dragging = view.drag.is_some();
    // Handlers get window coordinates; the box tells them where it is.
    let local = |rect: &BoxRect, p: gpui::Point<Pixels>| {
        let (l, t, w, h) = rect.get();
        (p.x.as_f32() - l, p.y.as_f32() - t, w, h)
    };
    let with_view = |url: String, f: Box<dyn Fn(&mut PanelZoom)>| {
        move |this: &mut MapViewer, cx: &mut Context<MapViewer>| {
            f(this.extensions.zooms.entry(url.clone()).or_default());
            cx.notify();
        }
    };
    let (u1, u2, u3, u4, u5) = (
        url.to_string(),
        url.to_string(),
        url.to_string(),
        url.to_string(),
        url.to_string(),
    );
    let full = image.clone();
    let size = image.size(0);
    let aspect = size.width.0.max(1) as f32 / size.height.0.max(1) as f32;
    let (r1, r2, r3, r4) = (rect.clone(), rect.clone(), rect.clone(), rect.clone());

    div()
        .id(("extension-picture", id))
        .relative()
        .w_full()
        .min_w_0()
        .h(px(height))
        .flex_shrink_0()
        .overflow_hidden()
        .when(dragging, |d| d.cursor_grabbing())
        .when(!dragging, |d| d.cursor_grab())
        .tooltip(|w, cx| {
            gpui_component::tooltip::Tooltip::new(osm_gpui::tr!("image_viewer.panel_hint"))
                .build(w, cx)
        })
        .on_scroll_wheel(
            cx.listener(move |this, ev: &gpui::ScrollWheelEvent, _, cx| {
                // The wheel zooms here instead of scrolling the side panel.
                cx.stop_propagation();
                let (x, y, w, h) = local(&r1, ev.position);
                let sign = if osm_gpui::settings_store::snapshot().invert_scroll_zoom {
                    -1.0
                } else {
                    1.0
                };
                let factor = match ev.delta {
                    gpui::ScrollDelta::Lines(d) => (sign * d.y * 0.15).exp(),
                    gpui::ScrollDelta::Pixels(d) => (sign * d.y.as_f32() * 0.01).exp(),
                };
                with_view(
                    u1.clone(),
                    Box::new(move |v| v.zoom_at(x, y, factor, w, h, aspect)),
                )(this, cx);
            }),
        )
        .on_pinch(cx.listener(move |this, ev: &gpui::PinchEvent, _, cx| {
            let (x, y, w, h) = local(&r2, ev.position);
            let factor = ev.delta.exp();
            with_view(
                u2.clone(),
                Box::new(move |v| v.zoom_at(x, y, factor, w, h, aspect)),
            )(this, cx);
        }))
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                if ev.click_count >= 2 {
                    this.open_image_viewer_from(full.clone(), source.clone(), cx);
                    return;
                }
                let (x, y, _, _) = local(&r3, ev.position);
                with_view(
                    u3.clone(),
                    Box::new(move |v| v.drag = Some(((x, y), (v.x, v.y)))),
                )(this, cx);
            }),
        )
        .on_mouse_move(cx.listener(move |this, ev: &gpui::MouseMoveEvent, _, cx| {
            let (x, y, w, h) = local(&r4, ev.position);
            if this
                .extensions
                .zooms
                .get(&u4)
                .is_some_and(|v| v.drag.is_some())
            {
                with_view(u4.clone(), Box::new(move |v| v.drag_to(x, y, w, h, aspect)))(this, cx);
            }
        }))
        .on_mouse_up(
            gpui::MouseButton::Left,
            cx.listener(move |this, _: &gpui::MouseUpEvent, _, cx| {
                with_view(u5.clone(), Box::new(|v| v.drag = None))(this, cx);
            }),
        )
        // Records where the box is, for the handlers above.
        .child(
            canvas(
                move |bounds, _, _| {
                    rect.set((
                        bounds.origin.x.as_f32(),
                        bounds.origin.y.as_f32(),
                        bounds.size.width.as_f32(),
                        bounds.size.height.as_f32(),
                    ))
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        )
        .child(
            img(image.clone())
                .absolute()
                .left(px(view.x))
                .top(px(view.y))
                .w(relative(view.zoom))
                .h(relative(view.zoom))
                .object_fit(ObjectFit::Contain),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: f32 = 250.0;
    const H: f32 = 180.0;

    #[test]
    fn zoom_keeps_the_point_under_the_cursor() {
        // A wide picture fills the box, so the whole box can be zoomed.
        let a = W / H;
        let mut v = PanelZoom::default();
        v.zoom_at(100.0, 90.0, 0.5, W, H, a);
        assert_eq!((v.zoom, v.x, v.y), (1.0, 0.0, 0.0));
        v.zoom_at(200.0, 50.0, 2.0, W, H, a);
        assert_eq!(v.zoom, 2.0);
        assert!(((200.0 - v.x) / v.zoom - 200.0).abs() < 1e-3);
        v.zoom_at(0.0, 0.0, 1000.0, W, H, a);
        assert_eq!(v.zoom, MAX_ZOOM);
    }

    #[test]
    fn a_tall_picture_cannot_be_dragged_into_the_empty_sides() {
        // 1:2 portrait in a 250x180 box: 90 wide, 180 tall at zoom 1.
        let a = 0.5;
        let mut v = PanelZoom::default();
        // Still narrower than the box at 2x (180 wide): stays centred.
        v.zoom_at(125.0, 90.0, 2.0, W, H, a);
        v.drag = Some(((0.0, 0.0), (v.x, v.y)));
        v.drag_to(80.0, 0.0, W, H, a);
        assert_eq!(v.x, (W - W * 2.0) / 2.0);
        // At 4x it is 360 wide: its edges stop at the box edges.
        v.zoom_at(125.0, 90.0, 2.0, W, H, a);
        let z = v.zoom;
        let lead = (W - 90.0) / 2.0 * z;
        v.drag = Some(((0.0, 0.0), (v.x, v.y)));
        v.drag_to(10_000.0, 10_000.0, W, H, a);
        assert_eq!((v.x + lead, v.y), (0.0, 0.0));
        v.drag_to(-10_000.0, -10_000.0, W, H, a);
        assert!((v.x + lead + 90.0 * z - W).abs() < 1e-3);
        assert_eq!(v.y, H - H * z);
    }
}
