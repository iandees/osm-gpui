//! The scrolling result list shared by the preset, relation and NSI pickers:
//! a highlighted row moved with the arrow keys (and kept in view), a
//! click-to-pick row, optional group headings and a "no matches" label. A
//! row can be disabled: it is listed and can be highlighted, but not picked.
//!
//! The dialog owns the query input, the filtering and the key handling for
//! Escape/Enter; it asks this for the rest. Every row and heading is a fixed
//! [`ROW_HEIGHT`] and the viewport shows a whole number of them, so no row is
//! ever cut in half at the bottom.

use std::cell::Cell;

use gpui::{
    div, prelude::*, px, AnyElement, App, MouseDownEvent, Pixels, ScrollHandle, SharedString,
    Window,
};
use gpui_component::{label::Label, ActiveTheme as _};

use crate::tr;
use crate::ui::modal;
use crate::ui::style::hint;

/// Height of every row and heading.
pub const ROW_HEIGHT: Pixels = px(44.0);
/// Rows (or headings) visible at once.
const VISIBLE_ROWS: f32 = 6.0;

type PickFn = Box<dyn Fn(&MouseDownEvent, &mut Window, &mut App)>;

/// One entry of the list.
pub enum PickerEntry {
    /// A group heading: not selectable, not counted as a row.
    Heading(SharedString),
    /// A selectable row: its content and what a click on it does. A row
    /// without `on_pick` is disabled: it is listed and can be highlighted,
    /// but shows no pointer cursor or hover highlight and a click does
    /// nothing.
    Row {
        content: AnyElement,
        on_pick: Option<PickFn>,
    },
}

impl PickerEntry {
    pub fn row(
        content: impl IntoElement,
        on_pick: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self::Row {
            content: content.into_any_element(),
            on_pick: Some(Box::new(on_pick)),
        }
    }

    /// A row that cannot be picked (see [`PickerEntry::Row`]). The dialog
    /// owning the list must also ignore Enter on it.
    pub fn disabled_row(content: impl IntoElement) -> Self {
        Self::Row {
            content: content.into_any_element(),
            on_pick: None,
        }
    }
}

/// Selection and scroll state for a picker's list.
pub struct PickerList {
    selected: usize,
    scroll: ScrollHandle,
    /// Set when the selection changed; the next render scrolls it into view
    /// (not every render, which would undo the user's own wheel scrolling).
    reveal: Cell<bool>,
}

impl Default for PickerList {
    fn default() -> Self {
        Self::new()
    }
}

impl PickerList {
    pub fn new() -> Self {
        Self {
            selected: 0,
            scroll: ScrollHandle::new(),
            reveal: Cell::new(false),
        }
    }

    /// Index among the selectable rows (headings excluded).
    pub fn selected(&self) -> usize {
        self.selected
    }

    /// Back to the first row, e.g. when the query changed.
    pub fn reset(&mut self) {
        self.selected = 0;
        self.scroll.scroll_to_top_of_item(0);
        self.reveal.set(false);
    }

    /// Keep the selection inside `count` rows.
    pub fn clamp(&mut self, count: usize) {
        self.selected = self.selected.min(count.saturating_sub(1));
    }

    /// Move the selection for an "up"/"down" key; true when it moved.
    pub fn handle_key(&mut self, key: &str, count: usize) -> bool {
        match modal::move_selection(self.selected, count, key) {
            Some(i) if i != self.selected => {
                self.selected = i;
                self.reveal.set(true);
                true
            }
            _ => false,
        }
    }

    /// The list element for `entries`, or the "no matches" label when there
    /// are no rows.
    pub fn render(&self, id: &'static str, entries: Vec<PickerEntry>, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let accent = theme.accent;

        if !entries.iter().any(|e| matches!(e, PickerEntry::Row { .. })) {
            return Label::new(tr!("dialog.no_matches"))
                .text_color(muted)
                .into_any_element();
        }

        // `scroll_to_item` counts the scroll container's children, so the
        // row's index there (headings included) is what to scroll to.
        let mut selected_child = 0;
        let mut row_no = 0;
        let mut children: Vec<AnyElement> = Vec::with_capacity(entries.len());
        for (child_ix, entry) in entries.into_iter().enumerate() {
            match entry {
                PickerEntry::Heading(label) => children.push(
                    div()
                        .id((id, child_ix))
                        .h(ROW_HEIGHT)
                        .flex()
                        .items_end()
                        .px_2()
                        .pb_1()
                        .child(hint(label, cx).font_weight(gpui::FontWeight::BOLD))
                        .into_any_element(),
                ),
                PickerEntry::Row { content, on_pick } => {
                    let is_selected = row_no == self.selected;
                    if is_selected {
                        selected_child = child_ix;
                    }
                    row_no += 1;
                    children.push(
                        div()
                            .id((id, child_ix))
                            .h(ROW_HEIGHT)
                            .flex_shrink_0()
                            .flex()
                            .flex_col()
                            .justify_center()
                            .overflow_hidden()
                            .px_2()
                            .when(is_selected, |el| el.bg(accent))
                            .child(content)
                            .when_some(on_pick, |el, on_pick| {
                                el.cursor_pointer()
                                    .hover(|el| el.bg(accent))
                                    .on_mouse_down(gpui::MouseButton::Left, on_pick)
                            })
                            .into_any_element(),
                    );
                }
            }
        }
        // Applied at the next layout, so the row the key press selected is
        // brought into view.
        if self.reveal.replace(false) {
            self.scroll.scroll_to_item(selected_child);
        }

        div()
            .id(id)
            .flex()
            .flex_col()
            .w_full()
            .h(ROW_HEIGHT * VISIBLE_ROWS)
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .children(children)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrows_move_and_clamp() {
        let mut list = PickerList::new();
        assert!(!list.handle_key("up", 3));
        assert!(list.handle_key("down", 3));
        assert!(list.handle_key("down", 3));
        assert!(!list.handle_key("down", 3));
        assert_eq!(list.selected(), 2);
        list.clamp(1);
        assert_eq!(list.selected(), 0);
        list.clamp(0);
        assert_eq!(list.selected(), 0);
    }

    #[test]
    fn a_disabled_row_has_nothing_to_pick() {
        assert!(matches!(
            PickerEntry::disabled_row(div()),
            PickerEntry::Row { on_pick: None, .. }
        ));
        assert!(matches!(
            PickerEntry::row(div(), |_, _, _| {}),
            PickerEntry::Row {
                on_pick: Some(_),
                ..
            }
        ));
    }
}
