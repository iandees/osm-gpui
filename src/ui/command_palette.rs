//! The command palette (Cmd/Ctrl-Shift-P): a modal with a search field and a
//! fuzzy-filtered list of every command the menus offer (modes included). The
//! dialog never runs anything itself: it hands the chosen action back in
//! [`PaletteEvent::Run`] and the host dispatches it once the palette is gone.

use gpui::{
    div, prelude::*, px, Action, App, Context, Entity, EventEmitter, FocusHandle, Focusable,
    KeyDownEvent, ScrollHandle, SharedString, Subscription, Window,
};
use gpui_component::{
    input::{Input, InputEvent, InputState},
    label::Label,
    v_flex, ActiveTheme as _,
};

use crate::tr;
use crate::ui::modal;
use crate::ui::style::muted_text_size;

/// Most rows drawn at once; typing narrows the list well below this.
const MAX_ROWS: usize = 100;

/// One command the palette can run.
pub struct PaletteEntry {
    /// The full menu path, e.g. "Edit › Find…". Matched against the query
    /// and shown as the row's text.
    pub path: SharedString,
    /// The key combination bound to the action, if any, ready to display.
    pub shortcut: Option<SharedString>,
    /// A checkable menu item that is currently on.
    pub checked: bool,
    /// The menu shows the item greyed out; the palette lists but won't run it.
    pub disabled: bool,
    pub action: Box<dyn Action>,
}

pub enum PaletteEvent {
    /// Run `action` (picked by `path`, which the host remembers as recent).
    Run {
        action: Box<dyn Action>,
        path: SharedString,
    },
    Cancelled,
}

/// How well `query` matches `text`, or `None` when it does not: every query
/// character must appear in `text`, in order, ignoring case and spaces.
/// Higher is better; a run of consecutive characters and characters that
/// start a word score extra, and gaps between characters cost a little.
pub fn fuzzy_score(query: &str, text: &str) -> Option<i32> {
    let text: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();
    let mut score = 0i32;
    let mut pos = 0usize;
    let mut last: Option<usize> = None;
    for q in query
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
    {
        let found = (pos..text.len()).find(|&i| text[i] == q)?;
        let word_start = found == 0 || !text[found - 1].is_alphanumeric();
        if word_start {
            score += 8;
        }
        match last {
            Some(l) if found == l + 1 => score += 6,
            Some(l) => score -= (found - l - 1).min(5) as i32,
            None => score -= (found as i32).min(5),
        }
        score += 1;
        last = Some(found);
        pos = found + 1;
    }
    Some(score)
}

/// [`fuzzy_score`] of the whole path, plus a bonus when the query is the
/// command's own name (the last path segment) or starts it, and a small
/// penalty for long names, so "add" ranks "Mode › Add" above "Tools › Add to
/// Relation…".
fn rank(query: &str, path: &str) -> Option<i32> {
    let base = fuzzy_score(query, path)?;
    let name = path.rsplit(" › ").next().unwrap_or(path).to_lowercase();
    let name: String = name.chars().filter(|c| !c.is_whitespace()).collect();
    let q: String = query
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let bonus = if name == q {
        40
    } else if name.starts_with(&q) {
        20
    } else {
        0
    };
    Some(base + bonus - (name.chars().count() as i32 / 4))
}

/// The indices of `entries` to list for `query`, best first. An empty query
/// lists the `recent` paths (newest first) and then everything else in menu
/// order; otherwise matches are ordered by score, menu order breaking ties.
pub fn filter_entries(
    entries: &[PaletteEntry],
    query: &str,
    recent: &[SharedString],
) -> Vec<usize> {
    if query.trim().is_empty() {
        let mut out: Vec<usize> = recent
            .iter()
            .filter_map(|r| entries.iter().position(|e| &e.path == r))
            .collect();
        out.dedup();
        for i in 0..entries.len() {
            if !out.contains(&i) {
                out.push(i);
            }
        }
        return out;
    }
    let mut scored: Vec<(i32, usize)> = entries
        .iter()
        .enumerate()
        .filter_map(|(i, e)| rank(query, &e.path).map(|s| (s, i)))
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, i)| i).collect()
}

