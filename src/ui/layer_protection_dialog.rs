//! The confirmation before a protected layer is edited or uploaded (see
//! `layers::osm_layer::LayerProtection`): it names the layer and why it is
//! protected, and the protection is lifted only by the explicit button.

use gpui::{
    div, prelude::*, App, Context, EventEmitter, FocusHandle, Focusable, KeyDownEvent,
    SharedString, Window,
};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    ActiveTheme as _,
};

use crate::ui::modal;

/// What the protection is being lifted for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Edit,
    Upload,
}

pub enum DialogEvent {
    /// The user chose to override.
    Confirmed,
    /// Cancel or Escape: nothing changes.
    Cancelled,
}

pub struct LayerProtectionDialog {
    purpose: Purpose,
    title: SharedString,
    message: SharedString,
    confirm_label: SharedString,
    cancel_label: SharedString,
    focus_handle: FocusHandle,
}

impl EventEmitter<DialogEvent> for LayerProtectionDialog {}

impl LayerProtectionDialog {
    pub fn new(
        purpose: Purpose,
        title: impl Into<SharedString>,
        message: impl Into<SharedString>,
        confirm_label: impl Into<SharedString>,
        cancel_label: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        Self {
            purpose,
            title: title.into(),
            message: message.into(),
            confirm_label: confirm_label.into(),
            cancel_label: cancel_label.into(),
            focus_handle,
        }
    }

    pub fn purpose(&self) -> Purpose {
        self.purpose
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn confirm(&mut self, cx: &mut Context<Self>) {
        cx.emit(DialogEvent::Confirmed);
    }

    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        cx.emit(DialogEvent::Cancelled);
    }

    /// Escape cancels; Enter does nothing, so lifting a protection is always
    /// a click.
    fn on_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if modal::classify_key(ev) == modal::ModalKey::Escape {
            self.cancel(cx);
        }
    }
}

impl modal::ModalDialog for LayerProtectionDialog {}

impl Focusable for LayerProtectionDialog {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for LayerProtectionDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let footer = modal::footer_buttons(
            Button::new("layer-protection-cancel")
                .primary()
                .label(self.cancel_label.clone())
                .on_click(cx.listener(|this, _, _w, cx| this.cancel(cx))),
            Button::new("layer-protection-confirm")
                .label(self.confirm_label.clone())
                .on_click(cx.listener(|this, _, _w, cx| this.confirm(cx))),
        );
        let body = div()
            .text_color(cx.theme().foreground)
            .child(self.message.clone());
        let frame = modal::dialog_frame(cx, gpui::px(460.0), self.title.clone(), body, footer);
        modal::scrim(&self.focus_handle, cx.listener(Self::on_key_down), frame)
    }
}
