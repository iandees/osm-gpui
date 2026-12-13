//! Line-oriented DSL parser for the screenshot script format.

use super::op::*;
use crate::edit_mode::EditMode;
use std::time::Duration;

#[derive(Debug)]
pub struct ParseError {
    pub line_no: usize,
    pub message: String,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line_no, self.message)
    }
}

impl std::error::Error for ParseError {}

/// Every op word the parser accepts, in the order of `parse_line`'s `match`
/// followed by `note_ops`. `script::keywords_tests` checks it against the
/// parser source and against `docs/osmscript.md`.
pub const KEYWORDS: &[&str] = &[
    "window",
    "viewport",
    "wait_idle",
    "wait",
    "drag",
    "click",
    "scroll",
    "hover",
    "drag_begin",
    "drag_move",
    "drag_end",
    "mod_down",
    "mod_up",
    "assert_snap",
    "assert_way_nodes",
    "assert_node_shared",
    "key",
    "capture",
    "action",
    "log",
    "frame_stats",
    "load_osm",
    "load_file",
    "assert_layer",
    "assert_selected_at",
    "assert_mode",
    "assert_selected",
    "type",
    "set_tag",
    "remove_tag",
    "upload_confirm",
    "upload_cancel",
    "confirm_delete_layer",
    "cancel_delete_layer",
    "set_comment",
    "open_upload_dialog_preview",
    "toggle_recent_comments",
    "set_source",
    "press_source_chip",
    "add_recent_comment",
    "set_review_requested",
    "clear_imagery_used",
    "pick_recent_comment",
    "assert_changeset_tag",
    "assert_no_changeset_tag",
    "resolve_conflict",
    "wait_transfer",
    "capture_while_transferring",
    "assert_pending",
    "assert_status_contains",
    "assert_imagery_offset",
    "assert_zoom",
    "assert_camera",
    "assert_adjusting_offset",
    "assert_selected_count",
    "assert_layer_count",
    "assert_find_preview",
    "assert_dialog",
    "assert_selection",
    "assert_validation",
    "show_finding",
    "panel",
    "assert_panel",
    "assert_validation_panel",
    "assert_native_appearance",
    "export_layer",
    "autosave_now",
    "assert_autosave_exists",
    "restore_autosave",
    "discard_autosave",
    "crash",
    "show_history",
    "load_history_file",
    "assert_history_versions",
    "sign_in",
    "wait_signed_in",
    "assert_signed_in",
    "assert_server",
    "pause",
    "show_notes",
    "load_notes_file",
    "open_note",
    "note_comment",
    "note_close",
    "note_reopen",
    "new_note",
    "assert_notes",
    "assert_note_status",
    "assert_note_comments",
];

pub fn parse(source: &str) -> Result<Vec<Step>, ParseError> {
    let mut steps = Vec::new();
    for (i, raw) in source.lines().enumerate() {
        let line_no = i + 1;
        let line = strip_comment(raw).trim().replace("\\#", "#");
        if line.is_empty() {
            continue;
        }
        let op = parse_line(line_no, &line)?;
        steps.push(Step { line_no, op });
    }
    Ok(steps)
}

/// The part of `s` before a `#` comment. A `\#` is a literal `#` (needed for
/// hashtags in `set_comment`) and is unescaped by the caller.
fn strip_comment(s: &str) -> &str {
    let mut prev = None;
    for (i, c) in s.char_indices() {
        if c == '#' && prev != Some('\\') {
            return &s[..i];
        }
        prev = Some(c);
    }
    s
}

fn err(line_no: usize, msg: impl Into<String>) -> ParseError {
    ParseError {
        line_no,
        message: msg.into(),
    }
}

