//! The "Download Object" dialog: the ids (or page addresses) of the objects
//! to download, and whether a relation comes with its members. It shows a
//! busy state while they are fetched and an error line when that fails,
//! keeping what was typed.

use gpui::{
    prelude::*, App, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyDownEvent,
    SharedString, Window,
};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    input::InputState,
    label::Label,
    v_flex, ActiveTheme as _, Disableable as _,
};

use crate::object_download::parse_objects;
use crate::remote_control::ObjRef;
use crate::tr;
use crate::ui::modal;
use crate::ui::style::muted_text_size;

pub enum DialogEvent {
    /// The objects to download, and whether relations come with their
    /// members.
    Submit {
        objects: Vec<ObjRef>,
        relation_members: bool,
    },
    Cancelled,
}

pub struct DownloadObjectDialog {
    input: Entity<InputState>,
    relation_members: bool,
    focus_handle: FocusHandle,
    busy: bool,
    error: Option<SharedString>,
}

impl EventEmitter<DialogEvent> for DownloadObjectDialog {}

impl DownloadObjectDialog {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx
            .new(|cx| InputState::new(window, cx).placeholder(tr!("download_object.placeholder")));
        input.update(cx, |state, cx| state.focus(window, cx));
        Self {
            input,
            relation_members: true,
            focus_handle: cx.focus_handle(),
            busy: false,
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

    pub fn relation_members(&self) -> bool {
        self.relation_members
    }

    pub fn set_relation_members(&mut self, on: bool, cx: &mut Context<Self>) {
        self.relation_members = on;
        cx.notify();
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    pub fn error(&self) -> Option<&SharedString> {
        self.error.as_ref()
    }

    /// The objects are being fetched.
    pub fn begin(&mut self, cx: &mut Context<Self>) {
        self.busy = true;
        self.error = None;
        cx.notify();
    }

    /// The download failed: show why; the text stays.
    pub fn fail(&mut self, message: SharedString, cx: &mut Context<Self>) {
        self.busy = false;
        self.error = Some(message);
        cx.notify();
    }

    pub fn press_download(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        match parse_objects(&self.text(cx)) {
            Ok(objects) => cx.emit(DialogEvent::Submit {
                objects,
                relation_members: self.relation_members,
            }),
            Err(e) => {
                self.error = Some(e.to_string().into());
                cx.notify();
            }
        }
    }

    pub fn press_cancel(&mut self, cx: &mut Context<Self>) {
        if !self.busy {
            cx.emit(DialogEvent::Cancelled);
        }
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        match modal::classify_key(ev) {
            modal::ModalKey::Escape => self.press_cancel(cx),
            modal::ModalKey::Enter => self.press_download(cx),
            _ => {}
        }
    }
}

impl crate::ui::modal::ModalDialog for DownloadObjectDialog {
    fn initial_focus(&self, cx: &App) -> FocusHandle {
        self.input.read(cx).focus_handle(cx)
    }
}

impl Focusable for DownloadObjectDialog {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for DownloadObjectDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let can_download = !self.busy && !self.text(cx).trim().is_empty();
        let body = v_flex()
            .gap_3()
            .child(
                Label::new(tr!("download_object.hint"))
                    .text_size(muted_text_size())
                    .text_color(muted),
            )
            .child(modal::field_row(
                tr!("download_object.field"),
                &self.input,
                muted,
            ))
            .child(
                Checkbox::new("download-object-members")
                    .checked(self.relation_members)
                    .label(tr!("download_object.relation_members"))
                    .text_size(crate::ui::style::body_text_size())
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.set_relation_members(*checked, cx)
                    })),
            )
            .children(
                self.error
                    .clone()
                    .map(|e| Label::new(e).text_color(cx.theme().danger)),
            );

        let footer = modal::footer_buttons(
            Button::new("download-object-cancel")
                .label(tr!("dialog.cancel"))
                .disabled(self.busy)
                .on_click(cx.listener(|this, _, _w, cx| this.press_cancel(cx))),
            Button::new("download-object-go")
                .primary()
                .label(if self.busy {
                    tr!("download_object.working")
                } else {
                    tr!("download_object.action")
                })
                .disabled(!can_download)
                .on_click(cx.listener(|this, _, _w, cx| this.press_download(cx))),
        );

        modal::scrim(
            &self.focus_handle,
            cx.listener(Self::on_key_down),
            modal::dialog_frame(
                cx,
                gpui::px(modal::WIDTH_M),
                tr!("download_object.title"),
                body,
                footer,
            ),
        )
    }
}
