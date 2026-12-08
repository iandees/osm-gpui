//! Modal dialog to choose the date range of the Map Features date filter:
//! dated features (OpenHistoricalMap's `start_date`, `end_date` and their
//! `:edtf` forms) that did not exist during it are hidden. See
//! `crate::edtf`.

use crate::edtf::{DateRange, RangeError};
use crate::tr;
use crate::ui::modal;
use gpui::{
    prelude::*, App, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyDownEvent,
    SharedString, Window,
};
use gpui_component::{input::InputState, label::Label, v_flex, ActiveTheme as _};

pub enum DialogEvent {
    /// The range passed: both empty turns the date filter off.
    Submitted {
        from: String,
        to: String,
    },
    Cancelled,
}

pub struct DateRangeDialog {
    from: Entity<InputState>,
    to: Entity<InputState>,
    error: Option<SharedString>,
    focus_handle: FocusHandle,
}

impl EventEmitter<DialogEvent> for DateRangeDialog {}

impl DateRangeDialog {
    /// The dialog, filled in with the current range.
    pub fn new(from: &str, to: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field =
            |value: &str, placeholder: &str, window: &mut Window, cx: &mut Context<Self>| {
                let value = value.to_string();
                let placeholder = placeholder.to_string();
                let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
                input.update(cx, |state, cx| state.set_value(value, window, cx));
                input
            };
        let from = field(from, "1850", window, cx);
        let to = field(to, "1900-06-30", window, cx);
        from.update(cx, |state, cx| state.focus(window, cx));
        Self {
            from,
            to,
            error: None,
            focus_handle: cx.focus_handle(),
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let from = self.from.read(cx).value().trim().to_string();
        let to = self.to.read(cx).value().trim().to_string();
        match DateRange::parse(&from, &to) {
            Ok(_) => {
                self.error = None;
                cx.emit(DialogEvent::Submitted { from, to });
            }
            Err(e) => {
                self.error = Some(error_message(e));
                cx.notify();
            }
        }
    }

    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        cx.emit(DialogEvent::Cancelled);
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        match modal::classify_key(ev) {
            modal::ModalKey::Escape => self.cancel(cx),
            modal::ModalKey::Enter => self.submit(cx),
            modal::ModalKey::Other => {}
        }
    }
}

pub fn error_message(e: RangeError) -> SharedString {
    match e {
        RangeError::From => tr!("dialog.date_range.error.from"),
        RangeError::To => tr!("dialog.date_range.error.to"),
        RangeError::Reversed => tr!("dialog.date_range.error.reversed"),
    }
}

impl crate::ui::modal::ModalDialog for DateRangeDialog {
    fn initial_focus(&self, cx: &App) -> FocusHandle {
        self.from.read(cx).focus_handle(cx)
    }
}

impl Focusable for DateRangeDialog {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for DateRangeDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let mut body = v_flex()
            .gap_3()
            .child(modal::field_row(
                tr!("dialog.date_range.from"),
                &self.from,
                muted,
            ))
            .child(modal::field_row(
                tr!("dialog.date_range.to"),
                &self.to,
                muted,
            ))
            .child(
                Label::new(tr!("dialog.date_range.help"))
                    .text_size(crate::ui::style::muted_text_size())
                    .text_color(muted),
            );
        if let Some(msg) = self.error.clone() {
            body = body.child(Label::new(msg).text_color(cx.theme().danger));
        }
        let footer = modal::footer_row(
            "cancel",
            tr!("dialog.cancel"),
            cx.listener(|this, _, _w, cx| this.cancel(cx)),
            "apply",
            tr!("dialog.date_range.confirm"),
            cx.listener(|this, _, _w, cx| this.submit(cx)),
        );
        let frame = modal::dialog_frame(
            cx,
            gpui::px(modal::WIDTH_M),
            tr!("dialog.date_range.title"),
            body,
            footer,
        );
        modal::scrim(&self.focus_handle, cx.listener(Self::on_key_down), frame)
    }
}