fn parse_line(line_no: usize, line: &str) -> Result<Op, ParseError> {
    let mut tokens = line.split_whitespace();
    let head = tokens
        .next()
        .ok_or_else(|| err(line_no, "empty line reached parser"))?;
    let rest: Vec<&str> = tokens.collect();
    match head {
        "window" => parse_window(line_no, &rest),
        "viewport" => parse_viewport(line_no, &rest),
        "wait_idle" => parse_wait_idle(line_no, &rest),
        "wait" => parse_wait(line_no, &rest),
        "drag" => parse_drag(line_no, &rest),
        "click" => parse_click(line_no, &rest),
        "scroll" => parse_scroll(line_no, &rest),
        "hover" => parse_pointer(line_no, "hover", PointerKind::Hover, true, &rest),
        "drag_begin" => parse_pointer(line_no, "drag_begin", PointerKind::Press, true, &rest),
        "drag_move" => parse_pointer(line_no, "drag_move", PointerKind::HeldMove, true, &rest),
        "drag_end" => parse_pointer(line_no, "drag_end", PointerKind::Release, false, &rest),
        "mod_down" => parse_modifiers(line_no, "mod_down", true, &rest),
        "mod_up" => parse_modifiers(line_no, "mod_up", false, &rest),
        "assert_snap" => parse_assert_snap(line_no, &rest),
        "assert_way_nodes" => match rest.as_slice() {
            [way, nodes @ ..] if !nodes.is_empty() => Ok(Op::AssertWayNodes {
                way: parse_id(line_no, "assert_way_nodes", way)?,
                nodes: parse_ids(line_no, "assert_way_nodes", nodes)?,
            }),
            _ => Err(err(line_no, "assert_way_nodes: want WAY NODE...")),
        },
        "assert_node_shared" => match rest.as_slice() {
            [node, ways @ ..] => Ok(Op::AssertNodeShared {
                node: parse_id(line_no, "assert_node_shared", node)?,
                ways: parse_ids(line_no, "assert_node_shared", ways)?,
            }),
            _ => Err(err(line_no, "assert_node_shared: want NODE [WAY...]")),
        },
        "key" => parse_key(line_no, &rest),
        "capture" => parse_capture(line_no, &rest),
        "action" => match rest.as_slice() {
            [name] => Ok(Op::Action {
                name: name.to_string(),
            }),
            // `action AddImageryLayer {"id":"EsriWorldImagery"}`: the rest of
            // the line is the action's JSON data, kept in `name` for the
            // harness to split off.
            [name, data @ ..] if data.join(" ").trim_start().starts_with('{') => Ok(Op::Action {
                name: format!("{} {}", name, data.join(" ")),
            }),
            _ => Err(err(
                line_no,
                "action: want ACTION_NAME like UploadToOsm or layers::DeleteLayer, optionally followed by JSON data",
            )),
        },
        "log" => Ok(Op::Log {
            message: rest.join(" "),
        }),
        "frame_stats" => Ok(Op::FrameStats {
            label: rest.join("_"),
        }),
        "load_osm" => parse_load_osm(line_no, &rest),
        "load_file" => match rest.as_slice() {
            [path] => Ok(Op::LoadFile {
                path: path.to_string(),
            }),
            _ => Err(err(line_no, "load_file: want PATH")),
        },
        "assert_layer" => parse_assert_layer(line_no, line, &rest),
        "assert_selected_at" => parse_assert_selected_at(line_no, &rest),
        "assert_mode" => parse_assert_mode(line_no, &rest),
        "assert_selected" => parse_assert_selected(line_no, &rest),
        "type" => {
            let text = text_after(line, head, 0);
            if text.is_empty() {
                return Err(err(line_no, "type: want TEXT"));
            }
            Ok(Op::Type {
                text: text.to_string(),
            })
        }
        "set_tag" => {
            let key = rest.first().copied().unwrap_or("");
            let value = text_after(line, head, 1);
            if key.is_empty() || value.is_empty() {
                return Err(err(line_no, "set_tag: want KEY VALUE"));
            }
            Ok(Op::SetTag {
                key: key.to_string(),
                value: value.to_string(),
            })
        }
        "remove_tag" => match rest.as_slice() {
            [key] => Ok(Op::RemoveTag {
                key: key.to_string(),
            }),
            _ => Err(err(line_no, "remove_tag: want KEY")),
        },
        "upload_confirm" => no_args(line_no, "upload_confirm", &rest, Op::UploadConfirm),
        "upload_cancel" => no_args(line_no, "upload_cancel", &rest, Op::UploadCancel),
        "confirm_delete_layer" => no_args(
            line_no,
            "confirm_delete_layer",
            &rest,
            Op::ConfirmDeleteLayer,
        ),
        "cancel_delete_layer" => {
            no_args(line_no, "cancel_delete_layer", &rest, Op::CancelDeleteLayer)
        }
        "set_comment" => {
            let text = text_after(line, head, 0);
            if text.is_empty() {
                return Err(err(line_no, "set_comment: want TEXT"));
            }
            Ok(Op::SetComment {
                text: text.to_string(),
            })
        }
        "open_upload_dialog_preview" => no_args(
            line_no,
            "open_upload_dialog_preview",
            &rest,
            Op::UploadDialog(UploadDialogCmd::OpenPreview),
        ),
        "toggle_recent_comments" => no_args(
            line_no,
            "toggle_recent_comments",
            &rest,
            Op::UploadDialog(UploadDialogCmd::ToggleRecentComments),
        ),
        "set_source" | "press_source_chip" | "add_recent_comment" => {
            let text = text_after(line, head, 0);
            if text.is_empty() && head != "set_source" {
                return Err(err(line_no, format!("{head}: want TEXT")));
            }
            let text = text.to_string();
            Ok(Op::UploadDialog(match head {
                "set_source" => UploadDialogCmd::SetSource(text),
                "press_source_chip" => UploadDialogCmd::PressSourceChip(text),
                _ => UploadDialogCmd::AddRecentComment(text),
            }))
        }
        "set_review_requested" | "clear_imagery_used" => {
            let on = match rest.as_slice() {
                ["on"] => true,
                ["off"] => false,
                _ => return Err(err(line_no, format!("{head}: want on|off"))),
            };
            Ok(Op::UploadDialog(if head == "set_review_requested" {
                UploadDialogCmd::SetReviewRequested(on)
            } else {
                UploadDialogCmd::SetImageryCleared(on)
            }))
        }
        "pick_recent_comment" => match rest.as_slice() {
            [n] => Ok(Op::UploadDialog(UploadDialogCmd::PickRecentComment(
                n.parse::<usize>().map_err(|e| {
                    err(
                        line_no,
                        format!("pick_recent_comment: bad index '{n}': {e}"),
                    )
                })?,
            ))),
            _ => Err(err(line_no, "pick_recent_comment: want INDEX")),
        },
        "assert_changeset_tag" => {
            let key = rest.first().copied().unwrap_or("");
            let value = text_after(line, head, 1);
            if key.is_empty() || value.is_empty() {
                return Err(err(line_no, "assert_changeset_tag: want KEY VALUE"));
            }
            Ok(Op::AssertChangesetTag {
                key: key.to_string(),
                value: Some(value.to_string()),
            })
        }
        "assert_no_changeset_tag" => match rest.as_slice() {
            [key] => Ok(Op::AssertChangesetTag {
                key: key.to_string(),
                value: None,
            }),
            _ => Err(err(line_no, "assert_no_changeset_tag: want KEY")),
        },
        "resolve_conflict" => parse_resolve_conflict(line_no, &rest),
        "wait_transfer" => Ok(Op::WaitTransfer {
            timeout: optional_duration(line_no, "wait_transfer", &rest, Duration::from_secs(120))?,
        }),
        "capture_while_transferring" => parse_capture_while_transferring(line_no, &rest),
        "assert_pending" => match rest.as_slice() {
            [n] => Ok(Op::AssertPending {
                count: n.parse::<usize>().map_err(|e| {
                    err(line_no, format!("assert_pending: bad count '{}': {}", n, e))
                })?,
            }),
            _ => Err(err(line_no, "assert_pending: want COUNT")),
        },
        "assert_status_contains" => {
            let text = text_after(line, head, 0);
            if text.is_empty() {
                return Err(err(line_no, "assert_status_contains: want TEXT"));
            }
            Ok(Op::AssertStatusContains {
                text: text.to_string(),
            })
        }
        "assert_imagery_offset" => parse_assert_imagery_offset(line_no, &rest),
        "assert_zoom" => parse_assert_zoom(line_no, &rest),
        "assert_camera" => parse_assert_camera(line_no, &rest),
        "assert_adjusting_offset" => match rest.as_slice() {
            ["on"] => Ok(Op::AssertAdjustingOffset { on: true }),
            ["off"] => Ok(Op::AssertAdjustingOffset { on: false }),
            _ => Err(err(line_no, "assert_adjusting_offset: want on|off")),
        },
        "assert_selected_count" => match rest.as_slice() {
            [n] => Ok(Op::AssertSelectedCount {
                count: n.parse::<usize>().map_err(|e| {
                    err(
                        line_no,
                        format!("assert_selected_count: bad count '{}': {}", n, e),
                    )
                })?,
            }),
            _ => Err(err(line_no, "assert_selected_count: want COUNT")),
        },
        "assert_layer_count" => match rest.as_slice() {
            [n] => Ok(Op::AssertLayerCount {
                count: n.parse().map_err(|e| {
                    err(
                        line_no,
                        format!("assert_layer_count: bad count '{}': {}", n, e),
                    )
                })?,
            }),
            _ => Err(err(line_no, "assert_layer_count: want COUNT")),
        },
        "assert_find_preview" => {
            let text = text_after(line, head, 0);
            if text.is_empty() {
                return Err(err(line_no, "assert_find_preview: want TEXT"));
            }
            Ok(Op::AssertFindPreview {
                text: text.to_string(),
            })
        }
        "assert_dialog" => parse_assert_dialog(line_no, &rest),
        "assert_selection" => parse_assert_selection(line_no, &rest),
        "assert_validation" => parse_assert_validation(line_no, &rest),
        "show_finding" => parse_show_finding(line_no, &rest),
        "panel" => parse_panel(line_no, &rest),
        "assert_panel" => parse_assert_panel(line_no, &rest),
        "assert_validation_panel" => parse_assert_validation_panel(line_no, &rest),
        "assert_native_appearance" => {
            let expect = match rest.as_slice() {
                ["system"] => NativeAppearanceWant::System,
                ["light"] => NativeAppearanceWant::Light,
                ["dark"] => NativeAppearanceWant::Dark,
                _ => {
                    return Err(err(
                        line_no,
                        "assert_native_appearance: want system|light|dark",
                    ))
                }
            };
            Ok(Op::AssertNativeAppearance { expect })
        }
        "export_layer" => match rest.as_slice() {
            [path] => Ok(Op::ExportLayer {
                path: path.to_string(),
            }),
            _ => Err(err(line_no, "export_layer: want PATH")),
        },
        "autosave_now" => no_args(line_no, "autosave_now", &rest, Op::AutosaveNow),
        "assert_autosave_exists" => match rest.as_slice() {
            [] => Ok(Op::AssertAutosaveExists { count: None }),
            [n] => Ok(Op::AssertAutosaveExists {
                count: Some(n.parse::<usize>().map_err(|e| {
                    err(
                        line_no,
                        format!("assert_autosave_exists: bad count '{}': {}", n, e),
                    )
                })?),
            }),
            _ => Err(err(line_no, "assert_autosave_exists: want [COUNT]")),
        },
        "restore_autosave" => no_args(line_no, "restore_autosave", &rest, Op::RestoreAutosave),
        "discard_autosave" => no_args(line_no, "discard_autosave", &rest, Op::DiscardAutosave),
        "crash" => no_args(line_no, "crash", &rest, Op::Crash),
        "show_history" => no_args(line_no, "show_history", &rest, Op::ShowHistory),
        "load_history_file" => match rest.as_slice() {
            [path] => Ok(Op::LoadHistoryFile {
                path: path.to_string(),
            }),
            _ => Err(err(line_no, "load_history_file: want PATH")),
        },
        "assert_history_versions" => match rest.as_slice() {
            [n] => Ok(Op::AssertHistoryVersions {
                count: n.parse::<usize>().map_err(|e| {
                    err(
                        line_no,
                        format!("assert_history_versions: bad count '{}': {}", n, e),
                    )
                })?,
            }),
            _ => Err(err(line_no, "assert_history_versions: want COUNT")),
        },
        "sign_in" => no_args(line_no, "sign_in", &rest, Op::SignIn),
        "wait_signed_in" => Ok(Op::WaitSignedIn {
            timeout: optional_duration(line_no, "wait_signed_in", &rest, Duration::from_secs(200))?,
        }),
        "assert_signed_in" => no_args(line_no, "assert_signed_in", &rest, Op::AssertSignedIn),
        "assert_server" => match rest.as_slice() {
            ["dev"] => Ok(Op::AssertServerDev),
            _ => Err(err(line_no, "assert_server: want dev")),
        },
        "pause" => {
            // `pause [DURATION] MESSAGE`: a leading `2s` / `500ms` is the wait.
            let mut duration = Duration::from_secs(2);
            let mut skip = 0;
            if let Some(first) = rest.first() {
                if let Ok(d) = parse_duration(line_no, first) {
                    duration = d;
                    skip = 1;
                }
            }
            let message = text_after(line, head, skip);
            if message.is_empty() {
                return Err(err(line_no, "pause: want [DURATION] MESSAGE"));
            }
            Ok(Op::Pause {
                duration,
                message: message.to_string(),
            })
        }
        other => super::note_ops::parse_note_op(line_no, other, line, &rest)
            .unwrap_or_else(|| Err(err(line_no, format!("unknown op '{}'", other)))),
    }
}