pub struct CommandPalette {
    entries: Vec<PaletteEntry>,
    recent: Vec<SharedString>,
    query: Entity<InputState>,
    /// Indices into `entries`, in display order.
    shown: Vec<usize>,
    /// Position within `shown` of the highlighted row.
    selected: usize,
    scroll: ScrollHandle,
    focus_handle: FocusHandle,
    _subscription: Subscription,
}

impl EventEmitter<PaletteEvent> for CommandPalette {}

impl CommandPalette {
    pub fn new(
        entries: Vec<PaletteEntry>,
        recent: Vec<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query =
            cx.new(|cx| InputState::new(window, cx).placeholder(tr!("dialog.palette.placeholder")));
        query.update(cx, |state, cx| state.focus(window, cx));
        let subscription = cx.subscribe(&query, |this, _input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.refilter(cx);
            }
        });
        let shown = filter_entries(&entries, "", &recent);
        Self {
            entries,
            recent,
            query,
            shown,
            selected: 0,
            scroll: ScrollHandle::new(),
            focus_handle: cx.focus_handle(),
            _subscription: subscription,
        }
    }

    pub fn query_text(&self, cx: &App) -> String {
        self.query.read(cx).value().to_string()
    }

    /// Replace the query text (and the list with it).
    pub fn set_query(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.query.update(cx, |state, cx| {
            state.set_value(text.to_string(), window, cx)
        });
        self.refilter(cx);
    }

    /// The paths of the rows listed now, best match first.
    pub fn shown_paths(&self) -> Vec<SharedString> {
        self.shown
            .iter()
            .map(|&i| self.entries[i].path.clone())
            .collect()
    }

    pub fn selected_path(&self) -> Option<SharedString> {
        self.shown
            .get(self.selected)
            .map(|&i| self.entries[i].path.clone())
    }

    fn refilter(&mut self, cx: &mut Context<Self>) {
        let text = self.query_text(cx);
        self.shown = filter_entries(&self.entries, &text, &self.recent);
        self.selected = 0;
        self.scroll.scroll_to_item(0);
        cx.notify();
    }

    pub fn move_selection(&mut self, key: &str, cx: &mut Context<Self>) {
        let count = self.shown.len().min(MAX_ROWS);
        if let Some(next) = modal::move_selection(self.selected, count, key) {
            self.selected = next;
            self.scroll.scroll_to_item(next);
            cx.notify();
        }
    }

    /// Run the row at `position` in the list. A disabled row does nothing.
    pub fn run_at(&mut self, position: usize, cx: &mut Context<Self>) {
        let Some(&i) = self.shown.get(position) else {
            return;
        };
        let entry = &self.entries[i];
        if entry.disabled {
            return;
        }
        cx.emit(PaletteEvent::Run {
            action: entry.action.boxed_clone(),
            path: entry.path.clone(),
        });
    }

    pub fn press_cancel(&mut self, cx: &mut Context<Self>) {
        cx.emit(PaletteEvent::Cancelled);
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        match modal::classify_key(ev) {
            modal::ModalKey::Escape => self.press_cancel(cx),
            modal::ModalKey::Enter => self.run_at(self.selected, cx),
            modal::ModalKey::Other => {
                if let key @ ("up" | "down") = ev.keystroke.key.as_str() {
                    self.move_selection(key, cx);
                }
            }
        }
    }
}

impl modal::ModalDialog for CommandPalette {
    fn initial_focus(&self, cx: &App) -> FocusHandle {
        self.query.read(cx).focus_handle(cx)
    }
}

impl Focusable for CommandPalette {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for CommandPalette {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let accent = theme.accent;

