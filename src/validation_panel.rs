//! The side panel's Validation section: the validator's findings for the
//! pending changes, kept next to the map so problems can be fixed one after
//! another without reopening anything.
//!
//! The section exists only after Tools > Validate (or the upload dialog's
//! "Show in side panel") and until its close button. While it exists it is
//! re-run, debounced, whenever the edited data changed (see [`Signal`]).

use std::time::Duration;

use gpui::{div, prelude::*, px, Context};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    label::Label,
    ActiveTheme as _, IconName, Sizable as _,
};

use osm_gpui::edit_ops::Recording;
use osm_gpui::layers::LayerId;
use osm_gpui::ui::style::muted_text_size;
use osm_gpui::ui::validation_list::{
    feature_refs, finding_key, findings_rows, group_findings, note_row, position_of, summary_text,
    FindingKey,
};
use osm_gpui::validator::{apply_fix, Fix, Report};
use osm_gpui::{tr, tr_count};

use crate::side_panel::SidePanelSection;
use crate::undo::{EditLabel, UndoableAction};
use crate::MapViewer;

/// How long after the last change the list is refreshed.
pub(crate) const REFRESH_DELAY: Duration = Duration::from_millis(300);

/// What "the edited data changed" means: `(undo stack revision, data
/// generation, active layer)`. The revision is bumped by every edit, undo and
/// redo; the data generation by what changes data outside the history
/// (an upload being applied, reconciliation, a layer added or deleted).
///
/// The last number counts changes of the imported rule files, so the list is
/// re-run when one is added, switched or removed in Settings.
pub(crate) type Signal = (u64, u64, Option<LayerId>, u64);

pub(crate) struct ValidationPanel {
    pub report: Report,
    /// The signal the report was computed at.
    ran_at: Signal,
    /// The latest signal seen by the watcher; a refresh is scheduled when it
    /// changes.
    seen: Signal,
    /// Counts the refreshes scheduled; only the latest one runs.
    generation: u64,
    /// The finding last clicked, so its row stays highlighted across
    /// refreshes while it still exists and its objects stay selected.
    current: Option<FindingKey>,
    /// Keys of the groups (see `validation_list::Group`) folded shut.
    collapsed: std::collections::HashSet<String>,
}

impl ValidationPanel {
    pub(crate) fn current(&self) -> Option<&FindingKey> {
        self.current.as_ref()
    }
}

/// About how tall one finding's row (a line of objects) or group header is.
const ROW_HEIGHT_ESTIMATE: f32 = 28.0;

impl MapViewer {
    /// What the Validation section asks of the side panel layout, or `None`
    /// when it is not showing.
    pub(crate) fn validation_want(&self) -> Option<crate::side_panel_layout::Want> {
        let panel = self.validation.as_ref()?;
        Some(crate::side_panel_layout::Want {
            open: self.side_panel_open.is_open(SidePanelSection::Validation),
            content: (panel.report.entries.len() + group_findings(&panel.report).len()).max(1)
                as f32
                * ROW_HEIGHT_ESTIMATE,
            extra: 0.0,
        })
    }

    fn validation_signal(&self) -> Signal {
        (
            self.undo_stack.revision,
            self.data_generation,
            self.active_layer,
            osm_gpui::validator::rule_store::generation(),
        )
    }

    /// Whether the Validation section is in the side panel.
    pub(crate) fn validation_shown(&self) -> bool {
        self.validation.is_some()
    }

    /// The report the Validation section shows, if it is showing.
    pub(crate) fn shown_validation(&self) -> Option<&Report> {
        self.validation.as_ref().map(|p| &p.report)
    }

    /// "Show in side panel": the explicit request to see the list, so the
    /// section is shown expanded.
    pub(crate) fn show_validation_expanded(&mut self, cx: &mut Context<Self>) {
        self.show_validation(cx);
        self.side_panel_open.set(SidePanelSection::Validation, true);
        cx.notify();
    }

    /// Tools > Validate: run the checks and show the section, whatever the
    /// result. It starts collapsed (its header carries the counts) and a later
    /// Validate keeps whatever state the user left it in.
    pub(crate) fn show_validation(&mut self, cx: &mut Context<Self>) {
        let report = self.validation_report();
        self.set_status(if report.checked_changes {
            summary_text(&report)
        } else {
            tr!("validator.nothing_pending")
        });
        let signal = self.validation_signal();
        let (current, collapsed) = self
            .validation
            .take()
            .map(|p| (p.current, p.collapsed))
            .unwrap_or_default();
        self.validation = Some(ValidationPanel {
            report,
            ran_at: signal,
            seen: signal,
            generation: 0,
            current,
            collapsed,
        });
        cx.notify();
    }