/// The rest of `line` after its first token and `skip` more whitespace-separated
/// tokens, with inner spacing kept as written. Empty if there is nothing left.
fn text_after<'a>(line: &'a str, head: &str, skip: usize) -> &'a str {
    let mut rest = line[head.len()..].trim_start();
    for _ in 0..skip {
        rest = match rest.split_once(char::is_whitespace) {
            Some((_, tail)) => tail.trim_start(),
            None => "",
        };
    }
    rest.trim_end()
}

fn no_args(line_no: usize, name: &str, rest: &[&str], op: Op) -> Result<Op, ParseError> {
    if rest.is_empty() {
        Ok(op)
    } else {
        Err(err(line_no, format!("{}: takes no arguments", name)))
    }
}

fn optional_duration(
    line_no: usize,
    name: &str,
    rest: &[&str],
    default: Duration,
) -> Result<Duration, ParseError> {
    match rest {
        [] => Ok(default),
        [d] => parse_duration(line_no, d),
        _ => Err(err(line_no, format!("{}: at most one TIMEOUT arg", name))),
    }
}

fn parse_resolve_conflict(line_no: usize, rest: &[&str]) -> Result<Op, ParseError> {
    let choice = match rest {
        ["keep_mine"] => ConflictChoice::KeepMine,
        ["use_theirs"] => ConflictChoice::UseTheirs,
        ["drop_mine"] => ConflictChoice::DropMine,
        ["show"] => ConflictChoice::Show,
        _ => {
            return Err(err(
                line_no,
                "resolve_conflict: want keep_mine|use_theirs|drop_mine|show",
            ))
        }
    };
    Ok(Op::ResolveConflict { choice })
}

fn parse_capture_while_transferring(line_no: usize, rest: &[&str]) -> Result<Op, ParseError> {
    let Some((prefix, opts)) = rest.split_first() else {
        return Err(err(
            line_no,
            "capture_while_transferring: want PREFIX [every=DUR] [timeout=DUR]",
        ));
    };
    let mut every = Duration::from_millis(700);
    let mut timeout = Duration::from_secs(120);
    for kv in opts {
        let (k, v) = kv.split_once('=').ok_or_else(|| {
            err(
                line_no,
                format!("capture_while_transferring: bad kv '{}'", kv),
            )
        })?;
        match k {
            "every" => every = parse_duration(line_no, v)?,
            "timeout" => timeout = parse_duration(line_no, v)?,
            _ => {
                return Err(err(
                    line_no,
                    format!("capture_while_transferring: unknown key '{}'", k),
                ))
            }
        }
    }
    Ok(Op::CaptureWhileTransferring {
        prefix: prefix.to_string(),
        every,
        timeout,
    })
}

fn parse_feature_kind_word(word: &str) -> Option<FeatureKind> {
    match word {
        "node" => Some(FeatureKind::Node),
        "way" => Some(FeatureKind::Way),
        "relation" => Some(FeatureKind::Relation),
        _ => None,
    }
}

/// `assert_validation errors=N warnings=M CHECK_ID=COUNT ...`: at least one
/// pair; `CHECK_ID` is a validator check id such as `crossing_ways`.
fn parse_assert_validation(line_no: usize, rest: &[&str]) -> Result<Op, ParseError> {
    let usage = "assert_validation: want errors=N and/or warnings=N and/or CHECK_ID=COUNT";
    if rest.is_empty() {
        return Err(err(line_no, usage));
    }
    let mut errors = None;
    let mut warnings = None;
    let mut checks = Vec::new();
    for pair in rest {
        let Some((key, value)) = pair.split_once('=') else {
            return Err(err(line_no, usage));
        };
        let count = value.parse::<usize>().map_err(|e| {
            err(
                line_no,
                format!("assert_validation: bad count '{}': {}", value, e),
            )
        })?;
        match key {
            "errors" => errors = Some(count),
            "warnings" => warnings = Some(count),
            id if crate::validator::Check::from_id(id).is_some() => {
                checks.push((id.to_string(), count))
            }
            other => {
                return Err(err(
                    line_no,
                    format!("assert_validation: unknown check '{}'", other),
                ))
            }
        }
    }
    Ok(Op::AssertValidation {
        errors,
        warnings,
        checks,
    })
}

/// `show_finding N` (0 is the first row) or `show_finding CHECK_ID`.
fn parse_show_finding(line_no: usize, rest: &[&str]) -> Result<Op, ParseError> {
    let target = match rest {
        [word] => match word.parse::<usize>() {
            Ok(n) => FindingTarget::Index(n),
            Err(_) if crate::validator::Check::from_id(word).is_some() => {
                FindingTarget::Check(word.to_string())
            }
            Err(_) => {
                return Err(err(
                    line_no,
                    format!(
                        "show_finding: '{}' is neither a row number nor a check id",
                        word
                    ),
                ))
            }
        },
        _ => return Err(err(line_no, "show_finding: want ROW or CHECK_ID")),
    };
    Ok(Op::ShowFinding { target })
}

fn panel_section(line_no: usize, name: &str) -> Result<crate::script::PanelSection, ParseError> {
    match name {
        "validation" => Ok(crate::script::PanelSection::Validation),
        "history" => Ok(crate::script::PanelSection::History),
        _ => Err(err(
            line_no,
            format!("'{name}' is not a panel section (validation or history)"),
        )),
    }
}

/// `panel validation|history expand|collapse`.
fn parse_panel(line_no: usize, rest: &[&str]) -> Result<Op, ParseError> {
    match rest {
        [section, "expand"] => Ok(Op::SetPanelOpen {
            section: panel_section(line_no, section)?,
            open: true,
        }),
        [section, "collapse"] => Ok(Op::SetPanelOpen {
            section: panel_section(line_no, section)?,
            open: false,
        }),
        _ => Err(err(
            line_no,
            "panel: want validation|history expand|collapse",
        )),
    }
}

/// `assert_panel validation|history expanded|collapsed`.
fn parse_assert_panel(line_no: usize, rest: &[&str]) -> Result<Op, ParseError> {
    match rest {
        [section, "expanded"] => Ok(Op::AssertPanelOpen {
            section: panel_section(line_no, section)?,
            open: true,
        }),
        [section, "collapsed"] => Ok(Op::AssertPanelOpen {
            section: panel_section(line_no, section)?,
            open: false,
        }),
        _ => Err(err(
            line_no,
            "assert_panel: want validation|history expanded|collapsed",
        )),
    }
}

/// `assert_validation_panel shown|hidden`.
fn parse_assert_validation_panel(line_no: usize, rest: &[&str]) -> Result<Op, ParseError> {
    match rest {
        ["shown"] => Ok(Op::AssertValidationPanel { shown: true }),
        ["hidden"] => Ok(Op::AssertValidationPanel { shown: false }),
        _ => Err(err(
            line_no,
            "assert_validation_panel: want shown or hidden",
        )),
    }
}

