//! The "Join Live Session" dialog: paste a session link (`…/s/<id>`) to
//! join it. It opens with the clipboard's text already in when that is a
//! session link, and explains what joining shares.

use gpui::{
    prelude::*, App, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyDownEvent,
    SharedString, Window,
};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    input::{InputEvent, InputState},
    v_flex, ActiveTheme as _, Disableable as _,
};

use crate::live_session::parse_session_link;
use crate::tr;
use crate::ui::modal;
use crate::ui::style::hint;

pub enum DialogEvent {
    /// The session link to join, checked.
    Submit {
        link: String,
    },
    Cancelled,
}

pub struct JoinLiveDialog {
    input: Entity<InputState>,
    focus_handle: FocusHandle,
    error: Option<SharedString>,
}

impl EventEmitter<DialogEvent> for JoinLiveDialog {}

impl JoinLiveDialog {
    /// `initial`: text to start with (a link found on the clipboard).
    pub fn new(initial: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx
            .new(|cx| InputState::new(window, cx).placeholder(tr!("live.join_dialog.placeholder")));
        input.update(cx, |state, cx| {
            if let Some(text) = &initial {
                state.set_value(text.clone(), window, cx);
            }
            state.focus(window, cx);
        });
        cx.subscribe(&input, |this: &mut Self, _, event: &InputEvent, cx| {
            // Typing clears an earlier complaint.
            if matches!(event, InputEvent::Change) && this.error.take().is_some() {
                cx.notify();
            }
        })
        .detach();
        Self {
            input,
            focus_handle: cx.focus_handle(),
            error: None,
        }
    }

    pub fn text(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    pub fn set_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |state, cx| {
            state.set_value(text.to_string(), window, cx)
        });
    }

    pub fn error(&self) -> Option<&SharedString> {
        self.error.as_ref()
    }

    pub fn press_join(&mut self, cx: &mut Context<Self>) {
        let text = self.text(cx).trim().to_string();
        if parse_session_link(&text).is_some() {
            cx.emit(DialogEvent::Submit { link: text });
        } else {
            self.error = Some(tr!("live.join_dialog.not_a_link"));
            cx.notify();
        }
    }

    pub fn press_cancel(&mut self, cx: &mut Context<Self>) {
        cx.emit(DialogEvent::Cancelled);
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        match modal::classify_key(ev) {
            modal::ModalKey::Escape => self.press_cancel(cx),
            modal::ModalKey::Enter => self.press_join(cx),
            _ => {}
        }
    }
}

impl crate::ui::modal::ModalDialog for JoinLiveDialog {
    fn initial_focus(&self, cx: &App) -> FocusHandle {
        self.input.read(cx).focus_handle(cx)
    }
}

crate::focusable_dialog!(JoinLiveDialog);

impl Render for JoinLiveDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let can_join = !self.text(cx).trim().is_empty();
        let body = v_flex()
            .gap_3()
            .child(hint(tr!("live.join_dialog.hint"), cx))
            .child(modal::field_row(
                tr!("live.join_dialog.field"),
                &self.input,
                muted,
            ))
            .children(self.error.clone().map(|e| modal::error_text(e, cx)));

        let footer = modal::footer_buttons(
            Button::new("join-live-cancel")
                .label(tr!("dialog.cancel"))
                .on_click(cx.listener(|this, _, _w, cx| this.press_cancel(cx))),
            Button::new("join-live-go")
                .primary()
                .label(tr!("live.join_dialog.action"))
                .disabled(!can_join)
                .on_click(cx.listener(|this, _, _w, cx| this.press_join(cx))),
        );

        modal::scrim(
            &self.focus_handle,
            cx.listener(Self::on_key_down),
            modal::dialog_frame(
                cx,
                gpui::px(modal::WIDTH_M),
                tr!("live.join_dialog.title"),
                body,
                footer,
            ),
        )
    }
}
