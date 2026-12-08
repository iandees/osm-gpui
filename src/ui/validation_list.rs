//! The list of validator findings shown in the side panel's Validation
//! section: errors first, then warnings, each a compact row with a severity
//! marker, the message and, muted below it, the objects it concerns. Clicking
//! a row selects those objects. The list renders at most [`MAX_ROWS`] rows.

use gpui::{div, prelude::*, px, Context, SharedString};
use gpui_component::{
    button::Button, h_flex, label::Label, tooltip::Tooltip, v_flex, ActiveTheme as _, Icon,
    IconName, Sizable as _,
};

use crate::selection::FeatureRef;
use crate::ui::style::{interactive_row, muted_text_size, PANEL_ROW_HEIGHT};
use crate::validator::{Entry, Report, Severity};
use crate::{tr, tr_count};

/// The most rows drawn; the rest are summarised as "and N more".
pub const MAX_ROWS: usize = 200;

/// What identifies a finding across re-runs of the validator: its check, its objects and
/// `Finding::origin` (`0` for built-in checks). Not the message or row position, which change as
/// objects are edited and problems fixed.
pub type FindingKey = (&'static str, Vec<FeatureRef>, u64);

/// The objects of `entry` as references into its layer.
pub fn feature_refs(entry: &Entry) -> Vec<FeatureRef> {
    entry
        .finding
        .features
        .iter()
        .map(|&(kind, id)| FeatureRef {
            layer_id: entry.layer,
            kind,
            id,
        })
        .collect()
}

/// The identity of `entry`, see [`FindingKey`].
pub fn finding_key(entry: &Entry) -> FindingKey {
    (
        entry.finding.check.id(),
        feature_refs(entry),
        entry.finding.origin,
    )
}

/// The position of the finding with identity `key` in `report`, if it is
/// still there.
pub fn position_of(report: &Report, key: &FindingKey) -> Option<usize> {
    report.entries.iter().position(|e| finding_key(e) == *key)
}

/// "2 errors, 3 warnings" (either part is left out when it is zero), or
/// "No problems found." when there is nothing.
pub fn summary_text(report: &Report) -> SharedString {
    match (report.errors(), report.warnings()) {
        (0, 0) => tr!("validator.none"),
        (e, 0) => tr_count!("validator.errors", e),
        (0, w) => tr_count!("validator.warnings", w),
        (e, w) => tr!(
            "validator.summary_both",
            errors = tr_count!("validator.errors", e),
            warnings = tr_count!("validator.warnings", w)
        ),
    }
}

/// How many rows are drawn for `total` findings, and how many are left out.
pub fn rows_shown(total: usize) -> (usize, usize) {
    let shown = total.min(MAX_ROWS);
    (shown, total - shown)
}

/// Findings that share a rule and message, drawn under one header.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    /// Identifies the group across re-runs (for its collapsed state).
    pub key: String,
    pub severity: Severity,
    pub message: String,
    /// Indices into `Report::entries`.
    pub indices: Vec<usize>,
}

/// The findings of `report` grouped by check and message, in order of first
/// appearance (so errors come before warnings, as in the report).
pub fn group_findings(report: &Report) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    for (index, entry) in report.entries.iter().enumerate() {
        let key = format!("{}|{}", entry.finding.check.id(), entry.finding.message);
        match groups.iter_mut().find(|g| g.key == key) {
            Some(g) => g.indices.push(index),
            None => groups.push(Group {
                key,
                severity: entry.finding.severity,
                message: entry.finding.message.clone(),
                indices: vec![index],
            }),
        }
    }
    groups
}