fn parse_assert_dialog(line_no: usize, rest: &[&str]) -> Result<Op, ParseError> {
    let usage = "assert_dialog: want none|editing|in_flight|failed|sign_in|notice|delete_layer|restore|find|history|conflict [KIND] [node|way|relation]";
    let Some((head, tail)) = rest.split_first() else {
        return Err(err(line_no, usage));
    };
    let expect = match (*head, tail) {
        ("none", []) => DialogExpect::None,
        ("editing", []) => DialogExpect::Editing,
        ("in_flight", []) => DialogExpect::InFlight,
        ("failed", []) => DialogExpect::Failed,
        ("sign_in", []) => DialogExpect::SignIn,
        ("notice", []) => DialogExpect::Notice,
        ("delete_layer", []) => DialogExpect::DeleteLayer,
        ("restore", []) => DialogExpect::Restore,
        ("find", []) => DialogExpect::Find,
        ("history", []) => DialogExpect::History,
        ("conflict", words) => {
            let mut kind = None;
            let mut object = None;
            for word in words {
                if let Some(k) = parse_feature_kind_word(word) {
                    object = Some(k);
                    continue;
                }
                kind = Some(match *word {
                    "version_mismatch" => ConflictKindName::VersionMismatch,
                    "already_deleted" => ConflictKindName::AlreadyDeleted,
                    "still_in_use" => ConflictKindName::StillInUse,
                    "missing_dependency" => ConflictKindName::MissingDependency,
                    "other" => ConflictKindName::Other,
                    _ => {
                        return Err(err(
                            line_no,
                            format!("assert_dialog: unknown conflict word '{}'", word),
                        ))
                    }
                });
            }
            DialogExpect::Conflict { kind, object }
        }
        _ => return Err(err(line_no, usage)),
    };
    Ok(Op::AssertDialog { expect })
}

fn parse_assert_selection(line_no: usize, rest: &[&str]) -> Result<Op, ParseError> {
    let kind = match rest {
        ["none"] => SelectionKind::None,
        ["node"] => SelectionKind::Node,
        ["way"] => SelectionKind::Way,
        ["relation"] => SelectionKind::Relation,
        ["multiple"] => SelectionKind::Multiple,
        _ => {
            return Err(err(
                line_no,
                "assert_selection: want none|node|way|relation|multiple",
            ))
        }
    };
    Ok(Op::AssertSelection { kind })
}

/// `assert_imagery_offset EAST NORTH [tol=METRES]` (default tolerance 0.05 m).
fn parse_assert_imagery_offset(line_no: usize, rest: &[&str]) -> Result<Op, ParseError> {
    let usage = "assert_imagery_offset: want EAST NORTH [tol=METRES]";
    let (east, north, tolerance) = match rest {
        [e, n] => (e, n, None),
        [e, n, tol] => (e, n, tol.strip_prefix("tol=")),
        _ => return Err(err(line_no, usage)),
    };
    if rest.len() == 3 && tolerance.is_none() {
        return Err(err(line_no, usage));
    }
    Ok(Op::AssertImageryOffset {
        east: parse_f64(line_no, east, "assert_imagery_offset east")?,
        north: parse_f64(line_no, north, "assert_imagery_offset north")?,
        tolerance: match tolerance {
            Some(t) => parse_f64(line_no, t, "assert_imagery_offset tol")?,
            None => 0.05,
        },
    })
}

/// `assert_zoom LEVEL [tol=N]` (default tolerance 0.001 zoom levels).
fn parse_assert_zoom(line_no: usize, rest: &[&str]) -> Result<Op, ParseError> {
    let usage = "assert_zoom: want LEVEL [tol=N]";
    let (level, tolerance) = match rest {
        [l] => (l, None),
        [l, tol] => (
            l,
            Some(
                tol.strip_prefix("tol=")
                    .ok_or_else(|| err(line_no, usage))?,
            ),
        ),
        _ => return Err(err(line_no, usage)),
    };
    Ok(Op::AssertZoom {
        level: parse_f64(line_no, level, "assert_zoom level")?,
        tolerance: match tolerance {
            Some(t) => parse_f64(line_no, t, "assert_zoom tol")?,
            None => 0.001,
        },
    })
}

/// `assert_camera PITCH BEARING [tol=DEGREES]` (default tolerance 0.01°).
fn parse_assert_camera(line_no: usize, rest: &[&str]) -> Result<Op, ParseError> {
    let usage = "assert_camera: want PITCH BEARING [tol=DEGREES]";
    let (pitch, bearing, tolerance) = match rest {
        [p, b] => (p, b, None),
        [p, b, tol] => (
            p,
            b,
            Some(
                tol.strip_prefix("tol=")
                    .ok_or_else(|| err(line_no, usage))?,
            ),
        ),
        _ => return Err(err(line_no, usage)),
    };
    Ok(Op::AssertCamera {
        pitch: parse_f64(line_no, pitch, "assert_camera pitch")?,
        bearing: parse_f64(line_no, bearing, "assert_camera bearing")?,
        tolerance: match tolerance {
            Some(t) => parse_f64(line_no, t, "assert_camera tol")?,
            None => 0.01,
        },
    })
}

/// `assert_layer gpx|geojson|osm|imagery NAME` (the name is the rest of
/// the line, spaces included).
fn parse_assert_layer(line_no: usize, line: &str, rest: &[&str]) -> Result<Op, ParseError> {
    let usage = "assert_layer: want gpx|geojson|osm|imagery NAME";
    let kind = match rest.first().copied() {
        Some("gpx") => LayerKind::Gpx,
        Some("geojson") => LayerKind::GeoJson,
        Some("osm") => LayerKind::Osm,
        Some("imagery") => LayerKind::Imagery,
        _ => return Err(err(line_no, usage)),
    };
    let name = text_after(line, "assert_layer", 1);
    if name.is_empty() {
        return Err(err(line_no, usage));
    }
    Ok(Op::AssertLayer {
        kind,
        name: name.to_string(),
    })
}

/// `assert_selected_at LAT LON [tol=METRES]` (default tolerance 0.5 m).
fn parse_assert_selected_at(line_no: usize, rest: &[&str]) -> Result<Op, ParseError> {
    let usage = "assert_selected_at: want LAT LON [tol=METRES]";
    let (lat, lon, tol) = match rest {
        [lat, lon] => (lat, lon, None),
        [lat, lon, tol] => (
            lat,
            lon,
            Some(
                tol.strip_prefix("tol=")
                    .ok_or_else(|| err(line_no, usage))?,
            ),
        ),
        _ => return Err(err(line_no, usage)),
    };
    Ok(Op::AssertSelectedAt {
        lat: parse_f64(line_no, lat, "assert_selected_at lat")?,
        lon: parse_f64(line_no, lon, "assert_selected_at lon")?,
        tolerance_m: match tol {
            Some(t) => parse_f64(line_no, t, "assert_selected_at tol")?,
            None => 0.5,
        },
    })
}

fn parse_u32(line_no: usize, s: &str, field: &str) -> Result<u32, ParseError> {
    s.parse::<u32>()
        .map_err(|e| err(line_no, format!("{}: {}", field, e)))
}
fn parse_f32(line_no: usize, s: &str, field: &str) -> Result<f32, ParseError> {
    s.parse::<f32>()
        .map_err(|e| err(line_no, format!("{}: {}", field, e)))
}
fn parse_f64(line_no: usize, s: &str, field: &str) -> Result<f64, ParseError> {
    s.parse::<f64>()
        .map_err(|e| err(line_no, format!("{}: {}", field, e)))
}

fn parse_point(line_no: usize, s: &str) -> Result<Point2, ParseError> {
    let (x, y) = s
        .split_once(',')
        .ok_or_else(|| err(line_no, format!("bad point '{}': want X,Y", s)))?;
    Ok(Point2 {
        x: parse_f32(line_no, x, "point.x")?,
        y: parse_f32(line_no, y, "point.y")?,
    })
}

