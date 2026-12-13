//! The camera control in the map's top-right corner, and the View menu
//! items behind it: a compass that turns with the map and puts north back
//! up (then, clicked again, lays the map flat), buttons that turn the map
//! and tilt it in steps, and Reset North / Reset Tilt.

use gpui::{actions, div, prelude::*, px, AnyElement, Context, MouseButton, SharedString};
use gpui_component::{tooltip::Tooltip, v_flex, ActiveTheme as _, Icon, IconName};

use osm_gpui::assets::{
    COMPASS_NORTH_ICON, COMPASS_SOUTH_ICON, ROTATE_LEFT_ICON, ROTATE_RIGHT_ICON,
};
use osm_gpui::coordinates::MAX_PITCH_DEG;
use osm_gpui::tr;
use osm_gpui::ui::style::body_text_size;

use crate::{MapViewer, MAP_VIEWER_KEY_CONTEXT};

actions!(
    map,
    [
        ResetNorth,
        ResetTilt,
        TiltUp,
        TiltDown,
        RotateLeft,
        RotateRight
    ]
);

/// How far one press of a tilt or turn button moves the camera, in degrees.
pub(crate) const CAMERA_STEP_DEG: f64 = 15.0;

/// One camera command, from a button, the View menu or a shortcut.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum CameraStep {
    ResetNorth,
    ResetTilt,
    TiltUp,
    TiltDown,
    RotateLeft,
    RotateRight,
    /// A click on the compass: north up first, flat once it is; with Alt,
    /// both at once.
    Compass {
        alt: bool,
    },
}

/// Leeway for "already on a step", so a bearing like 44.9999999 from a
/// drag counts as 45.
const ON_STEP_EPS: f64 = 1e-6;

/// The next multiple of `step` above `value` (`up`) or below it.
fn next_step(value: f64, step: f64, up: bool) -> f64 {
    let n = value / step;
    if up {
        ((n + ON_STEP_EPS).floor() + 1.0) * step
    } else {
        ((n - ON_STEP_EPS).ceil() - 1.0) * step
    }
}

/// The camera (`pitch`, `bearing`, degrees) after `step`. Tilting and
/// turning go to the next multiple of [`CAMERA_STEP_DEG`], so after a free
/// drag the buttons land back on round angles. The result is not clamped;
/// `Viewport::set_camera` does that.
pub(crate) fn stepped(pitch: f64, bearing: f64, step: CameraStep) -> (f64, f64) {
    match step {
        CameraStep::ResetNorth => (pitch, 0.0),
        CameraStep::ResetTilt => (0.0, bearing),
        CameraStep::TiltUp => (next_step(pitch, CAMERA_STEP_DEG, true), bearing),
        CameraStep::TiltDown => (next_step(pitch, CAMERA_STEP_DEG, false), bearing),
        // The map turns anticlockwise on screen: the top of the screen
        // swings round to face further clockwise from north.
        CameraStep::RotateLeft => (pitch, next_step(bearing, CAMERA_STEP_DEG, true)),
        CameraStep::RotateRight => (pitch, next_step(bearing, CAMERA_STEP_DEG, false)),
        CameraStep::Compass { alt: true } => (0.0, 0.0),
        CameraStep::Compass { alt: false } if bearing != 0.0 => (pitch, 0.0),
        CameraStep::Compass { alt: false } => (0.0, 0.0),
    }
}

impl MapViewer {
    /// Apply `step` to the map's camera.
    pub(crate) fn camera_step(&mut self, step: CameraStep, cx: &mut Context<Self>) {
        let (pitch, bearing) = stepped(self.viewport.pitch(), self.viewport.bearing(), step);
        if self.viewport.set_camera(pitch, bearing) {
            cx.notify();
        }
    }

    /// Register the camera actions on the root element.
    pub(crate) fn attach_camera_actions(root: gpui::Div, cx: &mut Context<Self>) -> gpui::Div {
        root.on_action(
            cx.listener(|this, _: &ResetNorth, _, cx| this.camera_step(CameraStep::ResetNorth, cx)),
        )
        .on_action(
            cx.listener(|this, _: &ResetTilt, _, cx| this.camera_step(CameraStep::ResetTilt, cx)),
        )
        .on_action(cx.listener(|this, _: &TiltUp, _, cx| this.camera_step(CameraStep::TiltUp, cx)))
        .on_action(
            cx.listener(|this, _: &TiltDown, _, cx| this.camera_step(CameraStep::TiltDown, cx)),
        )
        .on_action(
            cx.listener(|this, _: &RotateLeft, _, cx| this.camera_step(CameraStep::RotateLeft, cx)),
        )
        .on_action(
            cx.listener(|this, _: &RotateRight, _, cx| {
                this.camera_step(CameraStep::RotateRight, cx)
            }),
        )
    }

