//! Modal dialog to add a custom feature filter: a name and the MapCSS
//! selectors of the features it holds (see `crate::feature_filters`).

use crate::feature_filters::{validate_selector, CustomFilterDef};
use crate::tr;
use crate::ui::modal;
use gpui::{
    prelude::*, App, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyDownEvent,
    SharedString, Window,
};
use gpui_component::{input::InputState, label::Label, v_flex, ActiveTheme as _};

/// Why the form was refused.
#[derive(Debug, Clone, PartialEq)]
pub enum ValidationError {
    NameEmpty,
    NameTaken,
    Selector(String),
}

/// Check the form: a name not already used by one of `taken`, and selectors
/// that parse.
pub fn validate(
    name: &str,
    selector: &str,
    taken: &[String],
) -> Result<CustomFilterDef, ValidationError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(ValidationError::NameEmpty);
    }
    if taken.iter().any(|t| t == name) {
        return Err(ValidationError::NameTaken);
    }
    let selector = selector.trim();
    validate_selector(selector).map_err(|e| ValidationError::Selector(e.message))?;
    Ok(CustomFilterDef {
        name: name.to_string(),
        selector: selector.to_string(),
    })
}

pub enum DialogEvent {
    Submitted(CustomFilterDef),
    Cancelled,
}

pub struct FeatureFilterDialog {
    name: Entity<InputState>,
    selector: Entity<InputState>,
    /// Names of the custom filters there already are.
    taken: Vec<String>,
    error: Option<SharedString>,
    focus_handle: FocusHandle,
}

impl EventEmitter<DialogEvent> for FeatureFilterDialog {}

impl FeatureFilterDialog {
    pub fn new(taken: Vec<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!("dialog.feature_filter.name_placeholder"))
        });
        let selector = cx.new(|cx| {
            InputState::new(window, cx)
                .multi_line(true)
                .auto_grow(2, 6)
                .placeholder("way[highway=service][service=parking_aisle]")
        });
        let focus_handle = cx.focus_handle();
        name.update(cx, |state, cx| state.focus(window, cx));
        Self {
            name,
            selector,
            taken,
            error: None,
            focus_handle,
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value().to_string();
        let selector: String = self
            .selector
            .read(cx)
            .value()
            .chars()
            .map(|c| if matches!(c, '\n' | '\r') { ' ' } else { c })
            .collect();
        match validate(&name, &selector, &self.taken) {
            Ok(def) => {
                self.error = None;
                cx.emit(DialogEvent::Submitted(def));
            }
            Err(e) => {
                self.error = Some(error_message(&e));
                cx.notify();
            }
        }
    }

    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        cx.emit(DialogEvent::Cancelled);
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match modal::classify_key(ev) {
            modal::ModalKey::Escape => self.cancel(cx),
            modal::ModalKey::Enter => {
                if !self.selector.read(cx).focus_handle(cx).is_focused(window) {
                    self.submit(cx)
                }
            }
            modal::ModalKey::Other => {}
        }
    }
}

pub fn error_message(e: &ValidationError) -> SharedString {
    match e {
        ValidationError::NameEmpty => tr!("dialog.feature_filter.error.name_empty"),
        ValidationError::NameTaken => tr!("dialog.feature_filter.error.name_taken"),
        ValidationError::Selector(msg) => {
            tr!("dialog.feature_filter.error.selector", message = msg)
        }
    }
}

impl crate::ui::modal::ModalDialog for FeatureFilterDialog {
    fn initial_focus(&self, cx: &App) -> FocusHandle {
        self.name.read(cx).focus_handle(cx)
    }
}

impl Focusable for FeatureFilterDialog {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for FeatureFilterDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let mut body = v_flex()
            .gap_3()
            .child(modal::field_row(
                tr!("dialog.feature_filter.name"),
                &self.name,
                muted,
            ))
            .child(modal::field_row(
                tr!("dialog.feature_filter.selector"),
                &self.selector,
                muted,
            ))
            .child(
                Label::new(tr!("dialog.feature_filter.selector_help"))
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
            "add",
            tr!("dialog.feature_filter.confirm"),
            cx.listener(|this, _, _w, cx| this.submit(cx)),
        );
        let frame = modal::dialog_frame(
            cx,
            gpui::px(520.0),
            tr!("dialog.feature_filter.title"),
            body,
            footer,
        );
        modal::scrim(&self.focus_handle, cx.listener(Self::on_key_down), frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_and_good_selectors_make_a_filter() {
        let def = validate(" Aisles ", " way[service=parking_aisle] ", &[]).unwrap();
        assert_eq!(def.name, "Aisles");
        assert_eq!(def.selector, "way[service=parking_aisle]");
    }

    #[test]
    fn names_must_be_given_and_unique() {
        assert_eq!(
            validate(" ", "way[a]", &[]),
            Err(ValidationError::NameEmpty)
        );
        assert_eq!(
            validate("A", "way[a]", &["A".into()]),
            Err(ValidationError::NameTaken)
        );
    }

    #[test]
    fn bad_selectors_say_why() {
        assert!(matches!(
            validate("A", "way[a", &[]),
            Err(ValidationError::Selector(_))
        ));
    }
}