/// `X,Y` (window pixels), `map:X,Y` (map-area pixels) or `geo:LAT,LON`.
fn parse_where(line_no: usize, s: &str) -> Result<Where, ParseError> {
    if let Some(rest) = s.strip_prefix("geo:") {
        let (lat, lon) = rest
            .split_once(',')
            .ok_or_else(|| err(line_no, format!("bad position '{s}': want geo:LAT,LON")))?;
        return Ok(Where::Geo {
            lat: parse_f64(line_no, lat, "geo.lat")?,
            lon: parse_f64(line_no, lon, "geo.lon")?,
        });
    }
    if let Some(rest) = s.strip_prefix("map:") {
        return Ok(Where::Map(parse_point(line_no, rest)?));
    }
    Ok(Where::Window(parse_point(line_no, s)?))
}

fn parse_bool(line_no: usize, op: &str, k: &str, v: &str) -> Result<bool, ParseError> {
    match v {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(err(
            line_no,
            format!("{op}: bad {k} '{v}': want true|false"),
        )),
    }
}

/// Apply one `alt=true` / `ctrl=` / `shift=` / `cmd=` pair to `mods`; `false`
/// when `k` is not a modifier name.
fn set_mod(
    line_no: usize,
    op: &str,
    mods: &mut Mods,
    k: &str,
    v: &str,
) -> Result<bool, ParseError> {
    let slot = match k {
        "alt" => &mut mods.alt,
        "ctrl" => &mut mods.ctrl,
        "shift" => &mut mods.shift,
        "cmd" => &mut mods.cmd,
        _ => return Ok(false),
    };
    *slot = parse_bool(line_no, op, k, v)?;
    Ok(true)
}

/// `hover|drag_begin|drag_move|drag_end [POS] [alt=true] [ctrl=true]
/// [shift=true] [cmd=true]`. The position is optional only where
/// `needs_pos` is false (`drag_end` releases where the pointer is).
fn parse_pointer(
    line_no: usize,
    op: &str,
    kind: PointerKind,
    needs_pos: bool,
    rest: &[&str],
) -> Result<Op, ParseError> {
    let usage = || {
        let pos = if needs_pos { "POS" } else { "[POS]" };
        err(
            line_no,
            format!(
                "{op}: want {pos} [alt=true] [ctrl=true] [shift=true] [cmd=true] \
                 (POS: X,Y | map:X,Y | geo:LAT,LON)"
            ),
        )
    };
    let (at, kvs) = match rest.split_first() {
        Some((first, kvs)) if !first.contains('=') => (Some(parse_where(line_no, first)?), kvs),
        _ if needs_pos => return Err(usage()),
        _ => (None, rest),
    };
    let mut mods = Mods::default();
    for kv in kvs {
        let (k, v) = kv
            .split_once('=')
            .ok_or_else(|| err(line_no, format!("{op}: bad kv '{kv}'")))?;
        if !set_mod(line_no, op, &mut mods, k, v)? {
            return Err(err(line_no, format!("{op}: unknown key '{k}'")));
        }
    }
    Ok(Op::Pointer { kind, at, mods })
}

/// `mod_down|mod_up NAME...` where NAME is alt, ctrl, shift, cmd or `all`.
fn parse_modifiers(line_no: usize, op: &str, down: bool, rest: &[&str]) -> Result<Op, ParseError> {
    if rest.is_empty() {
        return Err(err(
            line_no,
            format!("{op}: want alt|ctrl|shift|cmd|all ..."),
        ));
    }
    let mut mods = Mods::default();
    for name in rest {
        match *name {
            "alt" => mods.alt = true,
            "ctrl" => mods.ctrl = true,
            "shift" => mods.shift = true,
            "cmd" => mods.cmd = true,
            "all" => {
                mods = Mods {
                    alt: true,
                    ctrl: true,
                    shift: true,
                    cmd: true,
                }
            }
            other => return Err(err(line_no, format!("{op}: unknown modifier '{other}'"))),
        }
    }
    Ok(Op::Modifiers { mods, down })
}

fn parse_id(line_no: usize, op: &str, s: &str) -> Result<i64, ParseError> {
    s.parse::<i64>()
        .map_err(|e| err(line_no, format!("{op}: bad id '{s}': {e}")))
}

fn parse_ids(line_no: usize, op: &str, items: &[&str]) -> Result<Vec<i64>, ParseError> {
    items.iter().map(|s| parse_id(line_no, op, s)).collect()
}

fn parse_assert_snap(line_no: usize, rest: &[&str]) -> Result<Op, ParseError> {
    let usage = "assert_snap: want none | node ID | way ID segment N";
    let expect = match rest {
        ["none"] => SnapExpect::None,
        ["node", id] => SnapExpect::Node(parse_id(line_no, "assert_snap", id)?),
        ["way", id, "segment", n] => SnapExpect::Way {
            way: parse_id(line_no, "assert_snap", id)?,
            segment: n
                .parse::<usize>()
                .map_err(|e| err(line_no, format!("assert_snap: bad segment '{n}': {e}")))?,
        },
        _ => return Err(err(line_no, usage)),
    };
    Ok(Op::AssertSnap { expect })
}

fn parse_duration(line_no: usize, s: &str) -> Result<Duration, ParseError> {
    if let Some(ms) = s.strip_suffix("ms") {
        let n: u64 = ms
            .parse()
            .map_err(|e| err(line_no, format!("bad ms: {}", e)))?;
        Ok(Duration::from_millis(n))
    } else if let Some(sec) = s.strip_suffix('s') {
        let n: f64 = sec
            .parse()
            .map_err(|e| err(line_no, format!("bad seconds: {}", e)))?;
        Ok(Duration::from_secs_f64(n))
    } else {
        Err(err(
            line_no,
            format!("bad duration '{}': want Nms or Ns", s),
        ))
    }
}

fn parse_window(line_no: usize, rest: &[&str]) -> Result<Op, ParseError> {
    if rest.len() != 2 {
        return Err(err(line_no, "window: want W H"));
    }
    Ok(Op::Window {
        w: parse_u32(line_no, rest[0], "window.w")?,
        h: parse_u32(line_no, rest[1], "window.h")?,
    })
}

fn parse_viewport(line_no: usize, rest: &[&str]) -> Result<Op, ParseError> {
    if rest.len() != 3 {
        return Err(err(line_no, "viewport: want LAT LON ZOOM"));
    }
    Ok(Op::Viewport {
        lat: parse_f64(line_no, rest[0], "viewport.lat")?,
        lon: parse_f64(line_no, rest[1], "viewport.lon")?,
        zoom: parse_f32(line_no, rest[2], "viewport.zoom")?,
    })
}

fn parse_wait_idle(line_no: usize, rest: &[&str]) -> Result<Op, ParseError> {
    let timeout = match rest.len() {
        0 => Duration::from_secs(10),
        1 => parse_duration(line_no, rest[0])?,
        _ => return Err(err(line_no, "wait_idle: at most one TIMEOUT arg")),
    };
    Ok(Op::WaitIdle { timeout })
}

fn parse_wait(line_no: usize, rest: &[&str]) -> Result<Op, ParseError> {
    if rest.len() != 1 {
        return Err(err(line_no, "wait: want DURATION"));
    }
    Ok(Op::Wait {
        duration: parse_duration(line_no, rest[0])?,
    })
}

fn parse_drag(line_no: usize, rest: &[&str]) -> Result<Op, ParseError> {
    if rest.len() < 2 {
        return Err(err(
            line_no,
            "drag: want POS POS [duration=Nms] [button=left|pan] [alt=true] [ctrl=true] \
             [shift=true] [cmd=true]",
        ));
    }
    let from = parse_where(line_no, rest[0])?;
    let to = parse_where(line_no, rest[1])?;
    let mut duration = Duration::from_millis(200);
    let mut left = false;
    let mut mods = Mods::default();
    for kv in &rest[2..] {
        let (k, v) = kv
            .split_once('=')
            .ok_or_else(|| err(line_no, format!("drag: bad kv '{}'", kv)))?;
        match k {
            "duration" => duration = parse_duration(line_no, v)?,
            "button" => match v {
                "left" => left = true,
                "pan" => left = false,
                _ => return Err(err(line_no, format!("drag: bad button '{}'", v))),
            },
            _ => {
                if !set_mod(line_no, "drag", &mut mods, k, v)? {
                    return Err(err(line_no, format!("drag: unknown key '{}'", k)));
                }
            }
        }
    }
    Ok(Op::Drag {
        from,
        to,
        duration,
        left,
        mods,
    })
}

