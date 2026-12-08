//! The question a Remote Control request asks the user before it reads a
//! file, fetches an address, adds data or changes data (see
//! `remote_control::consent`). Shows the request exactly: the command, the
//! web page it came from, and the file, address, data or tags it names.
//!
//! Escape denies. Enter does nothing: an approval is always a deliberate
//! click, never a stray key.

use gpui::{
    div, prelude::*, App, Context, EventEmitter, FocusHandle, Focusable, KeyDownEvent,
    SharedString, Window,
};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    v_flex, ActiveTheme as _,
};

use crate::remote_control::consent::{Answer, DetailKind, Permission, PromptInfo};
use crate::tr;
use crate::ui::modal;
use crate::ui::style::muted_text_size;

pub enum DialogEvent {
    /// The user answered (or pressed Escape, which denies).
    Answered(Answer),
}

pub struct RemoteConsentDialog {
    /// The id of the question this answers (see `Broker::current`).
    prompt_id: u64,
    info: PromptInfo,
    focus_handle: FocusHandle,
}

impl EventEmitter<DialogEvent> for RemoteConsentDialog {}

/// At most this many characters of one detail are shown.
const MAX_SHOWN_CHARS: usize = 1500;
/// Details are broken into lines of this many characters, so an address with
/// no spaces stays inside the card.
const LINE_CHARS: usize = 56;

/// `text` cut to what the card shows, broken into short lines.
pub fn wrap_detail(text: &str) -> String {
    let total = text.chars().count();
    let shown: Vec<char> = text.chars().take(MAX_SHOWN_CHARS).collect();
    let mut out = String::new();
    for (i, chunk) in shown.chunks(LINE_CHARS).enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.extend(chunk);
    }
    if total > MAX_SHOWN_CHARS {
        out.push_str(&format!(
            "\n… ({} more characters)",
            total - MAX_SHOWN_CHARS
        ));
    }
    out
}

/// The name of a kind of request, as Settings and this dialog list it.
pub fn permission_label(permission: Permission) -> SharedString {
    crate::i18n::tr_dynamic(&format!(
        "settings.editing.remote_permission.{}",
        permission.key()
    ))
}

fn detail_label(kind: DetailKind) -> SharedString {
    match kind {
        DetailKind::Url => tr!("dialog.remote_consent.detail_url"),
        DetailKind::File => tr!("dialog.remote_consent.detail_file"),
        DetailKind::Data => tr!("dialog.remote_consent.detail_data"),
        DetailKind::Name => tr!("dialog.remote_consent.detail_name"),
        DetailKind::Position => tr!("dialog.remote_consent.detail_position"),
        DetailKind::Tags => tr!("dialog.remote_consent.detail_tags"),
    }
}

impl RemoteConsentDialog {
    pub fn new(
        prompt_id: u64,
        info: PromptInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        Self {
            prompt_id,
            info,
            focus_handle,
        }
    }

    pub fn prompt_id(&self) -> u64 {
        self.prompt_id
    }

    pub fn info(&self) -> &PromptInfo {
        &self.info
    }

    pub fn answer(&mut self, answer: Answer, cx: &mut Context<Self>) {
        cx.emit(DialogEvent::Answered(answer));
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if modal::classify_key(ev) == modal::ModalKey::Escape {
            self.answer(Answer::Deny, cx);
        }
    }

    fn origin_text(&self) -> SharedString {
        match self.info.origin.as_deref() {
            None => tr!("dialog.remote_consent.from_unknown"),
            Some("null") => tr!("dialog.remote_consent.from_null"),
            Some(origin) => origin.to_string().into(),
        }
    }
}

impl modal::ModalDialog for RemoteConsentDialog {}

impl Focusable for RemoteConsentDialog {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for RemoteConsentDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let row = |label: SharedString, value: String| {
            v_flex()
                .gap_0p5()
                .child(
                    div()
                        .text_size(muted_text_size())
                        .text_color(muted)
                        .child(label),
                )
                .child(div().text_color(fg).child(value))
        };

        let mut body = v_flex()
            .gap_3()
            .child(
                div()
                    .text_color(fg)
                    .child(tr!("dialog.remote_consent.intro")),
            )
            .child(row(
                tr!("dialog.remote_consent.from"),
                wrap_detail(&self.origin_text()),
            ))
            .child(row(
                tr!("dialog.remote_consent.request"),
                self.info.command.clone(),
            ));
        for (kind, value) in &self.info.details {
            body = body.child(row(detail_label(*kind), wrap_detail(value)));
        }
        let kinds = self
            .info
            .permissions
            .iter()
            .map(|p| permission_label(*p).to_string())
            .collect::<Vec<_>>()
            .join("; ");
        body = body
            .child(
                div()
                    .text_size(muted_text_size())
                    .text_color(muted)
                    .child(tr!("dialog.remote_consent.warning")),
            )
            .child(
                div()
                    .text_size(muted_text_size())
                    .text_color(muted)
                    .child(tr!("dialog.remote_consent.always_hint", kinds = kinds)),
            );

        let footer = div()
            .flex()
            .flex_row()
            .justify_end()
            .gap_2()
            .child(
                Button::new("remote-consent-always")
                    .label(tr!("dialog.remote_consent.allow_always"))
                    .on_click(cx.listener(|this, _, _w, cx| this.answer(Answer::AllowAlways, cx))),
            )
            .child(
                Button::new("remote-consent-once")
                    .label(tr!("dialog.remote_consent.allow_once"))
                    .on_click(cx.listener(|this, _, _w, cx| this.answer(Answer::AllowOnce, cx))),
            )
            .child(
                Button::new("remote-consent-deny")
                    .primary()
                    .label(tr!("dialog.remote_consent.deny"))
                    .on_click(cx.listener(|this, _, _w, cx| this.answer(Answer::Deny, cx))),
            );

        let frame = modal::dialog_frame(
            cx,
            gpui::px(modal::WIDTH_L),
            tr!("dialog.remote_consent.title"),
            body,
            footer,
        );
        modal::scrim(&self.focus_handle, cx.listener(Self::on_key_down), frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn long_details_are_broken_into_lines_and_capped() {
        let url = format!("https://example.org/{}", "a".repeat(200));
        let wrapped = wrap_detail(&url);
        assert!(wrapped.lines().all(|l| l.chars().count() <= LINE_CHARS));
        assert_eq!(wrapped.replace('\n', ""), url);
        let huge = "x".repeat(MAX_SHOWN_CHARS + 40);
        let shown = wrap_detail(&huge);
        assert!(shown.ends_with("… (40 more characters)"), "{shown}");
        assert_eq!(wrap_detail("short"), "short");
        assert_eq!(wrap_detail(""), "");
    }
}