        let rows = self
            .shown
            .iter()
            .take(MAX_ROWS)
            .enumerate()
            .map(|(position, &i)| {
                let entry = &self.entries[i];
                let text_color = if entry.disabled {
                    muted
                } else {
                    theme.foreground
                };
                div()
                    .id(("palette-row", position))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .when(!entry.disabled, |el| el.cursor_pointer())
                    .when(position == self.selected, |el| el.bg(accent))
                    .hover(|el| el.bg(accent))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_1()
                            .child(div().w(px(14.0)).text_color(muted).child(if entry.checked {
                                "✓"
                            } else {
                                ""
                            }))
                            .child(Label::new(entry.path.clone()).text_color(text_color)),
                    )
                    .children(
                        entry
                            .shortcut
                            .clone()
                            .map(|s| Label::new(s).text_size(muted_text_size()).text_color(muted)),
                    )
                    .on_click(cx.listener(move |this, _, _w, cx| this.run_at(position, cx)))
            });

        let list = if self.shown.is_empty() {
            div()
                .px_2()
                .py_1()
                .child(
                    Label::new(tr!("dialog.palette.empty"))
                        .text_size(muted_text_size())
                        .text_color(muted),
                )
                .into_any_element()
        } else {
            div()
                .id("palette-list")
                .max_h(px(360.0))
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .child(v_flex().children(rows))
                .into_any_element()
        };

        let body = v_flex()
            .w(px(560.0 - 32.0))
            .gap_2()
            .child(div().w_full().child(Input::new(&self.query).w_full()))
            .child(list);

        let frame = modal::card(cx, px(560.0), tr!("dialog.palette.title"), body).build();
        modal::scrim_dismissing(
            &self.focus_handle,
            cx.listener(Self::on_key_down),
            cx.listener(|this, _, _w, cx| this.press_cancel(cx)),
            frame,
        )
        // Top-aligned, not centred: the card's top edge (and so the search
        // field) stays put while the list below it grows and shrinks.
        .items_start()
        .pt(px(96.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    gpui::actions!(palette_test, [Nop]);

    fn entry(path: &str) -> PaletteEntry {
        PaletteEntry {
            path: path.to_string().into(),
            shortcut: None,
            checked: false,
            disabled: false,
            action: Box::new(Nop),
        }
    }

    fn names(entries: &[PaletteEntry], idx: &[usize]) -> Vec<String> {
        idx.iter().map(|&i| entries[i].path.to_string()).collect()
    }

    #[test]
    fn subsequence_matches_ignoring_case_and_spaces() {
        assert!(fuzzy_score("sel all", "Edit › Select All").is_some());
        assert!(fuzzy_score("EDF", "Edit › Find…").is_some());
        assert!(fuzzy_score("zzz", "Edit › Find…").is_none());
        // Order matters.
        assert!(fuzzy_score("fe", "Edit › Find…").is_none());
    }

    #[test]
    fn word_starts_and_runs_beat_scattered_letters() {
        let tight = fuzzy_score("find", "Edit › Find…").unwrap();
        let loose = fuzzy_score("find", "File › Download Notes Data").unwrap();
        assert!(tight > loose);
    }

    #[test]
    fn matches_are_ranked_best_first() {
        let entries = [
            entry("Imagery › Bing Aerial"),
            entry("Mode › Add"),
            entry("Edit › Add Tag"),
        ];
        let got = filter_entries(&entries, "add", &[]);
        assert_eq!(names(&entries, &got), ["Mode › Add", "Edit › Add Tag"]);
    }

    #[test]
    fn a_command_named_by_the_query_beats_one_that_merely_starts_with_it() {
        let entries = [entry("Tools › Add to Relation…"), entry("Mode › Add")];
        let got = filter_entries(&entries, "add", &[]);
        assert_eq!(names(&entries, &got)[0], "Mode › Add");
    }

    #[test]
    fn empty_query_lists_recent_first_then_menu_order() {
        let entries = [entry("A"), entry("B"), entry("C")];
        let got = filter_entries(&entries, "  ", &["C".into(), "gone".into()]);
        assert_eq!(names(&entries, &got), ["C", "A", "B"]);
    }
}
