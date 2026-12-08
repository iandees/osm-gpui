//! Modal dialog for Terrace: how many equal parts to cut the area into.

use gpui::{
    div, prelude::*, App, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyDownEvent,
    SharedString, Window,
};
use gpui_component::{
    input::{InputEvent, InputState},
    label::Label,
    v_flex, ActiveTheme as _,
};

use crate::terrace;
use crate::tr;
use crate::ui::modal;
use crate::ui::style::muted_text_size;

pub enum DialogEvent {
    /// The number of parts to cut each area into.
    Submitted(usize),
    Cancelled,
}

pub struct TerraceDialog {
    parts: Entity<InputState>,
    error: Option<SharedString>,
    focus_handle: FocusHandle,
    _subscription: gpui::Subscription,
}

impl EventEmitter<DialogEvent> for TerraceDialog {}

impl TerraceDialog {
    /// A dialog starting from `initial` parts (the count last used).
    pub fn new(initial: usize, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let parts = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_value(initial.to_string(), window, cx);
            state
        });
        parts.update(cx, |state, cx| state.focus(window, cx));
        let subscription = cx.subscribe(&parts, |this, _input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) && this.error.take().is_some() {
                cx.notify();
            }
        });
        Self {
            parts,
            error: None,
            focus_handle: cx.focus_handle(),
            _subscription: subscription,
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let text = self.parts.read(cx).value().to_string();
        match terrace::parse_parts(&text) {
            Some(parts) => cx.emit(DialogEvent::Submitted(parts)),
            None => {
                self.error = Some(tr!("dialog.terrace.error.parts", max = terrace::MAX_PARTS));
                cx.notify();
            }
        }
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        match modal::classify_key(ev) {
            modal::ModalKey::Escape => cx.emit(DialogEvent::Cancelled),
            modal::ModalKey::Enter => self.submit(cx),
            modal::ModalKey::Other => {}
        }
    }
}

impl crate::ui::modal::ModalDialog for TerraceDialog {
    fn initial_focus(&self, cx: &App) -> FocusHandle {
        self.parts.read(cx).focus_handle(cx)
    }
}

impl Focusable for TerraceDialog {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TerraceDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let mut body = v_flex()
            .gap_3()
            .child(modal::field_row(
                tr!("dialog.terrace.parts"),
                &self.parts,
                muted,
            ))
            .child(
                Label::new(tr!("dialog.terrace.parts_hint"))
                    .text_size(muted_text_size())
                    .text_color(muted),
            );
        if let Some(message) = self.error.clone() {
            body = body.child(div().child(Label::new(message).text_color(cx.theme().danger)));
        }

        let footer = modal::footer_row(
            "cancel",
            tr!("dialog.cancel"),
            cx.listener(|_, _, _, cx| cx.emit(DialogEvent::Cancelled)),
            "create",
            tr!("dialog.terrace.confirm"),
            cx.listener(|this, _, _, cx| this.submit(cx)),
        );
        let frame = modal::dialog_frame(
            cx,
            gpui::px(modal::WIDTH_S),
            tr!("dialog.terrace.title"),
            body,
            footer,
        );
        modal::scrim(&self.focus_handle, cx.listener(Self::on_key_down), frame)
    }
}
