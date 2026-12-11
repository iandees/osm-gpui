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

    /// [`Self::handle_key`] for a list with disabled rows: `enabled[i]` is
    /// whether row `i` can be picked. The selection jumps over the disabled
    /// ones, and stays put when no enabled row lies in that direction.
    pub fn handle_key_over(&mut self, key: &str, enabled: &[bool]) -> bool {
        let step: isize = match key {
            "down" => 1,
            "up" => -1,
            _ => return false,
        };
        let mut i = self.selected as isize + step;
        while i >= 0 && (i as usize) < enabled.len() {
            if enabled[i as usize] {
                self.selected = i as usize;
                self.reveal.set(true);
                return true;
            }
            i += step;
        }
        false
    }

    /// Move a selection that sits on a disabled row (a fresh list, a new
    /// query) to the next row that can be picked, else the nearest one
    /// before it. Does nothing when every row is disabled.
    pub fn settle(&mut self, enabled: &[bool]) {
        if enabled.get(self.selected).copied().unwrap_or(true) {
            return;
        }
        let at = self.selected.min(enabled.len());
        let target = enabled[at..]
            .iter()
            .position(|e| *e)
            .map(|offset| at + offset)
            .or_else(|| enabled[..at].iter().rposition(|e| *e));
        if let Some(i) = target {
            self.selected = i;
            self.reveal.set(true);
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
    fn arrows_jump_over_disabled_rows() {
        // Rows 0, 1 and 3 are disabled.
        let enabled = [false, false, true, false, true];
        let mut list = PickerList::new();
        list.settle(&enabled);
        assert_eq!(
            list.selected(),
            2,
            "a fresh list starts on the first row it can pick"
        );
        assert!(
            !list.handle_key_over("up", &enabled),
            "nothing to pick above"
        );
        assert_eq!(list.selected(), 2);
        assert!(list.handle_key_over("down", &enabled));
        assert_eq!(list.selected(), 4);
        assert!(!list.handle_key_over("down", &enabled));
        assert!(list.handle_key_over("up", &enabled));
        assert_eq!(list.selected(), 2);
        assert!(!list.handle_key_over("left", &enabled));
    }

    #[test]
    fn settling_prefers_the_next_row_then_the_one_before() {
        let mut list = PickerList::new();
        list.selected = 3;
        list.settle(&[true, false, false, false]);
        assert_eq!(list.selected(), 0, "nothing after, so the nearest before");
        list.selected = 1;
        list.settle(&[true, false, true, true]);
        assert_eq!(list.selected(), 2);
        list.selected = 1;
        list.settle(&[true, true, true]);
        assert_eq!(list.selected(), 1, "an enabled row stays selected");
        list.settle(&[false, false]);
        assert_eq!(list.selected(), 1, "all disabled: left alone");
        list.settle(&[]);
        assert_eq!(list.selected(), 1);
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
