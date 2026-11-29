//! A canvas an extension draws itself: a pane above the map (where photos
//! are shown) that displays the RGBA picture the extension last gave
//! `show-canvas`, and reports the pane's size and the pointer (moves,
//! presses, wheel) back to the extension as `canvas-event`s. The extension
//! answers with its next picture.
//!
//! The app knows nothing of what is drawn: this is how an extension that
//! renders its own scene (the 3D building view, say) gets a surface and
//! input without the app carrying its renderer.

use std::sync::Arc;

use gpui::{div, img, prelude::*, px, AnyElement, Context, RenderImage, Window};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    IconName,
};
use osm_gpui::extensions::runtime::{
    Canvas, CanvasInput, CanvasSize, Modifiers, MouseButton as ExtButton, Pointer, Scroll,
};
use osm_gpui::tr;

use crate::extensions_ui::CallKind;
use crate::MapViewer;

/// The canvas shown, and what has been told to its extension.
pub(crate) struct CanvasPane {
    pub(crate) extension: String,
    pub(crate) id: String,
    #[allow(dead_code)]
    title: String,
    image: Arc<RenderImage>,
    /// The pane's size in physical pixels last reported to the extension.
    reported: Option<(u32, u32)>,
}

/// Window position of the pane's top-left corner.
fn pane_origin() -> (f32, f32) {
    crate::image_viewer::pane_origin()
}

/// RGBA from an extension as the BGRA gpui draws.
pub(crate) fn render_image(canvas: &Canvas) -> Option<RenderImage> {
    let mut rgba = image::RgbaImage::from_raw(canvas.width, canvas.height, canvas.rgba.clone())?;
    for px in rgba.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    let mut frames = smallvec::SmallVec::new();
    frames.push(image::Frame::new(rgba));
    Some(RenderImage::new(frames))
}

fn button(b: gpui::MouseButton) -> Option<ExtButton> {
    match b {
        gpui::MouseButton::Left => Some(ExtButton::Left),
        gpui::MouseButton::Right => Some(ExtButton::Right),
        gpui::MouseButton::Middle => Some(ExtButton::Middle),
        _ => None,
    }
}

fn modifiers(m: &gpui::Modifiers) -> Modifiers {
    Modifiers {
        shift: m.shift,
        alt: m.alt,
        command: m.platform || m.control,
    }
}

impl MapViewer {
    /// Apply a `show-canvas` request from `extension`.
    pub(crate) fn show_extension_canvas(
        &mut self,
        extension: &str,
        id: String,
        canvas: Option<Canvas>,
        cx: &mut Context<Self>,
    ) {
        let Some(canvas) = canvas else {
            let ours = self
                .extension_canvas
                .as_ref()
                .is_some_and(|p| p.extension == extension && p.id == id);
            if ours {
                self.retire_canvas();
            }
            return;
        };
        let Some(image) = render_image(&canvas) else {
            eprintln!("extension {extension}: canvas {id:?} is not a picture");
            return;
        };
        let image = Arc::new(image);
        let same = self
            .extension_canvas
            .as_ref()
            .is_some_and(|p| p.extension == extension && p.id == id);
        if same {
            if let Some(pane) = self.extension_canvas.as_mut() {
                let old = std::mem::replace(&mut pane.image, image);
                pane.title = canvas.title;
                self.canvas_retired.push(old);
            }
            return;
        }
        // Another canvas takes the pane: its extension is told it closed.
        if let Some(previous) = self.extension_canvas.as_ref() {
            let (ext, prev) = (previous.extension.clone(), previous.id.clone());
            self.send_canvas_event_to(&ext, &prev, CanvasInput::Closed, CallKind::Other, cx);
        }
        self.retire_canvas();
        // The pane is where a photo would be.
        self.image_viewer = None;
        self.extension_canvas = Some(CanvasPane {
            extension: extension.to_string(),
            id,
            title: canvas.title,
            image,
            reported: None,
        });
    }

    /// Take the pane down, keeping its picture to be freed by the window.
    pub(crate) fn retire_canvas(&mut self) {
        if let Some(pane) = self.extension_canvas.take() {
            self.canvas_retired.push(pane.image);
        }
    }

    /// The user closed the canvas (button or Escape): its extension is
    /// told. Returns whether there was one.
    pub(crate) fn close_extension_canvas(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(pane) = self.extension_canvas.as_ref() else {
            return false;
        };
        let (ext, id) = (pane.extension.clone(), pane.id.clone());
        self.retire_canvas();
        self.send_canvas_event_to(&ext, &id, CanvasInput::Closed, CallKind::Other, cx);
        true
    }

    /// Forget the canvas of an extension that is going away.
    pub(crate) fn drop_extension_canvas(&mut self, extension: &str) {
        if self
            .extension_canvas
            .as_ref()
            .is_some_and(|p| p.extension == extension)
        {
            self.retire_canvas();
        }
    }

    fn send_canvas_event_to(
        &mut self,
        extension: &str,
        id: &str,
        event: CanvasInput,
        kind: CallKind,
        cx: &mut Context<Self>,
    ) {
        let id = id.to_string();
        self.queue_extension_call(
            extension,
            kind,
            Box::new(move |ext, ctx| ext.canvas_event(ctx, &id, event)),
            cx,
        );
    }

    fn send_canvas_event(&mut self, event: CanvasInput, kind: CallKind, cx: &mut Context<Self>) {
        let Some(pane) = self.extension_canvas.as_ref() else {
            return;
        };
        let (ext, id) = (pane.extension.clone(), pane.id.clone());
        self.send_canvas_event_to(&ext, &id, event, kind, cx);
    }

