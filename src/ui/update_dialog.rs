//! "Check for Updates" modal: shows where a check or an in-place update
//! stands (checking, up to date, a release is available, downloading,
//! failed) and offers the next step. The app owns the work and feeds this
//! dialog its [`UpdateStatus`]; the dialog only reports what the user chose.
//! An in-window modal like `about_dialog.rs`.

use gpui::{
    div, prelude::*, App, Context, EventEmitter, FocusHandle, Focusable, KeyDownEvent,
    SharedString, Window,
};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    v_flex, ActiveTheme as _, Disableable as _,
};

use crate::tr;
use crate::ui::modal;
use crate::version::VERSION;

/// What the dialog is showing.
#[derive(Debug, Clone, PartialEq)]
pub enum UpdateStatus {
    Checking,
    UpToDate,
    /// A newer release can be installed. `unsaved` is whether any layer has
    /// edits not yet uploaded (they are autosaved and offered back after the
    /// restart, which the dialog says).
    Available {
        version: String,
        unsaved: bool,
    },
    /// A newer release exists but there is no package for this platform.
    NoPackage {
        version: String,
    },
    /// `done` of `total` bytes (when known) have arrived.
    Downloading {
        done: u64,
        total: Option<u64>,
    },
    /// Unpacking and swapping the new version in.
    Installing,
    Failed(String),
}

pub enum DialogEvent {
    /// Closed (Close/Later, Esc). While downloading this also cancels it.
    Closed,
    /// "Install and Restart".
    Install,
    /// "Release Notes": open the release page.
    ViewRelease,
    /// "Try Again" after a failure.
    Retry,
}

pub struct UpdateDialog {
    status: UpdateStatus,
    focus_handle: FocusHandle,
}

impl EventEmitter<DialogEvent> for UpdateDialog {}

impl UpdateDialog {
    pub fn new(status: UpdateStatus, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        Self {
            status,
            focus_handle,
        }
    }

    pub fn status(&self) -> &UpdateStatus {
        &self.status
    }

    pub fn set_status(&mut self, status: UpdateStatus, cx: &mut Context<Self>) {
        self.status = status;
        cx.notify();
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        match modal::classify_key(ev) {
            modal::ModalKey::Escape => cx.emit(DialogEvent::Closed),
            modal::ModalKey::Enter => match self.status {
                UpdateStatus::Available { unsaved, .. } => {
                    if !unsaved {
                        cx.emit(DialogEvent::Install)
                    }
                }
                UpdateStatus::Checking
                | UpdateStatus::Downloading { .. }
                | UpdateStatus::Installing => {}
                _ => cx.emit(DialogEvent::Closed),
            },
            modal::ModalKey::Other => {}
        }
    }

    /// The text for the current status, and a second line if any.
    fn message(&self) -> (SharedString, Option<SharedString>) {
        match &self.status {
            UpdateStatus::Checking => (tr!("dialog.update.checking"), None),
            UpdateStatus::UpToDate => (tr!("dialog.update.up_to_date", version = VERSION), None),
            UpdateStatus::Available { version, unsaved } => (
                tr!("dialog.update.available", new = version, current = VERSION),
                unsaved.then(|| tr!("dialog.update.unsaved_note")),
            ),
            UpdateStatus::NoPackage { version } => {
                (tr!("dialog.update.no_package", new = version), None)
            }
            UpdateStatus::Downloading { done, total } => (
                tr!("dialog.update.downloading"),
                Some(progress_text(*done, *total).into()),
            ),
            UpdateStatus::Installing => (tr!("dialog.update.installing"), None),
            UpdateStatus::Failed(e) => (tr!("dialog.update.failed", detail = e.clone()), None),
        }
    }
}

/// "12.0 MB / 48.0 MB (25%)", or just the amount so far without a length.
pub fn progress_text(done: u64, total: Option<u64>) -> String {
    let mb = |b: u64| format!("{:.1} MB", b as f64 / 1_000_000.0);
    match total {
        Some(t) if t > 0 => format!("{} / {} ({}%)", mb(done), mb(t), done * 100 / t),
        _ => mb(done),
    }
}

impl modal::ModalDialog for UpdateDialog {}

impl Focusable for UpdateDialog {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for UpdateDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (message, detail) = self.message();

        let close_button = |id: &'static str, label: SharedString, cx: &mut Context<Self>| {
            Button::new(id)
                .label(label)
                .on_click(cx.listener(|_, _, _w, cx| cx.emit(DialogEvent::Closed)))
        };
        let notes_button = |primary: bool, label: SharedString, cx: &mut Context<Self>| {
            let b = Button::new("update-notes")
                .label(label)
                .on_click(cx.listener(|_, _, _w, cx| cx.emit(DialogEvent::ViewRelease)));
            if primary {
                b.primary()
            } else {
                b
            }
        };
        let mut footer = div().flex().flex_row().justify_end().gap_2();
        match &self.status {
            UpdateStatus::Available { unsaved, .. } => {
                footer = footer
                    .child(notes_button(false, tr!("dialog.update.release_notes"), cx))
                    .child(close_button("update-later", tr!("dialog.update.later"), cx))
                    .child(
                        Button::new("update-install")
                            .primary()
                            .label(tr!("dialog.update.install"))
                            .disabled(*unsaved)
                            .on_click(cx.listener(|_, _, _w, cx| cx.emit(DialogEvent::Install))),
                    );
            }
            UpdateStatus::NoPackage { .. } => {
                footer = footer
                    .child(close_button("update-close", tr!("dialog.update.close"), cx))
                    .child(notes_button(true, tr!("dialog.update.open_release"), cx));
            }
            UpdateStatus::Failed(_) => {
                footer = footer
                    .child(close_button("update-close", tr!("dialog.update.close"), cx))
                    .child(
                        Button::new("update-retry")
                            .primary()
                            .label(tr!("dialog.update.retry"))
                            .on_click(cx.listener(|_, _, _w, cx| cx.emit(DialogEvent::Retry))),
                    );
            }
            UpdateStatus::Checking | UpdateStatus::Downloading { .. } => {
                footer = footer.child(close_button(
                    "update-cancel",
                    tr!("dialog.update.cancel"),
                    cx,
                ));
            }
            UpdateStatus::Installing => {}
            UpdateStatus::UpToDate => {
                footer = footer.child(
                    Button::new("update-close")
                        .primary()
                        .label(tr!("dialog.update.close"))
                        .on_click(cx.listener(|_, _, _w, cx| cx.emit(DialogEvent::Closed))),
                );
            }
        }

        let mut body = v_flex()
            .gap_2()
            .text_color(cx.theme().foreground)
            .child(message);
        if let Some(detail) = detail {
            body = body.child(div().text_color(cx.theme().muted_foreground).child(detail));
        }

        let frame = modal::dialog_frame(
            cx,
            gpui::px(modal::WIDTH_M),
            tr!("dialog.update.title"),
            body,
            footer,
        );
        modal::scrim(&self.focus_handle, cx.listener(Self::on_key_down), frame)
    }
}

#[cfg(test)]
mod tests {
    use super::progress_text;

    #[test]
    fn progress_shows_percent_when_the_length_is_known() {
        assert_eq!(
            progress_text(12_000_000, Some(48_000_000)),
            "12.0 MB / 48.0 MB (25%)"
        );
        assert_eq!(progress_text(3_500_000, None), "3.5 MB");
        assert_eq!(progress_text(0, Some(0)), "0.0 MB");
    }
}
