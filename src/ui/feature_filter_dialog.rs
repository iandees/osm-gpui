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

/// What the dialog is for.
#[derive(Debug, Clone, PartialEq)]
pub enum DialogMode {
    /// A new custom filter.
    Add,
    /// The custom filter at this index of the user's list.
    EditCustom(usize),
    /// A built-in filter's selectors; its name is fixed and only shown.
    EditBuiltIn { key: String, name: String },
}

pub enum DialogEvent {
    /// The form passed. For `EditBuiltIn` only `def.selector` matters.
    Submitted {
        mode: DialogMode,
        def: CustomFilterDef,
    },
    Cancelled,
}

pub struct FeatureFilterDialog {
    mode: DialogMode,
    name: Entity<InputState>,
    selector: Entity<InputState>,
    /// Names of the other custom filters, which this one may not take.
    taken: Vec<String>,
    error: Option<SharedString>,
    focus_handle: FocusHandle,
}

impl EventEmitter<DialogEvent> for FeatureFilterDialog {}

impl FeatureFilterDialog {
    /// The dialog for `mode`, filled in with `initial` (name and selectors)
    /// when editing.
    pub fn new(
        mode: DialogMode,
        taken: Vec<String>,
        initial: Option<CustomFilterDef>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!("dialog.feature_filter.name_placeholder"))
        });
        let selector = cx.new(|cx| {
            InputState::new(window, cx)
                .multi_line(true)
                .auto_grow(2, 6)
                .placeholder("way[highway=service][service=parking_aisle]")
        });
        if let Some(def) = initial {
            name.update(cx, |state, cx| state.set_value(def.name, window, cx));
            selector.update(cx, |state, cx| state.set_value(def.selector, window, cx));
        }
        let focus_handle = cx.focus_handle();
        let first = if matches!(mode, DialogMode::EditBuiltIn { .. }) {
            &selector
        } else {
            &name
        };
        first.update(cx, |state, cx| state.focus(window, cx));
        Self {
            mode,
            name,
            selector,
            taken,
            error: None,
            focus_handle,
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let selector: String = self
            .selector
            .read(cx)
            .value()
            .chars()
            .map(|c| if matches!(c, '\n' | '\r') { ' ' } else { c })
            .collect();
        let result = match &self.mode {
            DialogMode::EditBuiltIn { name, .. } => validate_selector(selector.trim())
                .map(|_| CustomFilterDef {
                    name: name.clone(),
                    selector: selector.trim().to_string(),
                })
                .map_err(|e| ValidationError::Selector(e.message)),
            _ => validate(&self.name.read(cx).value(), &selector, &self.taken),
        };
        match result {
            Ok(def) => {
                self.error = None;
                cx.emit(DialogEvent::Submitted {
                    mode: self.mode.clone(),
                    def,
                });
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
        match self.mode {
            DialogMode::EditBuiltIn { .. } => self.selector.read(cx).focus_handle(cx),
            _ => self.name.read(cx).focus_handle(cx),
        }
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
        let built_in = matches!(self.mode, DialogMode::EditBuiltIn { .. });
        let mut body = v_flex()
            .gap_3()
            .when(!built_in, |b| {
                b.child(modal::field_row(
                    tr!("dialog.feature_filter.name"),
                    &self.name,
                    muted,
                ))
            })
            .child(modal::field_row(
                tr!("dialog.feature_filter.selector"),
                &self.selector,
                muted,
            ))
            .child(
                Label::new(if built_in {
                    tr!("dialog.feature_filter.selector_help_built_in")
                } else {
                    tr!("dialog.feature_filter.selector_help")
                })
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
            match self.mode {
                DialogMode::Add => tr!("dialog.feature_filter.confirm"),
                _ => tr!("dialog.feature_filter.confirm_edit"),
            },
            cx.listener(|this, _, _w, cx| this.submit(cx)),
        );
        let title = match &self.mode {
            DialogMode::Add => tr!("dialog.feature_filter.title"),
            DialogMode::EditCustom(_) => tr!("dialog.feature_filter.title_edit"),
            DialogMode::EditBuiltIn { name, .. } => {
                tr!("dialog.feature_filter.title_edit_built_in", name = name)
            }
        };
        let frame = modal::dialog_frame(cx, gpui::px(modal::WIDTH_L), title, body, footer);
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