fn parse_click(line_no: usize, rest: &[&str]) -> Result<Op, ParseError> {
    if rest.is_empty() {
        return Err(err(
            line_no,
            "click: want POS [button=left|right] [count=N] [alt=true] [ctrl=true] \
             [shift=true] [cmd=true]",
        ));
    }
    let at = parse_where(line_no, rest[0])?;
    let mut button = MouseButton::Left;
    let mut count: u8 = 1;
    let mut mods = Mods::default();
    for kv in &rest[1..] {
        let (k, v) = kv
            .split_once('=')
            .ok_or_else(|| err(line_no, format!("click: bad kv '{}'", kv)))?;
        match (k, v) {
            ("button", "left") => button = MouseButton::Left,
            ("button", "right") => button = MouseButton::Right,
            ("count", n) => {
                count = n
                    .parse::<u8>()
                    .map_err(|e| err(line_no, format!("click: bad count '{}': {}", n, e)))?;
            }
            _ => {
                if !set_mod(line_no, "click", &mut mods, k, v)
                    .map_err(|_| err(line_no, format!("click: unknown {}={}", k, v)))?
                {
                    return Err(err(line_no, format!("click: unknown {}={}", k, v)));
                }
            }
        }
    }
    Ok(Op::Click {
        at,
        button,
        count,
        mods,
    })
}

fn parse_scroll(line_no: usize, rest: &[&str]) -> Result<Op, ParseError> {
    if rest.is_empty() {
        return Err(err(line_no, "scroll: want X,Y [dx=N] [dy=N]"));
    }
    let at = parse_point(line_no, rest[0])?;
    let mut dx = 0.0f32;
    let mut dy = 0.0f32;
    for kv in &rest[1..] {
        let (k, v) = kv
            .split_once('=')
            .ok_or_else(|| err(line_no, format!("scroll: bad kv '{}'", kv)))?;
        match k {
            "dx" => dx = parse_f32(line_no, v, "scroll.dx")?,
            "dy" => dy = parse_f32(line_no, v, "scroll.dy")?,
            _ => return Err(err(line_no, format!("scroll: unknown key '{}'", k))),
        }
    }
    Ok(Op::Scroll { at, dx, dy })
}

fn parse_key(line_no: usize, rest: &[&str]) -> Result<Op, ParseError> {
    if rest.len() != 1 {
        return Err(err(line_no, "key: want CHORD like cmd+shift+a"));
    }
    let mut chord = Chord {
        cmd: false,
        shift: false,
        alt: false,
        ctrl: false,
        key: String::new(),
    };
    for part in rest[0].split('+') {
        match part {
            "cmd" => chord.cmd = true,
            "shift" => chord.shift = true,
            "alt" => chord.alt = true,
            "ctrl" => chord.ctrl = true,
            k if !k.is_empty() && chord.key.is_empty() => chord.key = k.to_string(),
            k => return Err(err(line_no, format!("key: unexpected '{}'", k))),
        }
    }
    if chord.key.is_empty() {
        return Err(err(line_no, "key: missing base key after modifiers"));
    }
    Ok(Op::Key { chord })
}

fn parse_capture(line_no: usize, rest: &[&str]) -> Result<Op, ParseError> {
    if rest.len() != 1 {
        return Err(err(line_no, "capture: want PATH"));
    }
    Ok(Op::Capture {
        path: rest[0].to_string(),
    })
}

fn parse_load_osm(line_no: usize, rest: &[&str]) -> Result<Op, ParseError> {
    if rest.len() != 1 {
        return Err(err(line_no, "load_osm: want PATH"));
    }
    Ok(Op::LoadOsm {
        path: rest[0].to_string(),
    })
}

fn parse_assert_mode(line_no: usize, rest: &[&str]) -> Result<Op, ParseError> {
    if rest.len() != 1 {
        let keys: Vec<&str> = EditMode::ALL.iter().map(|m| m.key()).collect();
        return Err(err(
            line_no,
            format!("assert_mode: want {}", keys.join("|")),
        ));
    }
    let Some(mode) = EditMode::from_key(rest[0]) else {
        return Err(err(
            line_no,
            format!("assert_mode: unknown mode '{}'", rest[0]),
        ));
    };
    Ok(Op::AssertMode { mode })
}

