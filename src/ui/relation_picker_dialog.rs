//! Modal dialog to pick one of a layer's relations (by name, with a search
//! box): "Add to Relation" appends the selected features to the chosen one.

use gpui::{
    prelude::*, App, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyDownEvent, Window,
};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    input::{Input, InputState},
    label::Label,
    v_flex, ActiveTheme as _, IconName, Sizable as _,
};

use crate::relations::{matching_choices, RelationChoice};
use crate::ui::modal;
use crate::ui::picker_list::{PickerEntry, PickerList};
use crate::ui::style::muted_text_size;
use crate::{tr, tr_count};

pub enum DialogEvent {
    /// The id of the chosen relation.
    Submitted(crate::ids::RelationId),
    Cancelled,
}

pub struct RelationPickerDialog {
    query: Entity<InputState>,
    choices: Vec<RelationChoice>,
    list: PickerList,
    focus_handle: FocusHandle,
}

impl EventEmitter<DialogEvent> for RelationPickerDialog {}

impl RelationPickerDialog {
    /// A picker over `choices` (see `relations::relation_choices`).
    pub fn new(choices: Vec<RelationChoice>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(tr!("dialog.relation_picker.search_placeholder"))
        });
        let focus_handle = cx.focus_handle();
        query.update(cx, |state, cx| state.focus(window, cx));
        Self {
            query,
            choices,
            list: PickerList::new(),
            focus_handle,
        }
    }

    /// The ids of the choices matching what is typed, in list order.
    fn matching_ids(&self, cx: &Context<Self>) -> Vec<crate::ids::RelationId> {
        let text = self.query.read(cx).value().to_string();
        matching_choices(&self.choices, &text)
            .into_iter()
            .map(|c| c.id)
            .collect()
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        cx.emit(DialogEvent::Cancelled);
    }

    fn submit_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.matching_ids(cx).get(self.list.selected()) {
            cx.emit(DialogEvent::Submitted(*id));
        }
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        match modal::classify_key(ev) {
            modal::ModalKey::Escape => self.cancel(cx),
            modal::ModalKey::Enter => self.submit_selected(cx),
            modal::ModalKey::Other => {
                let key = ev.keystroke.key.as_str();
                if matches!(key, "up" | "down") {
                    let count = self.matching_ids(cx).len();
                    if self.list.handle_key(key, count) {
                        cx.notify();
                    }
                }
            }
        }
    }
}

impl crate::ui::modal::ModalDialog for RelationPickerDialog {
    fn initial_focus(&self, cx: &App) -> FocusHandle {
        self.query.read(cx).focus_handle(cx)
    }
}

impl Focusable for RelationPickerDialog {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for RelationPickerDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let text = self.query.read(cx).value().to_string();
        let results: Vec<RelationChoice> = matching_choices(&self.choices, &text)
            .into_iter()
            .cloned()
            .collect();
        self.list.clamp(results.len());

        let entries = results
            .iter()
            .map(|choice| {
                let id = choice.id;
                let detail = tr!(
                    "dialog.relation_picker.detail",
                    id = choice.id,
                    members = tr_count!("dialog.relation_picker.members", choice.member_count)
                );
                PickerEntry::row(
                    v_flex().child(Label::new(choice.name.clone())).child(
                        Label::new(detail)
                            .text_size(muted_text_size())
                            .text_color(muted),
                    ),
                    cx.listener(move |_, _ev, _, cx| cx.emit(DialogEvent::Submitted(id))),
                )
            })
            .collect();
        let list = self.list.render("relation-picker-results", entries, cx);

        let body = v_flex()
            .w_full()
            .gap_3()
            .child(Input::new(&self.query).w_full())
            .child(list);

        let frame = modal::card(
            cx,
            gpui::px(modal::WIDTH_M),
            tr!("dialog.relation_picker.title"),
            body,
        )
        .header_end(
            Button::new("relation-picker-close")
                .ghost()
                .xsmall()
                .icon(IconName::Close)
                .tooltip(tr!("dialog.close"))
                .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
        )
        .build();

        modal::top_aligned(modal::scrim_dismissing(
            &self.focus_handle,
            cx.listener(Self::on_key_down),
            cx.listener(|this, _, _, cx| this.cancel(cx)),
            frame,
        ))
    }
}