    /// The camera control: compass on top, then turn left / right, then
    /// tilt up / down, in a small panel in the map's top-right corner.
    /// Sized from the body text size so it grows with the text setting.
    pub(crate) fn render_camera_controls(&self, cx: &mut Context<Self>) -> AnyElement {
        let pitch = self.viewport.pitch();
        let bearing = self.viewport.bearing();
        let text = body_text_size();
        let cell = text * 2.0;
        let theme = cx.theme();
        let border = theme.border;
        let fg = theme.popover_foreground;
        let muted = theme.muted_foreground;
        let hover_bg = theme.accent;
        let north = theme.danger;

        // One square button: `content` centred, `tip` (with the shortcut of
        // `action`) on hover, `step` on click.
        let button = |id: &'static str,
                      content: AnyElement,
                      tip: SharedString,
                      action: Box<dyn gpui::Action>,
                      enabled: bool,
                      step: CameraStep,
                      cx: &mut Context<Self>| {
            div()
                .id(id)
                .size(cell)
                .flex()
                .items_center()
                .justify_center()
                .text_color(if enabled { fg } else { muted })
                .when(!enabled, |b| b.opacity(0.5))
                .when(enabled, |b| {
                    b.cursor_pointer()
                        .hover(move |b| b.bg(hover_bg))
                        .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                            let step = match step {
                                CameraStep::Compass { .. } => CameraStep::Compass {
                                    alt: ev.modifiers().alt,
                                },
                                other => other,
                            };
                            this.camera_step(step, cx);
                        }))
                })
                .tooltip(move |window, cx| {
                    Tooltip::new(tip.clone())
                        .action(action.as_ref(), Some(MAP_VIEWER_KEY_CONTEXT))
                        .build(window, cx)
                })
                .child(content)
        };
        let icon = |name: IconName| Icon::new(name).size(text).into_any_element();
        // The turn arrows carry an "N" inside, so they are drawn a bit larger.
        let app_icon =
            |path: &'static str| Icon::empty().path(path).size(text * 1.3).into_any_element();
        let separator = || div().h(px(1.0)).w_full().bg(border);

        // The needle points at north on screen: turned back by the bearing.
        let turn = gpui::Radians(-(bearing.to_radians() as f32));
        let needle = div()
            .relative()
            // The whole button: the "N" above the needle has to stay legible
            // at the smallest text size. The drawing keeps within a circle
            // inside it, so it is not clipped as it turns.
            .size(cell)
            .child(
                Icon::empty()
                    .path(COMPASS_SOUTH_ICON)
                    .absolute()
                    .size_full()
                    .text_color(muted)
                    .rotate(turn),
            )
            .child(
                Icon::empty()
                    .path(COMPASS_NORTH_ICON)
                    .absolute()
                    .size_full()
                    .text_color(north)
                    .rotate(turn),
            )
            .into_any_element();
        let compass_tip = if bearing != 0.0 {
            tr!("camera.compass_north", bearing = format!("{bearing:.0}"))
        } else if pitch != 0.0 {
            tr!("camera.compass_flat", pitch = format!("{pitch:.0}"))
        } else {
            tr!("camera.compass_idle")
        };

        let compass = button(
            "camera-compass",
            needle,
            compass_tip,
            Box::new(ResetNorth),
            true,
            CameraStep::Compass { alt: false },
            cx,
        );
        let rotate_left = button(
            "camera-rotate-left",
            app_icon(ROTATE_LEFT_ICON),
            tr!("menu.view.rotate_left"),
            Box::new(RotateLeft),
            true,
            CameraStep::RotateLeft,
            cx,
        );
        let rotate_right = button(
            "camera-rotate-right",
            app_icon(ROTATE_RIGHT_ICON),
            tr!("menu.view.rotate_right"),
            Box::new(RotateRight),
            true,
            CameraStep::RotateRight,
            cx,
        );
        let tilt_up = button(
            "camera-tilt-up",
            icon(IconName::ChevronUp),
            tr!("camera.tilt_up_tip"),
            Box::new(TiltUp),
            pitch < MAX_PITCH_DEG,
            CameraStep::TiltUp,
            cx,
        );
        let tilt_down = button(
            "camera-tilt-down",
            icon(IconName::ChevronDown),
            tr!("camera.tilt_down_tip"),
            Box::new(TiltDown),
            pitch > 0.0,
            CameraStep::TiltDown,
            cx,
        );

        let theme = cx.theme();
        v_flex()
            .id("camera-controls")
            .absolute()
            .top(px(12.0))
            .right(px(12.0))
            // Clicks here are the control's, not the map's.
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .bg(theme.popover)
            .border_1()
            .border_color(theme.border)
            .rounded_md()
            .shadow_sm()
            .overflow_hidden()
            .child(compass)
            .child(separator())
            .child(rotate_left)
            .child(rotate_right)
            .child(separator())
            .child(tilt_up)
            .child(tilt_down)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tilting_goes_to_the_next_round_angle() {
        assert_eq!(stepped(0.0, 0.0, CameraStep::TiltUp), (15.0, 0.0));
        assert_eq!(stepped(15.0, 0.0, CameraStep::TiltUp), (30.0, 0.0));
        // From a dragged angle to the next round one, either way.
        assert_eq!(stepped(37.0, 0.0, CameraStep::TiltUp), (45.0, 0.0));
        assert_eq!(stepped(37.0, 0.0, CameraStep::TiltDown), (30.0, 0.0));
        assert_eq!(stepped(30.0, 0.0, CameraStep::TiltDown), (15.0, 0.0));
        // Nearly on a step counts as on it.
        assert_eq!(stepped(44.9999999, 0.0, CameraStep::TiltUp), (60.0, 0.0));
    }

    #[test]
    fn turning_left_turns_the_top_of_the_screen_clockwise() {
        assert_eq!(stepped(30.0, 0.0, CameraStep::RotateLeft), (30.0, 15.0));
        assert_eq!(stepped(30.0, 0.0, CameraStep::RotateRight), (30.0, -15.0));
        assert_eq!(stepped(0.0, 20.0, CameraStep::RotateLeft), (0.0, 30.0));
        assert_eq!(stepped(0.0, 20.0, CameraStep::RotateRight), (0.0, 15.0));
    }

    #[test]
    fn resets_leave_the_other_angle_alone() {
        assert_eq!(stepped(40.0, 120.0, CameraStep::ResetNorth), (40.0, 0.0));
        assert_eq!(stepped(40.0, 120.0, CameraStep::ResetTilt), (0.0, 120.0));
    }

    #[test]
    fn the_compass_puts_north_up_then_lays_the_map_flat() {
        let click = CameraStep::Compass { alt: false };
        let (p, b) = stepped(40.0, 120.0, click);
        assert_eq!((p, b), (40.0, 0.0));
        assert_eq!(stepped(p, b, click), (0.0, 0.0));
        // Alt does both at once.
        assert_eq!(
            stepped(40.0, 120.0, CameraStep::Compass { alt: true }),
            (0.0, 0.0)
        );
    }

    #[test]
    fn steps_stay_in_range_once_the_viewport_clamps_them() {
        use gpui::{px, size};
        use osm_gpui::coordinates::LatLon;
        let mut viewport = osm_gpui::viewport::Viewport::new(
            LatLon::new(44.97, -93.25),
            17.0,
            size(px(800.0), px(600.0)),
        );
        for _ in 0..10 {
            let (p, b) = stepped(viewport.pitch(), viewport.bearing(), CameraStep::TiltUp);
            viewport.set_camera(p, b);
        }
        assert_eq!(viewport.pitch(), MAX_PITCH_DEG);
        let (p, b) = stepped(
            viewport.pitch(),
            viewport.bearing(),
            CameraStep::RotateRight,
        );
        viewport.set_camera(p, b);
        assert_eq!(viewport.bearing(), 345.0);
        let (p, b) = stepped(viewport.pitch(), viewport.bearing(), CameraStep::RotateLeft);
        viewport.set_camera(p, b);
        assert_eq!(viewport.bearing(), 0.0);
    }
}