fn parse_assert_selected(line_no: usize, rest: &[&str]) -> Result<Op, ParseError> {
    if rest.len() == 1 && rest[0] == "none" {
        return Ok(Op::AssertSelected { feature: None });
    }
    if rest.len() == 2 {
        let kind = match rest[0] {
            "node" => FeatureKind::Node,
            "way" => FeatureKind::Way,
            "relation" => FeatureKind::Relation,
            other => {
                return Err(err(
                    line_no,
                    format!("assert_selected: unknown kind '{}'", other),
                ))
            }
        };
        let id = rest[1].parse::<i64>().map_err(|e| {
            err(
                line_no,
                format!("assert_selected: bad id '{}': {}", rest[1], e),
            )
        })?;
        return Ok(Op::AssertSelected {
            feature: Some((kind, id)),
        });
    }
    Err(err(
        line_no,
        "assert_selected: want none | node|way|relation ID",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assert_selected_usage_lists_every_kind_it_accepts() {
        let e = parse("assert_selected node").unwrap_err();
        assert!(e.message.contains("node|way|relation ID"), "{}", e.message);
        assert!(parse("assert_selected relation 5").is_ok());
    }

    #[test]
    fn skips_blanks_and_comments() {
        let s = "\n# hi\nwindow 10 20\n";
        let steps = parse(s).unwrap();
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].op, Op::Window { w: 10, h: 20 });
        assert_eq!(steps[0].line_no, 3);
    }

    #[test]
    fn window_parses() {
        assert_eq!(
            parse("window 1200 800").unwrap()[0].op,
            Op::Window { w: 1200, h: 800 }
        );
    }

    #[test]
    fn window_rejects_bad_args() {
        assert!(parse("window 1200").is_err());
        assert!(parse("window x y").is_err());
    }

    #[test]
    fn viewport_parses() {
        let s = parse("viewport 47.6 -122.3 12").unwrap();
        assert_eq!(
            s[0].op,
            Op::Viewport {
                lat: 47.6,
                lon: -122.3,
                zoom: 12.0
            }
        );
    }

    #[test]
    fn wait_idle_default_and_custom() {
        assert_eq!(
            parse("wait_idle").unwrap()[0].op,
            Op::WaitIdle {
                timeout: Duration::from_secs(10)
            }
        );
        assert_eq!(
            parse("wait_idle 3s").unwrap()[0].op,
            Op::WaitIdle {
                timeout: Duration::from_secs(3)
            }
        );
        assert_eq!(
            parse("wait_idle 500ms").unwrap()[0].op,
            Op::WaitIdle {
                timeout: Duration::from_millis(500)
            }
        );
    }

    #[test]
    fn wait_requires_duration() {
        assert!(parse("wait").is_err());
        assert_eq!(
            parse("wait 2s").unwrap()[0].op,
            Op::Wait {
                duration: Duration::from_secs(2)
            }
        );
    }

    #[test]
    fn drag_parses_with_default_duration() {
        let s = parse("drag 10,20 30,40").unwrap();
        assert_eq!(
            s[0].op,
            Op::Drag {
                from: Where::Window(Point2 { x: 10.0, y: 20.0 }),
                to: Where::Window(Point2 { x: 30.0, y: 40.0 }),
                duration: Duration::from_millis(200),
                left: false,
                mods: Mods::default(),
            }
        );
    }

    #[test]
    fn drag_modifiers_parse() {
        let s = parse("drag 1,2 3,4 button=left alt=true cmd=true").unwrap();
        assert!(matches!(
            s[0].op,
            Op::Drag {
                mods: Mods {
                    alt: true,
                    cmd: true,
                    ..
                },
                ..
            }
        ));
        assert!(parse("drag 1,2 3,4 alt=yes").is_err());
    }

    #[test]
    fn drag_button_left_parses() {
        let s = parse("drag 10,20 30,40 button=left").unwrap();
        assert!(matches!(s[0].op, Op::Drag { left: true, .. }));
        assert!(parse("drag 10,20 30,40 button=middle").is_err());
    }

    #[test]
    fn drag_parses_with_duration_override() {
        let s = parse("drag 0,0 100,0 duration=500ms").unwrap();
        if let Op::Drag { duration, .. } = &s[0].op {
            assert_eq!(*duration, Duration::from_millis(500));
        } else {
            panic!("expected Drag");
        }
    }

    #[test]
    fn click_defaults_left() {
        let s = parse("click 5,6").unwrap();
        assert_eq!(
            s[0].op,
            Op::Click {
                at: Where::Window(Point2 { x: 5.0, y: 6.0 }),
                button: MouseButton::Left,
                count: 1,
                mods: Mods::default(),
            }
        );
    }

    #[test]
    fn click_button_right() {
        let s = parse("click 5,6 button=right").unwrap();
        assert_eq!(
            s[0].op,
            Op::Click {
                at: Where::Window(Point2 { x: 5.0, y: 6.0 }),
                button: MouseButton::Right,
                count: 1,
                mods: Mods::default(),
            }
        );
    }

    #[test]
    fn click_count_parses() {
        let s = parse("click 5,6 count=2").unwrap();
        assert_eq!(
            s[0].op,
            Op::Click {
                at: Where::Window(Point2 { x: 5.0, y: 6.0 }),
                button: MouseButton::Left,
                count: 2,
                mods: Mods::default(),
            }
        );
    }

    #[test]
    fn click_parses_ctrl_modifier() {
        let steps = parse("click 10,20 ctrl=true\n").unwrap();
        assert_eq!(steps.len(), 1);
        match &steps[0].op {
            Op::Click { at, mods, .. } => {
                assert_eq!(*at, Where::Window(Point2 { x: 10.0, y: 20.0 }));
                assert!(mods.ctrl);
            }
            other => panic!("expected Op::Click, got {:?}", other),
        }
    }

    #[test]
    fn click_defaults_ctrl_to_false() {
        let steps = parse("click 10,20\n").unwrap();
        match &steps[0].op {
            Op::Click { mods, .. } => assert!(!mods.ctrl),
            other => panic!("expected Op::Click, got {:?}", other),
        }
    }

    #[test]
    fn assert_native_appearance_parses() {
        for (word, want) in [
            ("system", NativeAppearanceWant::System),
            ("light", NativeAppearanceWant::Light),
            ("dark", NativeAppearanceWant::Dark),
        ] {
            assert_eq!(
                parse(&format!("assert_native_appearance {word}")).unwrap()[0].op,
                Op::AssertNativeAppearance { expect: want }
            );
        }
        assert!(parse("assert_native_appearance").is_err());
        assert!(parse("assert_native_appearance blue").is_err());
    }

    #[test]
    fn assert_selected_none_parses() {
        assert_eq!(
            parse("assert_selected none").unwrap()[0].op,
            Op::AssertSelected { feature: None }
        );
    }

    #[test]
    fn assert_selected_way_parses() {
        assert_eq!(
            parse("assert_selected way 10").unwrap()[0].op,
            Op::AssertSelected {
                feature: Some((FeatureKind::Way, 10))
            }
        );
    }

    #[test]
    fn assert_selected_node_parses() {
        assert_eq!(
            parse("assert_selected node 7").unwrap()[0].op,
            Op::AssertSelected {
                feature: Some((FeatureKind::Node, 7))
            }
        );
    }

    #[test]
    fn assert_selected_relation_parses() {
        assert_eq!(
            parse("assert_selected relation 9101").unwrap()[0].op,
            Op::AssertSelected {
                feature: Some((FeatureKind::Relation, 9101))
            }
        );
    }

    #[test]
    fn assert_selected_bad_kind_errors() {
        assert!(parse("assert_selected building 1").is_err());
    }

    #[test]
    fn hover_parses_a_point_and_rejects_anything_else() {
        let s = parse("hover 100,200").unwrap();
        assert!(matches!(
            s[0].op,
            Op::Pointer {
                kind: PointerKind::Hover,
                at: Some(Where::Window(p)),
                ..
            } if p.x == 100.0 && p.y == 200.0
        ));
        assert!(parse("hover").is_err());
        assert!(parse("hover 1,2 3,4").is_err());
    }

    #[test]
    fn scroll_parses_dx_dy() {
        let s = parse("scroll 100,200 dx=1 dy=-5").unwrap();
        assert_eq!(
            s[0].op,
            Op::Scroll {
                at: Point2 { x: 100.0, y: 200.0 },
                dx: 1.0,
                dy: -5.0
            }
        );
    }

    #[test]
    fn key_parses_chord() {
        let s = parse("key cmd+shift+a").unwrap();
        if let Op::Key { chord } = &s[0].op {
            assert!(chord.cmd && chord.shift && !chord.alt && !chord.ctrl);
            assert_eq!(chord.key, "a");
        } else {
            panic!("expected Key");
        }
    }

    #[test]
    fn action_parses_a_name() {
        let s = parse("action UploadToOsm").unwrap();
        assert_eq!(
            s[0].op,
            Op::Action {
                name: "UploadToOsm".to_string()
            }
        );
        assert!(parse("action").is_err());
        assert!(parse("action A B").is_err());
    }

    #[test]
    fn action_accepts_trailing_json_data() {
        let s = parse(r#"action AddImageryLayer {"id": "X"}"#).unwrap();
        assert_eq!(
            s[0].op,
            Op::Action {
                name: r#"AddImageryLayer {"id": "X"}"#.to_string()
            }
        );
    }

    #[test]
    fn key_requires_base_key() {
        assert!(parse("key cmd+shift").is_err());
    }

    #[test]
    fn unknown_op_errors() {
        let e = parse("wiggle 1 2").unwrap_err();
        assert!(e.message.contains("unknown op"));
    }

    #[test]
    fn capture_captures_path() {
        assert_eq!(
            parse("capture out.png").unwrap()[0].op,
            Op::Capture {
                path: "out.png".into()
            }
        );
    }

    #[test]
    fn frame_stats_takes_a_label() {
        assert_eq!(
            parse("frame_stats mid zoom").unwrap()[0].op,
            Op::FrameStats {
                label: "mid_zoom".into()
            }
        );
    }

    #[test]
    fn log_joins_tokens() {
        assert_eq!(
            parse("log hello world").unwrap()[0].op,
            Op::Log {
                message: "hello world".into()
            }
        );
    }

    #[test]
    fn load_osm_captures_path() {
        assert_eq!(
            parse("load_osm path/to/fixture.osm").unwrap()[0].op,
            Op::LoadOsm {
                path: "path/to/fixture.osm".into()
            }
        );
    }

    #[test]
    fn reference_layer_ops_parse() {
        assert_eq!(
            parse("load_file a/b.gpx").unwrap()[0].op,
            Op::LoadFile {
                path: "a/b.gpx".to_string()
            }
        );
        assert!(parse("load_file").is_err());
        assert_eq!(
            parse("assert_layer geojson My Places").unwrap()[0].op,
            Op::AssertLayer {
                kind: LayerKind::GeoJson,
                name: "My Places".to_string()
            }
        );
        assert!(parse("assert_layer banana x").is_err());
        assert!(parse("assert_layer gpx").is_err());
        assert_eq!(
            parse("assert_selected_at 40.5 -74.25 tol=2").unwrap()[0].op,
            Op::AssertSelectedAt {
                lat: 40.5,
                lon: -74.25,
                tolerance_m: 2.0
            }
        );
        assert!(parse("assert_selected_at 40.5").is_err());
    }

    #[test]
    fn load_osm_requires_path() {
        assert!(parse("load_osm").is_err());
    }

    #[test]
    fn assert_mode_parses_each_variant() {
        for mode in EditMode::ALL {
            let line = format!("assert_mode {}", mode.key());
            assert_eq!(parse(&line).unwrap()[0].op, Op::AssertMode { mode });
        }
    }

    #[test]
    fn assert_mode_rejects_unknown_mode() {
        let e = parse("assert_mode sideways").unwrap_err();
        assert!(e.message.contains("unknown mode"));
    }

    #[test]
    fn assert_mode_requires_arg() {
        assert!(parse("assert_mode").is_err());
    }

    #[test]
    fn assert_imagery_offset_parses_with_and_without_tolerance() {
        assert_eq!(
            parse("assert_imagery_offset 3.2 -1.75").unwrap()[0].op,
            Op::AssertImageryOffset {
                east: 3.2,
                north: -1.75,
                tolerance: 0.05
            }
        );
        assert_eq!(
            parse("assert_imagery_offset 0 0 tol=0.2").unwrap()[0].op,
            Op::AssertImageryOffset {
                east: 0.0,
                north: 0.0,
                tolerance: 0.2
            }
        );
        assert!(parse("assert_imagery_offset 1").is_err());
        assert!(parse("assert_imagery_offset 1 2 0.2").is_err());
        assert!(parse("assert_imagery_offset a b").is_err());
    }

    #[test]
    fn assert_zoom_parses_with_and_without_tolerance() {
        assert_eq!(
            parse("assert_zoom 12.05").unwrap()[0].op,
            Op::AssertZoom {
                level: 12.05,
                tolerance: 0.001
            }
        );
        assert_eq!(
            parse("assert_zoom 12 tol=0.1").unwrap()[0].op,
            Op::AssertZoom {
                level: 12.0,
                tolerance: 0.1
            }
        );
        assert!(parse("assert_zoom").is_err());
        assert!(parse("assert_zoom 12 0.1").is_err());
        assert!(parse("assert_zoom x").is_err());
    }

    #[test]
    fn assert_camera_parses_with_and_without_tolerance() {
        assert_eq!(
            parse("assert_camera 45 30").unwrap()[0].op,
            Op::AssertCamera {
                pitch: 45.0,
                bearing: 30.0,
                tolerance: 0.01
            }
        );
        assert_eq!(
            parse("assert_camera 0 0 tol=1").unwrap()[0].op,
            Op::AssertCamera {
                pitch: 0.0,
                bearing: 0.0,
                tolerance: 1.0
            }
        );
        assert!(parse("assert_camera 45").is_err());
        assert!(parse("assert_camera 45 30 1").is_err());
        assert!(parse("assert_camera x 30").is_err());
    }

    #[test]
    fn assert_adjusting_offset_wants_on_or_off() {
        assert_eq!(
            parse("assert_adjusting_offset on").unwrap()[0].op,
            Op::AssertAdjustingOffset { on: true }
        );
        assert_eq!(
            parse("assert_adjusting_offset off").unwrap()[0].op,
            Op::AssertAdjustingOffset { on: false }
        );
        assert!(parse("assert_adjusting_offset").is_err());
    }

    #[test]
    fn error_reports_line_number() {
        let e = parse("\nwindow 1200\n").unwrap_err();
        assert_eq!(e.line_no, 2);
    }
    #[test]
    fn positions_can_be_window_map_or_geo() {
        let s = parse("hover 1,2\nhover map:3,4\nhover geo:40.5,-74.25").unwrap();
        let ats: Vec<_> = s
            .iter()
            .map(|st| match &st.op {
                Op::Pointer { at, .. } => at.unwrap(),
                o => panic!("{o:?}"),
            })
            .collect();
        assert_eq!(ats[0], Where::Window(Point2 { x: 1.0, y: 2.0 }));
        assert_eq!(ats[1], Where::Map(Point2 { x: 3.0, y: 4.0 }));
        assert_eq!(
            ats[2],
            Where::Geo {
                lat: 40.5,
                lon: -74.25
            }
        );
        assert!(parse("hover geo:40.5").is_err());
        assert!(parse("hover map:3").is_err());
    }

    #[test]
    fn hover_takes_all_four_modifiers() {
        let s = parse("hover 1,2 alt=true ctrl=true shift=true cmd=true").unwrap();
        let all = Mods {
            alt: true,
            ctrl: true,
            shift: true,
            cmd: true,
        };
        assert!(matches!(&s[0].op, Op::Pointer { mods, .. } if *mods == all));
        assert!(parse("hover 1,2 alt=1").is_err());
        assert!(parse("hover 1,2 meta=true").is_err());
        assert!(parse("hover alt=true").is_err());
    }

    #[test]
    fn drag_is_split_into_begin_move_end() {
        let s = parse(
            "drag_begin geo:40,-74 shift=true\ndrag_move 5,6\ndrag_move 7,8 alt=true\ndrag_end\ndrag_end 9,9 alt=true",
        )
        .unwrap();
        let kinds: Vec<_> = s
            .iter()
            .map(|st| match &st.op {
                Op::Pointer { kind, at, mods } => (*kind, at.is_some(), mods.alt, mods.shift),
                o => panic!("{o:?}"),
            })
            .collect();
        assert_eq!(
            kinds,
            vec![
                (PointerKind::Press, true, false, true),
                (PointerKind::HeldMove, true, false, false),
                (PointerKind::HeldMove, true, true, false),
                (PointerKind::Release, false, false, false),
                (PointerKind::Release, true, true, false),
            ]
        );
        // Beginning and moving a drag need a position.
        assert!(parse("drag_begin").is_err());
        assert!(parse("drag_move alt=true").is_err());
    }

    #[test]
    fn click_takes_every_modifier_and_a_geo_position() {
        let s = parse("click geo:1.5,2.5 alt=true shift=true").unwrap();
        assert!(matches!(
            &s[0].op,
            Op::Click {
                at: Where::Geo { .. },
                mods: Mods {
                    alt: true,
                    shift: true,
                    ctrl: false,
                    cmd: false
                },
                ..
            }
        ));
        assert!(parse("click 1,2 bogus=true").is_err());
        assert!(parse("click 1,2 alt=maybe").is_err());
    }

    #[test]
    fn mod_down_and_up_name_the_keys() {
        assert_eq!(
            parse("mod_down alt cmd").unwrap()[0].op,
            Op::Modifiers {
                mods: Mods {
                    alt: true,
                    cmd: true,
                    ..Mods::default()
                },
                down: true
            }
        );
        assert!(matches!(
            parse("mod_up all").unwrap()[0].op,
            Op::Modifiers {
                down: false,
                mods: Mods {
                    alt: true,
                    ctrl: true,
                    shift: true,
                    cmd: true
                }
            }
        ));
        assert!(parse("mod_down").is_err());
        assert!(parse("mod_down option").is_err());
    }

    #[test]
    fn assert_snap_forms() {
        let snap = |s: &str| match parse(s).unwrap().remove(0).op {
            Op::AssertSnap { expect } => expect,
            o => panic!("{o:?}"),
        };
        assert_eq!(snap("assert_snap none"), SnapExpect::None);
        assert_eq!(snap("assert_snap node -5"), SnapExpect::Node(-5));
        assert_eq!(
            snap("assert_snap way 10 segment 2"),
            SnapExpect::Way {
                way: 10,
                segment: 2
            }
        );
        assert!(parse("assert_snap").is_err());
        assert!(parse("assert_snap way 10").is_err());
        assert!(parse("assert_snap way x segment 1").is_err());
        assert!(parse("assert_snap node").is_err());
    }

    #[test]
    fn assert_way_nodes_and_node_shared() {
        assert_eq!(
            parse("assert_way_nodes 10 1 3 2").unwrap()[0].op,
            Op::AssertWayNodes {
                way: 10,
                nodes: vec![1, 3, 2]
            }
        );
        assert!(parse("assert_way_nodes 10").is_err());
        assert_eq!(
            parse("assert_node_shared 3 10 11").unwrap()[0].op,
            Op::AssertNodeShared {
                node: 3,
                ways: vec![10, 11]
            }
        );
        assert_eq!(
            parse("assert_node_shared 3").unwrap()[0].op,
            Op::AssertNodeShared {
                node: 3,
                ways: vec![]
            }
        );
        assert!(parse("assert_node_shared").is_err());
        assert!(parse("assert_node_shared a").is_err());
    }
}