    /// Once a frame: free retired pictures, and tell the extension when the
    /// pane's size is not what it last heard.
    pub(crate) fn canvas_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for old in self.canvas_retired.drain(..) {
            let _ = window.drop_image(old);
        }
        if self.extension_canvas.is_none() {
            return;
        }
        let (w, h) = self.image_viewer_pane_size(window.viewport_size());
        let scale = window.scale_factor();
        let size = (
            (w * scale).round().max(1.0) as u32,
            (h * scale).round().max(1.0) as u32,
        );
        let Some(pane) = self.extension_canvas.as_mut() else {
            return;
        };
        if pane.reported == Some(size) {
            return;
        }
        pane.reported = Some(size);
        self.send_canvas_event(
            CanvasInput::Resized(CanvasSize {
                width: size.0,
                height: size.1,
                scale,
            }),
            CallKind::CanvasResize,
            cx,
        );
    }

    /// The pane, when a canvas is open.
    pub(crate) fn render_extension_canvas(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (w, h) = self.image_viewer_pane_size(window.viewport_size());
        let pane = self.extension_canvas.as_ref()?;
        let picture = img(pane.image.clone())
            .absolute()
            .left(px(0.0))
            .top(px(0.0))
            .w(px(w))
            .h(px(h))
            .object_fit(gpui::ObjectFit::Fill);
        let scale = window.scale_factor();
        // Window position to the pane's physical pixels.
        let local = move |p: gpui::Point<gpui::Pixels>| {
            let (ox, oy) = pane_origin();
            ((p.x.as_f32() - ox) * scale, (p.y.as_f32() - oy) * scale)
        };

        let mut pane_div = div()
            .id("extension-canvas")
            .relative()
            .flex_shrink_0()
            .w_full()
            .h(px(h))
            .overflow_hidden()
            .bg(gpui::rgb(0x101010));
        for b in [
            gpui::MouseButton::Left,
            gpui::MouseButton::Right,
            gpui::MouseButton::Middle,
        ] {
            pane_div = pane_div
                .on_mouse_down(
                    b,
                    cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                        let (x, y) = local(ev.position);
                        this.send_canvas_event(
                            CanvasInput::PointerDown(Pointer {
                                x,
                                y,
                                button: button(b),
                                modifiers: modifiers(&ev.modifiers),
                            }),
                            CallKind::Other,
                            cx,
                        );
                    }),
                )
                .on_mouse_up(
                    b,
                    cx.listener(move |this, ev: &gpui::MouseUpEvent, _, cx| {
                        let (x, y) = local(ev.position);
                        this.send_canvas_event(
                            CanvasInput::PointerUp(Pointer {
                                x,
                                y,
                                button: button(b),
                                modifiers: modifiers(&ev.modifiers),
                            }),
                            CallKind::Other,
                            cx,
                        );
                    }),
                )
                .on_mouse_up_out(
                    b,
                    cx.listener(move |this, ev: &gpui::MouseUpEvent, _, cx| {
                        let (x, y) = local(ev.position);
                        this.send_canvas_event(
                            CanvasInput::PointerUp(Pointer {
                                x,
                                y,
                                button: button(b),
                                modifiers: modifiers(&ev.modifiers),
                            }),
                            CallKind::Other,
                            cx,
                        );
                    }),
                );
        }
        Some(
            pane_div
                .on_mouse_move(cx.listener(move |this, ev: &gpui::MouseMoveEvent, _, cx| {
                    let (x, y) = local(ev.position);
                    this.send_canvas_event(
                        CanvasInput::PointerMove(Pointer {
                            x,
                            y,
                            button: ev.pressed_button.and_then(button),
                            modifiers: modifiers(&ev.modifiers),
                        }),
                        CallKind::CanvasMove,
                        cx,
                    );
                }))
                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                    if !*hovered {
                        this.send_canvas_event(CanvasInput::PointerLeave, CallKind::Other, cx);
                    }
                }))
                .on_scroll_wheel(
                    cx.listener(move |this, ev: &gpui::ScrollWheelEvent, _, cx| {
                        let (x, y) = local(ev.position);
                        let (dx, dy) = match ev.delta {
                            gpui::ScrollDelta::Lines(d) => (d.x * 16.0, d.y * 16.0),
                            gpui::ScrollDelta::Pixels(d) => (d.x.as_f32(), d.y.as_f32()),
                        };
                        this.send_canvas_event(
                            CanvasInput::Scroll(Scroll {
                                x,
                                y,
                                dx,
                                dy,
                                modifiers: modifiers(&ev.modifiers),
                            }),
                            CallKind::Other,
                            cx,
                        );
                    }),
                )
                .child(picture)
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
                            Button::new("extension-canvas-close")
                                .ghost()
                                .text_color(gpui::white())
                                .icon(IconName::Close)
                                .tooltip(tr!("image_viewer.close"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.close_extension_canvas(cx);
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
    fn a_canvas_becomes_a_bgra_picture() {
        let canvas = Canvas {
            title: "t".into(),
            width: 2,
            height: 1,
            rgba: vec![10, 20, 30, 255, 1, 2, 3, 4],
        };
        let image = render_image(&canvas).unwrap();
        assert_eq!(image.as_bytes(0).unwrap(), [30, 20, 10, 255, 3, 2, 1, 4]);
        let short = Canvas {
            rgba: vec![0; 3],
            ..canvas
        };
        assert!(render_image(&short).is_none());
    }
}