/// The findings in `report` grouped by rule, as a column: a collapsible header
/// per group (message and count), then one line of objects per finding.
/// `highlighted` is the index of the row to mark as the current one.
/// `collapsed` holds the keys of the groups whose rows are hidden.
/// `on_select(view, index, cx)` is called when row `index` (into
/// `report.entries`) is clicked, `on_fix` when the Fix button of a row that
/// has a fix is, and `on_toggle(view, key, cx)` when a header is.
#[allow(clippy::too_many_arguments)]
pub fn findings_rows<V: 'static>(
    report: &Report,
    id: &'static str,
    highlighted: Option<usize>,
    collapsed: &std::collections::HashSet<String>,
    cx: &mut Context<V>,
    on_select: fn(&mut V, usize, &mut Context<V>),
    on_fix: fn(&mut V, usize, &mut Context<V>),
    on_toggle: fn(&mut V, &str, &mut Context<V>),
) -> gpui::Div {
    let theme = cx.theme().clone();
    let mut budget = MAX_ROWS;
    let mut hidden = 0usize;
    let mut list = v_flex().gap_px();
    for (group_index, group) in group_findings(report).into_iter().enumerate() {
        // The shape differs as well as the colour: a cross in a circle for
        // an error, a triangle for a warning.
        let (icon, color) = match group.severity {
            Severity::Error => (IconName::CircleX, theme.danger),
            Severity::Warning => (IconName::TriangleAlert, theme.warning),
        };
        let is_collapsed = collapsed.contains(&group.key);
        let key = group.key.clone();
        let header = interactive_row((id, 2_000_000 + group_index), false, cx)
            .h_auto()
            .min_h(px(PANEL_ROW_HEIGHT))
            .items_center()
            .py_1()
            .gap_1()
            // A tinted band, so headers stand apart from the finding rows.
            // (lighter than the section header above, so they don't clash).
            .bg(theme.secondary.opacity(0.5))
            .when(group_index > 0, |h| h.mt_1())
            // Full-width bands, square-cornered.
            .rounded_none()
            .child(
                Icon::new(if is_collapsed {
                    IconName::ChevronRight
                } else {
                    IconName::ChevronDown
                })
                .xsmall()
                .flex_shrink_0()
                .text_color(theme.muted_foreground),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .child(Icon::new(icon).xsmall().text_color(color)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .line_clamp(2)
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .child(group.message.clone()),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .min_w(px(24.0))
                    .text_right()
                    .text_size(muted_text_size())
                    .text_color(theme.muted_foreground)
                    .child(group.indices.len().to_string()),
            )
            .on_click(cx.listener(move |this, _, _window, cx| on_toggle(this, &key, cx)));
        list = list.child(header);
        if is_collapsed {
            continue;
        }
        for &index in &group.indices {
            if budget == 0 {
                hidden += 1;
                continue;
            }
            budget -= 1;
            let entry = &report.entries[index];
            let full: SharedString = format!("{}\n{}", entry.finding.message, entry.label).into();
            let fix_button = entry.finding.fix.as_ref().map(|fix| {
                Button::new((id, index + 1_000_000))
                    .label(tr!("validator.fix.button"))
                    .outline()
                    .xsmall()
                    .tooltip(fix.label.clone())
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        cx.stop_propagation();
                        on_fix(this, index, cx);
                    }))
            });
            let row = interactive_row((id, index), highlighted == Some(index), cx)
                .h_auto()
                .min_h(px(PANEL_ROW_HEIGHT))
                .items_center()
                .rounded_none()
                .py_1()
                // Indented under the header's message, plain regular text.
                .pl_9()
                .pr_2()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(muted_text_size())
                        .text_color(theme.muted_foreground)
                        .child(entry.label.clone()),
                )
                .children(fix_button.map(|b| div().flex_shrink_0().child(b)))
                .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
                .on_click(cx.listener(move |this, _, _window, cx| on_select(this, index, cx)));
            list = list.child(row);
        }
    }
    if hidden > 0 {
        list = list.child(
            div().px_2().child(
                Label::new(tr_count!("validator.more", hidden))
                    .text_size(muted_text_size())
                    .text_color(theme.muted_foreground),
            ),
        );
    }
    list
}

/// A one-line note in the panel's style (the "no problems" message).
pub fn note_row<V: 'static>(text: SharedString, cx: &mut Context<V>) -> gpui::Div {
    h_flex().px_2().py_1().child(
        Label::new(text)
            .text_size(muted_text_size())
            .text_color(cx.theme().muted_foreground),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layers::LayerId;
    use crate::selection::FeatureKind;
    use crate::validator::{Check, Finding};

    fn report(errors: usize, warnings: usize) -> Report {
        let mut report = Report::default();
        let mut push = |check: Check, id: i64| {
            report.entries.push(Entry {
                layer: LayerId(3),
                finding: Finding {
                    severity: check.severity(),
                    check,
                    message: "m".into(),
                    features: vec![(FeatureKind::Way, id), (FeatureKind::Node, 6)],
                    fix: None,
                    origin: 0,
                },
                label: "l".into(),
            })
        };
        for i in 0..errors {
            push(Check::WayTooShort, 5 + i as i64);
        }
        for i in 0..warnings {
            push(Check::UntaggedWay, 50 + i as i64);
        }
        report
    }

    #[test]
    fn summary_names_each_nonzero_count() {
        assert_eq!(summary_text(&report(0, 0)), "No problems found.");
        assert_eq!(summary_text(&report(1, 0)), "1 error");
        assert_eq!(summary_text(&report(2, 0)), "2 errors");
        assert_eq!(summary_text(&report(0, 1)), "1 warning");
        assert_eq!(summary_text(&report(0, 4)), "4 warnings");
        assert_eq!(summary_text(&report(2, 1)), "2 errors, 1 warning");
    }

    #[test]
    fn findings_group_by_rule_in_report_order() {
        let groups = group_findings(&report(2, 3));
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].severity, Severity::Error);
        assert_eq!(groups[0].indices, vec![0, 1]);
        assert_eq!(groups[1].severity, Severity::Warning);
        assert_eq!(groups[1].indices, vec![2, 3, 4]);
        assert!(group_findings(&Report::default()).is_empty());
    }

    #[test]
    fn long_lists_are_cut_at_the_row_cap() {
        assert_eq!(rows_shown(0), (0, 0));
        assert_eq!(rows_shown(MAX_ROWS), (MAX_ROWS, 0));
        assert_eq!(rows_shown(MAX_ROWS + 7), (MAX_ROWS, 7));
        assert_eq!(tr_count!("validator.more", 7), "…and 7 more not shown");
    }

    #[test]
    fn a_finding_maps_to_feature_refs_in_its_layer() {
        let r = report(1, 0);
        let refs = feature_refs(&r.entries[0]);
        assert_eq!(refs.len(), 2);
        assert!(refs.iter().all(|f| f.layer_id == LayerId(3)));
        assert_eq!((refs[0].kind, refs[0].id), (FeatureKind::Way, 5));
        assert_eq!((refs[1].kind, refs[1].id), (FeatureKind::Node, 6));
    }

    #[test]
    fn a_finding_is_found_again_by_check_and_features_after_others_go() {
        let before = report(2, 2);
        let key = finding_key(&before.entries[3]);
        assert_eq!(key.0, "untagged_way");
        assert_eq!(position_of(&before, &key), Some(3));
        // Both errors are fixed: the row moves up but is still the same one.
        let after = report(0, 2);
        assert_eq!(position_of(&after, &key), Some(1));
        // Fixing the finding itself removes it.
        let gone = report(2, 1);
        assert_eq!(position_of(&gone, &key), None);
    }
}