    /// The close button: remove the section.
    pub(crate) fn close_validation(&mut self, cx: &mut Context<Self>) {
        self.validation = None;
        cx.notify();
    }

    /// Re-run the validator now and keep the current finding if it is still
    /// reported.
    fn rerun_validation(&mut self) {
        let report = self.validation_report();
        let signal = self.validation_signal();
        if let Some(panel) = self.validation.as_mut() {
            if panel
                .current
                .as_ref()
                .is_some_and(|key| position_of(&report, key).is_none())
            {
                panel.current = None;
            }
            panel.report = report;
            panel.ran_at = signal;
            panel.seen = signal;
        }
    }

    /// Called every frame: when the edited data changed since the section was
    /// last filled, schedule one refresh [`REFRESH_DELAY`] after the last
    /// change (debounced).
    pub(crate) fn watch_validation(&mut self, cx: &mut Context<Self>) {
        let signal = self.validation_signal();
        let Some(panel) = self.validation.as_mut() else {
            return;
        };
        if signal == panel.seen {
            return;
        }
        panel.seen = signal;
        panel.generation += 1;
        let generation = panel.generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REFRESH_DELAY).await;
            let _ = this.update(cx, |this, cx| this.refresh_validation(generation, cx));
        })
        .detach();
    }

    /// The scheduled refresh: runs only if no later change replaced it and the
    /// data differs from what the shown report was computed from.
    fn refresh_validation(&mut self, generation: u64, cx: &mut Context<Self>) {
        let signal = self.validation_signal();
        let Some(panel) = self.validation.as_ref() else {
            return;
        };
        if panel.generation != generation || panel.ran_at == signal {
            return;
        }
        self.rerun_validation();
        cx.notify();
    }

    /// The Fix button of row `index`.
    pub(crate) fn fix_finding(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(key) = self
            .validation
            .as_ref()
            .and_then(|p| p.report.entries.get(index))
            .map(finding_key)
        else {
            return;
        };
        self.apply_fixes(Some(key), cx);
    }

    /// "Fix all": every finding that has a fix.
    pub(crate) fn fix_all_findings(&mut self, cx: &mut Context<Self>) {
        self.apply_fixes(None, cx);
    }

    /// Apply the fix of the finding `only` (or of every finding with one),
    /// each as its own all-or-nothing edit, as one undo step per layer. The
    /// report is re-run first so no fix is built from stale data; a fix the
    /// layer refuses (an earlier fix already changed what it needed) is
    /// rolled back and skipped.
    fn apply_fixes(&mut self, only: Option<FindingKey>, cx: &mut Context<Self>) {
        if self.refuse_edit_during_upload() {
            return;
        }
        self.rerun_validation();
        let Some(panel) = self.validation.as_ref() else {
            return;
        };
        let mut per_layer: Vec<(LayerId, Vec<Fix>)> = Vec::new();
        for entry in &panel.report.entries {
            let Some(fix) = entry.finding.fix.clone() else {
                continue;
            };
            if only.as_ref().is_some_and(|k| *k != finding_key(entry)) {
                continue;
            }
            match per_layer.iter_mut().find(|(l, _)| *l == entry.layer) {
                Some((_, fixes)) => fixes.push(fix),
                None => per_layer.push((entry.layer, vec![fix])),
            }
        }
        let mut applied = 0usize;
        let mut first_label = None;
        let mut failure = None;
        let mut steps = Vec::new();
        for (layer_id, fixes) in per_layer {
            let Some(editable) = self
                .layer_manager
                .find_layer_mut(layer_id)
                .and_then(|l| l.as_editable_mut())
            else {
                continue;
            };
            let mut rec = Recording::new(layer_id, editable);
            for fix in &fixes {
                let mark = rec.mark();
                match apply_fix(&mut rec, fix) {
                    Ok(()) => {
                        applied += 1;
                        first_label.get_or_insert_with(|| fix.label.clone());
                    }
                    Err(e) => {
                        rec.roll_back_to(mark);
                        failure = Some(e.to_string());
                    }
                }
            }
            let ops = rec.into_ops();
            if !ops.is_empty() {
                steps.push((layer_id, ops));
            }
        }
        let label = match (applied, first_label) {
            (1, Some(label)) => label,
            (n, _) if n > 1 => tr_count!("validator.fix.fixed", n).to_string(),
            _ => {
                if let Some(detail) = failure {
                    self.set_status(tr!("validator.fix.not_fixed", detail = detail));
                }
                return;
            }
        };
        let mut actions: Vec<UndoableAction> = steps
            .into_iter()
            .map(|(layer, ops)| UndoableAction::edit(layer, EditLabel::Text(label.clone()), ops))
            .collect();
        if actions.len() == 1 {
            self.undo_stack.push(actions.remove(0));
        } else {
            self.undo_stack.push(UndoableAction::Batch {
                label: label.clone(),
                actions,
            });
        }
        self.set_status(label);
        self.rerun_validation();
        cx.notify();
    }

    /// A click on row `index`: select the finding's objects and zoom to
    /// them. The list stays where it is.
    pub(crate) fn select_finding(&mut self, index: usize, cx: &mut Context<Self>) -> bool {
        let Some(panel) = self.validation.as_mut() else {
            return false;
        };
        let Some(entry) = panel.report.entries.get(index) else {
            return false;
        };
        let features = feature_refs(entry);
        panel.current = Some(finding_key(entry));
        self.show_features(&features, cx);
        true
    }

    /// Index of the row to highlight: the clicked finding while its objects
    /// are still what is selected.
    pub(crate) fn highlighted_finding(&self) -> Option<usize> {
        let panel = self.validation.as_ref()?;
        let key = panel.current()?;
        let index = position_of(&panel.report, key)?;
        let refs = &key.1;
        let same =
            refs.len() == self.selected.len() && refs.iter().all(|f| self.selected.contains(f));
        same.then_some(index)
    }

    /// The whole Validation section for the side panel, or `None` when no
    /// validation has been run.
    pub(crate) fn render_validation_section(
        &self,
        list_max_height: f32,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        let panel = self.validation.as_ref()?;
        let report = &panel.report;
        let theme = cx.theme().clone();
        let open = self.side_panel_open.is_open(SidePanelSection::Validation);

        // The counts sit in the header so they show when it is collapsed.
        let counts = if report.is_empty() {
            None
        } else {
            Some(
                Label::new(summary_text(report))
                    .text_size(muted_text_size())
                    .text_color(if report.has_errors() {
                        theme.danger
                    } else {
                        theme.warning
                    }),
            )
        };
        let trailing = div()
            .flex()
            .flex_row()
            .flex_1()
            .min_w_0()
            .items_center()
            .justify_between()
            .gap_1()
            .child(div().min_w_0().truncate().children(counts))
            .children(
                report
                    .entries
                    .iter()
                    .any(|e| e.finding.fix.is_some())
                    .then(|| {
                        Button::new("validation-fix-all")
                            .label(tr!("validator.fix.fix_all"))
                            .outline()
                            .xsmall()
                            .on_click(cx.listener(|this, _, _window, cx| {
                                cx.stop_propagation();
                                this.fix_all_findings(cx);
                            }))
                    }),
            )
            .child(
                Button::new("validation-close")
                    .icon(IconName::Close)
                    .ghost()
                    .xsmall()
                    .tooltip(tr!("dialog.close"))
                    .on_click(cx.listener(|this, _, _window, cx| {
                        cx.stop_propagation();
                        this.close_validation(cx);
                    })),
            );

        // Collapsed, only the header (with the counts) is drawn, so the
        // rows are not built.
        let body = if !open {
            div().into_any_element()
        } else if !report.checked_changes {
            note_row(tr!("validator.nothing_pending"), cx).into_any_element()
        } else if report.is_empty() {
            note_row(tr!("validator.none"), cx).into_any_element()
        } else {
            let rows = findings_rows(
                report,
                "validation-row",
                self.highlighted_finding(),
                &panel.collapsed,
                cx,
                |this: &mut MapViewer, index, cx| {
                    this.select_finding(index, cx);
                },
                |this: &mut MapViewer, index, cx| this.fix_finding(index, cx),
                |this: &mut MapViewer, key: &str, cx| {
                    if let Some(panel) = this.validation.as_mut() {
                        if !panel.collapsed.remove(key) {
                            panel.collapsed.insert(key.to_string());
                        }
                    }
                    cx.notify();
                },
            );
            div()
                .id("validation-list")
                .flex_shrink(1.)
                .min_h(px(0.))
                .max_h(px(list_max_height))
                .overflow_y_scroll()
                .child(rows)
                .into_any_element()
        };

        // Under the Selection zone and above History: the one zone besides
        // History that gives up height (down to its header) in a short window,
        // its list scrolling inside whatever is left.
        Some(
            self.collapsible_section_with(
                tr!("validator.title"),
                SidePanelSection::Validation,
                open,
                Some(trailing.into_any_element()),
                div()
                    .flex()
                    .flex_col()
                    .min_h(px(0.))
                    .child(body)
                    .into_any_element(),
                cx,
            )
            .flex_shrink(1.)
            .min_h(px(32.))
            .overflow_hidden()
            .border_t_1()
            .border_color(theme.border),
        )
    }
}
