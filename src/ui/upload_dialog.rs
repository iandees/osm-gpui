//! Modal dialog to review pending edits and provide a changeset comment
//! before uploading to the OSM API.

use gpui::{
    div, prelude::*, App, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyDownEvent,
    SharedString, Window,
};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    input::{Input, InputState},
    label::Label,
    spinner::Spinner,
    v_flex, ActiveTheme as _, Disableable as _, IconName, Selectable as _, Sizable as _,
};

use crate::changeset_tags::{
    add_source_value, build_changeset_tags, source_has_value, value_chars, value_too_long,
    ChangesetTags, TagInputs, MAX_VALUE_CHARS, SOURCE_CHIPS,
};
use crate::osm_upload::{ConflictKind, UploadConflict};
use crate::transfer::TransferHandle;
use crate::ui::modal::{self, ModalKey};
use crate::ui::style::muted_text_size;
use crate::ui::validation_list::summary_text;
use crate::validator::Report;
use crate::{tr, tr_count};

/// One row of the pending-changes summary: a layer name plus its
/// created/modified/deleted counts (nodes + ways combined).
#[derive(Debug, Clone)]
pub struct LayerSummary {
    pub layer_name: String,
    pub created: usize,
    pub modified: usize,
    pub deleted: usize,
}

impl LayerSummary {
    pub fn is_empty(&self) -> bool {
        self.created == 0 && self.modified == 0 && self.deleted == 0
    }

    pub fn describe(&self) -> String {
        tr!(
            "dialog.upload.layer_summary",
            layer = self.layer_name,
            created = self.created,
            modified = self.modified,
            deleted = self.deleted
        )
        .to_string()
    }
}

/// What File > Upload to OSM (or its shortcut) should do. Every outcome is
/// visible to the user: a dialog or a status-bar message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadPlan {
    /// Not signed in: show the "sign in to upload" dialog.
    SignIn,
    /// Signed in, but no layer has changes (or there is no layer at all):
    /// show the "Nothing to upload" status message.
    NothingToUpload,
    /// Signed in with changes: show the changeset comment dialog.
    ShowDialog,
}

/// Decide what an upload request does, given the signed-in account's display
/// name (if any) and the per-layer summaries of modified layers.
pub fn plan_upload(signed_in_display_name: Option<&str>, summaries: &[LayerSummary]) -> UploadPlan {
    if crate::ui::sign_in_dialog::needs_sign_in(signed_in_display_name) {
        UploadPlan::SignIn
    } else if summaries.iter().all(|s| s.is_empty()) {
        UploadPlan::NothingToUpload
    } else {
        UploadPlan::ShowDialog
    }
}

/// Which label the dialog's confirm button carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmKind {
    /// After a failed attempt whose outcome is known.
    Retry,
    /// After an attempt the server may have applied: pressing it says the
    /// user has checked the server and wants to upload anyway.
    UploadAgainAfterCheck,
    /// The validator found warnings and no errors: the upload is allowed.
    UploadAnyway,
    /// No findings, or errors that block the upload (the button is disabled
    /// then, and "anyway" would contradict that). The script-only preview
    /// follows the same rule: it only disables the button.
    Upload,
}

/// Why an upload stopped, which decides what the dialog offers next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    /// The server refused the diff (409/410/412) and applied none of it.
    Refused,
    /// The request may have reached the server, so sending it again could
    /// create every new object twice.
    OutcomeUnknown,
    /// Anything else: nothing was applied, sending again is safe.
    Other,
}

/// The kind of failure an upload error is.
pub fn failure_kind_of(error: &crate::osm_upload::UploadError) -> FailureKind {
    use crate::osm_upload::UploadError;
    match error {
        UploadError::Conflict(_) => FailureKind::Refused,
        UploadError::OutcomeUnknown { .. } => FailureKind::OutcomeUnknown,
        UploadError::Network(_) | UploadError::Http { .. } | UploadError::Parse(_) => {
            FailureKind::Other
        }
    }
}

/// Whether pressing Enter in a failed dialog sends the upload again. Never
/// after an unknown outcome: that needs a deliberate click on the button.
pub fn enter_uploads(failure: Option<FailureKind>) -> bool {
    failure != Some(FailureKind::OutcomeUnknown)
}

/// What a key does in the dialog. `Cancel` and `Upload` still go through the
/// dialog's own guards: a running upload cannot be dismissed, and an upload
/// the button would refuse does not start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyAction {
    Cancel,
    Upload,
    Ignore,
}

/// The action for `key` given how the last attempt failed (if it did).
pub fn key_action(key: ModalKey, failure: Option<FailureKind>) -> KeyAction {
    match key {
        ModalKey::Escape => KeyAction::Cancel,
        ModalKey::Enter if enter_uploads(failure) => KeyAction::Upload,
        ModalKey::Enter | ModalKey::Other => KeyAction::Ignore,
    }
}

/// The confirm button's label from how the last attempt failed (if it did)
/// and the validator's error and warning counts.
pub fn confirm_kind(failure: Option<FailureKind>, errors: usize, warnings: usize) -> ConfirmKind {
    if let Some(kind) = failure {
        match kind {
            FailureKind::OutcomeUnknown => ConfirmKind::UploadAgainAfterCheck,
            FailureKind::Refused | FailureKind::Other => ConfirmKind::Retry,
        }
    } else if errors == 0 && warnings > 0 {
        ConfirmKind::UploadAnyway
    } else {
        ConfirmKind::Upload
    }
}

pub enum DialogEvent {
    /// User clicked "Upload" with a non-empty comment. `tags` are the
    /// changeset tags to write on every changeset of the upload; `comment`
    /// and `source` are the typed texts (to be remembered once it succeeds).
    Upload {
        comment: String,
        source: String,
        tags: ChangesetTags,
    },
    Cancelled,
    /// User pressed "Show in side panel": close the dialog (keeping the
    /// comment draft) and open the Validation section so the problems can be
    /// fixed on the map.
    ShowInSidePanel,
    /// User asked to select the restored objects that were in the changeset
    /// being sent when the app stopped: close the dialog (keeping the draft)
    /// and select them.
    SelectInFlight,
    /// User picked a way forward from a refused upload.
    Conflict {
        action: ConflictAction,
        conflict: UploadConflict,
    },
}

/// What the user can do about a refused upload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictAction {
    /// Overwrite the server's newer version with the local object.
    KeepMine,
    /// Replace the local object with the server's, dropping the local change.
    UseTheirs,
    /// The server already deleted what the user deleted: forget that delete.
    DropMyChange,
    /// Select the object on the map and zoom to it.
    Show,
}

impl ConflictAction {
    fn label(self) -> SharedString {
        match self {
            ConflictAction::KeepMine => tr!("dialog.upload.conflict.keep_mine"),
            ConflictAction::UseTheirs => tr!("dialog.upload.conflict.use_theirs"),
            ConflictAction::DropMyChange => tr!("dialog.upload.conflict.drop_mine"),
            ConflictAction::Show => tr!("dialog.upload.conflict.show"),
        }
    }
}

/// A refused upload together with what the editor knows about the object it
/// names, which decides the offered actions.
#[derive(Debug, Clone)]
pub struct ConflictView {
    pub conflict: UploadConflict,
    /// The object is in the loaded data (so Show can find it).
    pub located: bool,
    /// The user deleted the object locally.
    pub deleted_locally: bool,
}

impl ConflictView {
    /// The actions to offer, in button order.
    ///
    /// - A version mismatch on a known object: keep mine / use theirs.
    /// - The server already deleted an object the user also deleted: drop my
    ///   change (nothing is left to show).
    /// - Everything else is explained, with Show when the object is loaded.
    pub fn actions(&self) -> Vec<ConflictAction> {
        let mut actions = Vec::new();
        let named = self.conflict.object.is_some();
        match &self.conflict.kind {
            ConflictKind::VersionMismatch { .. } if named => {
                actions.push(ConflictAction::KeepMine);
                actions.push(ConflictAction::UseTheirs);
            }
            ConflictKind::AlreadyDeleted if named && self.deleted_locally => {
                actions.push(ConflictAction::DropMyChange);
            }
            _ => {}
        }
        if self.located {
            actions.push(ConflictAction::Show);
        }
        actions
    }

    /// One line on what the choices mean, if there is a choice.
    fn hint(&self) -> Option<SharedString> {
        match &self.conflict.kind {
            ConflictKind::VersionMismatch { .. } if self.conflict.object.is_some() => {
                Some(tr!("dialog.upload.conflict.hint_version"))
            }
            ConflictKind::AlreadyDeleted if self.deleted_locally => {
                Some(tr!("dialog.upload.conflict.hint_deleted_both"))
            }
            ConflictKind::AlreadyDeleted => Some(tr!("dialog.upload.conflict.hint_deleted")),
            ConflictKind::StillInUse { .. } | ConflictKind::MissingDependency => {
                Some(tr!("dialog.upload.conflict.hint_related"))
            }
            _ => None,
        }
    }
}

/// What the upload dialog is showing right now, for the script harness and
/// tests.
#[derive(Debug, Clone)]
pub enum Phase {
    /// Reviewing the changes, ready for a comment and the Upload button.
    Editing,
    /// An upload is running, or a conflict is being resolved.
    Busy,
    /// The upload stopped: with the server's refusal when it was one.
    Failed(Option<ConflictView>),
}

/// An upload that stopped: the message, and for a refusal by the server the
/// conflict with its actions.
struct Failure {
    kind: FailureKind,
    message: SharedString,
    conflict: Option<ConflictView>,
    /// Why the last attempt to resolve the conflict didn't work, if it didn't.
    resolve_error: Option<SharedString>,
}

/// Where the dialog is in the upload: reviewing, sending, or stopped by an error.
enum UploadState {
    Editing,
    /// The upload is running; the stage comes from the shared handle.
    InFlight(TransferHandle),
    /// The upload failed; the message is shown and the user may retry.
    Failed(Failure),
    /// A conflict is being resolved (asking the server); the label says how.
    Resolving(SharedString),
}

impl UploadState {
    /// Whether the confirm button can be pressed. Disabled while sending so a
    /// second upload can't start.
    fn confirm_enabled(&self, comment_empty: bool) -> bool {
        !comment_empty && !self.is_busy()
    }

    /// Whether Cancel/Esc closes the dialog. An upload in flight can't be
    /// abandoned: a half-applied changeset is worse than waiting.
    fn can_dismiss(&self) -> bool {
        !self.is_busy()
    }

    fn is_busy(&self) -> bool {
        matches!(self, UploadState::InFlight(_) | UploadState::Resolving(_))
    }
}

pub struct UploadDialog {
    summaries: Vec<LayerSummary>,
    comment: Entity<InputState>,
    focus_handle: FocusHandle,
    state: UploadState,
    /// Shown while editing: what was just done about a conflict.
    notice: Option<SharedString>,
    /// How many changesets the pending changes will be sent as; the dialog
    /// says so before uploading when it is more than one.
    changesets: usize,
    /// After a stop part way through a multi-changeset upload: how many of
    /// how many changesets the server accepted.
    partial: Option<(usize, usize)>,
    /// After an interrupted upload was restored: how many of the pending
    /// objects were in the changeset being sent, so they can be selected.
    in_flight: usize,
    /// What the validator found in the pending changes, run once when the
    /// dialog opened. Errors block the upload.
    validation: Report,
    /// The single-line "Sources" field, written as the `source` tag.
    source: Entity<InputState>,
    /// The "I would like someone to review my edits" box. Never remembered.
    review_requested: bool,
    /// Names of the visible imagery layers, written as `imagery_used`.
    imagery: Vec<String>,
    /// The mapper chose not to record the imagery for this upload.
    imagery_cleared: bool,
    /// Recent changeset comments, most recent first, offered from a button
    /// beside the comment field.
    recent_comments: Vec<String>,
    /// The recent-comments list is showing.
    recent_open: bool,
    /// The UI language, written as the `locale` tag.
    locale: String,
    /// A script-only preview: shown to look at, can never upload.
    preview: bool,
}

impl EventEmitter<DialogEvent> for UploadDialog {}

impl UploadDialog {
    pub fn new(window: &mut Window, cx: &mut Context<Self>, summaries: Vec<LayerSummary>) -> Self {
        let comment = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!("dialog.upload.comment_placeholder"))
        });
        let source = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!("dialog.upload.source_placeholder"))
        });
        let focus_handle = cx.focus_handle();
        comment.update(cx, |state, cx| state.focus(window, cx));
        Self {
            source,
            review_requested: false,
            imagery: Vec::new(),
            imagery_cleared: false,
            recent_comments: Vec::new(),
            recent_open: false,
            locale: crate::i18n::current_locale(),
            preview: false,
            summaries,
            comment,
            focus_handle,
            state: UploadState::Editing,
            notice: None,
            changesets: 1,
            partial: None,
            in_flight: 0,
            validation: Report::default(),
        }
    }

    /// Offer to select the `count` pending objects that were in the changeset
    /// an interrupted run was sending (0: nothing to offer).
    pub fn set_in_flight(&mut self, count: usize, cx: &mut Context<Self>) {
        self.in_flight = count;
        cx.notify();
    }

    /// The selection the "may have gone through" state offers, as a count.
    pub fn in_flight_offer(&self) -> usize {
        if self.failure_kind() == Some(FailureKind::OutcomeUnknown) {
            self.in_flight
        } else {
            0
        }
    }

    /// Press "Select the N objects that were being uploaded" (what a click
    /// does). `false` when it is not on offer.
    pub fn press_select_in_flight(&mut self, cx: &mut Context<Self>) -> bool {
        if self.in_flight_offer() == 0 {
            return false;
        }
        cx.emit(DialogEvent::SelectInFlight);
        true
    }

    /// Show what the validator found. Errors disable the Upload button;
    /// warnings alone turn it into "Upload anyway" (see `confirm_kind`).
    pub fn set_validation(&mut self, report: Report, cx: &mut Context<Self>) {
        self.validation = report;
        cx.notify();
    }

    /// The validator's findings shown in the dialog.
    pub fn validation(&self) -> &Report {
        &self.validation
    }

    /// Press "Show in side panel" (what a click does). `false` when there is
    /// nothing to show (the validator found no problems).
    pub fn press_show_in_panel(&mut self, cx: &mut Context<Self>) -> bool {
        if self.validation.is_empty() {
            return false;
        }
        cx.emit(DialogEvent::ShowInSidePanel);
        true
    }

    /// Whether the Upload button can be pressed: the state allows it, there
    /// is a comment and the validator found no errors.
    fn can_upload(&self, comment_empty: bool, cx: &App) -> bool {
        self.state.confirm_enabled(comment_empty)
            && !self.validation.has_errors()
            && !self.preview
            && !self.text_too_long(cx)
    }

    /// The comment or the sources text is longer than a tag value may be.
    fn text_too_long(&self, cx: &App) -> bool {
        value_too_long(self.comment.read(cx).value().as_ref())
            || value_too_long(self.source.read(cx).value().as_ref())
    }

    /// Make this a script-only preview: every control works but the Upload
    /// button never does, and no upload can start from it.
    pub fn set_preview(&mut self, preview: bool, cx: &mut Context<Self>) {
        self.preview = preview;
        cx.notify();
    }

    /// Whether this is the script-only preview.
    pub fn is_preview(&self) -> bool {
        self.preview
    }

    /// The sources text as typed.
    pub fn draft_source(&self, cx: &App) -> String {
        self.source.read(cx).value().to_string()
    }

    /// Replace the sources text.
    pub fn set_draft_source(&self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.source
            .update(cx, |state, cx| state.set_value(text, window, cx));
    }

    /// Press a quick-add source button: the value joins the sources text
    /// after `; ` unless it is already there.
    pub fn press_source_chip(&mut self, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        let next = add_source_value(&self.source.read(cx).value(), value);
        self.set_draft_source(next, window, cx);
    }

    /// Tick or untick "I would like someone to review my edits".
    pub fn set_review_requested(&mut self, on: bool, cx: &mut Context<Self>) {
        self.review_requested = on;
        cx.notify();
    }

    pub fn review_requested(&self) -> bool {
        self.review_requested
    }

    /// The imagery layers visible now (names), to be written as
    /// `imagery_used` unless cleared.
    pub fn set_imagery(&mut self, names: Vec<String>, cx: &mut Context<Self>) {
        self.imagery = names;
        cx.notify();
    }

    /// Leave `imagery_used` out of this upload (`true`) or put it back.
    pub fn set_imagery_cleared(&mut self, cleared: bool, cx: &mut Context<Self>) {
        self.imagery_cleared = cleared;
        cx.notify();
    }

    /// The recent comments to offer, most recent first.
    pub fn set_recent_comments(&mut self, comments: Vec<String>, cx: &mut Context<Self>) {
        self.recent_comments = comments;
        if self.recent_comments.is_empty() {
            self.recent_open = false;
        }
        cx.notify();
    }

    /// Open or close the recent-comments list (what the button beside the
    /// comment field does). No-op when there are none.
    pub fn toggle_recent_comments(&mut self, cx: &mut Context<Self>) {
        self.recent_open = !self.recent_open && !self.recent_comments.is_empty();
        cx.notify();
    }

    pub fn recent_comments_open(&self) -> bool {
        self.recent_open
    }

    /// Pick recent comment number `index` (0 is the newest): it replaces the
    /// comment field and the list closes. `false` when there is no such one.
    pub fn pick_recent_comment(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(text) = self.recent_comments.get(index).cloned() else {
            return false;
        };
        self.set_draft_comment(text, window, cx);
        self.recent_open = false;
        cx.notify();
        true
    }

    /// The changeset tags an upload from the dialog's current state would
    /// write on every changeset (nothing is sent by asking).
    pub fn changeset_tags(&self, cx: &App) -> ChangesetTags {
        let comment = self.comment.read(cx).value();
        let source = self.source.read(cx).value();
        let imagery: &[String] = if self.imagery_cleared {
            &[]
        } else {
            &self.imagery
        };
        build_changeset_tags(&TagInputs {
            comment: &comment,
            source: &source,
            review_requested: self.review_requested,
            imagery,
            locale: &self.locale,
        })
    }

    /// Say how many changesets the pending changes will be sent as (shown
    /// when more than one).
    pub fn set_changesets(&mut self, count: usize, cx: &mut Context<Self>) {
        self.changesets = count;
        cx.notify();
    }

    /// The edits still pending after part of an upload went through: the new
    /// per-layer counts and how many changesets they will take.
    pub fn set_pending(
        &mut self,
        summaries: Vec<LayerSummary>,
        changesets: usize,
        cx: &mut Context<Self>,
    ) {
        self.summaries = summaries;
        self.set_changesets(changesets, cx);
    }

    /// Record that an upload stopped after `done` of `total` changesets (call
    /// before `fail` / `fail_with_conflict`); `None` clears it.
    pub fn set_partial(&mut self, progress: Option<(usize, usize)>) {
        self.partial = progress;
    }

    /// Show the running upload's stage (read from `handle` on each render).
    pub fn begin_transfer(&mut self, handle: TransferHandle, cx: &mut Context<Self>) {
        self.state = UploadState::InFlight(handle);
        self.notice = None;
        self.partial = None;
        cx.notify();
    }

    /// Show why the upload stopped and let the user try again.
    pub fn fail(&mut self, message: SharedString, cx: &mut Context<Self>) {
        self.state = UploadState::Failed(Failure {
            kind: FailureKind::Other,
            message,
            conflict: None,
            resolve_error: None,
        });
        cx.notify();
    }

    /// Show an upload the server may have applied. The dialog explains that
    /// and only offers to upload again after the user says they checked.
    pub fn fail_outcome_unknown(&mut self, message: SharedString, cx: &mut Context<Self>) {
        self.state = UploadState::Failed(Failure {
            kind: FailureKind::OutcomeUnknown,
            message,
            conflict: None,
            resolve_error: None,
        });
        cx.notify();
    }

    /// Show a refused upload: what happened in plain words, and the ways
    /// forward `view` allows.
    pub fn fail_with_conflict(&mut self, view: ConflictView, cx: &mut Context<Self>) {
        self.state = UploadState::Failed(Failure {
            kind: FailureKind::Refused,
            message: view.conflict.describe().into(),
            conflict: Some(view),
            resolve_error: None,
        });
        cx.notify();
    }

    /// The chosen way forward is being carried out (`label` says how).
    pub fn begin_resolving(&mut self, label: SharedString, cx: &mut Context<Self>) {
        self.state = UploadState::Resolving(label);
        cx.notify();
    }

    /// The conflict is dealt with: back to the review, ready for another
    /// Upload, with `notice` saying what was done.
    pub fn resolved(&mut self, notice: SharedString, cx: &mut Context<Self>) {
        self.state = UploadState::Editing;
        self.notice = Some(notice);
        cx.notify();
    }

    /// Resolving didn't work (`error` says why): show the conflict again.
    pub fn resolve_failed(
        &mut self,
        view: ConflictView,
        error: SharedString,
        cx: &mut Context<Self>,
    ) {
        self.state = UploadState::Failed(Failure {
            kind: FailureKind::Refused,
            message: view.conflict.describe().into(),
            conflict: Some(view),
            resolve_error: Some(error),
        });
        cx.notify();
    }

    /// The comment as typed (not trimmed), so the app can keep it when the
    /// dialog closes without uploading.
    pub fn draft_comment(&self, cx: &App) -> String {
        self.comment.read(cx).value().to_string()
    }

    /// Put a previously kept comment back in the field.
    pub fn set_draft_comment(&self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.comment
            .update(cx, |state, cx| state.set_value(text, window, cx));
    }

    /// What the dialog is showing (see `Phase`).
    pub fn phase(&self) -> Phase {
        match &self.state {
            UploadState::Editing => Phase::Editing,
            UploadState::InFlight(_) | UploadState::Resolving(_) => Phase::Busy,
            UploadState::Failed(failure) => Phase::Failed(failure.conflict.clone()),
        }
    }

    /// How the last attempt failed, or `None` when the dialog is not showing
    /// a failure.
    pub fn failure_kind(&self) -> Option<FailureKind> {
        match &self.state {
            UploadState::Failed(failure) => Some(failure.kind),
            _ => None,
        }
    }

    /// What the confirm button currently says.
    pub fn confirm_button_kind(&self) -> ConfirmKind {
        confirm_kind(
            self.failure_kind(),
            self.validation.blocking_errors(),
            self.validation.entries.len() - self.validation.blocking_errors(),
        )
    }

    /// Why pressing the Upload / Try again button would do nothing right now,
    /// or `None` when it would go ahead.
    pub fn confirm_blocker(&self, cx: &App) -> Option<&'static str> {
        let empty = self.comment.read(cx).value().trim().is_empty();
        if self.preview {
            Some("this is a preview (uploading is disabled)")
        } else if self.state.is_busy() {
            Some("an upload is already running")
        } else if self.text_too_long(cx) {
            Some("the comment or the sources text is over 255 characters")
        } else if self.validation.has_errors() {
            Some("the validator found errors (fix them first)")
        } else if empty {
            Some("the changeset comment is empty (type one first)")
        } else {
            None
        }
    }

    /// Press the Upload / Try again button (what a click does; see
    /// `confirm_blocker` for when that is a no-op).
    pub fn press_confirm(&mut self, cx: &mut Context<Self>) {
        self.upload(cx);
    }

    /// Press the Cancel button (what a click does; a no-op while busy).
    pub fn press_cancel(&mut self, cx: &mut Context<Self>) {
        self.cancel(cx);
    }

    /// Whether the conflict dialog currently offers `action` as a button.
    pub fn offers(&self, action: ConflictAction) -> bool {
        match &self.state {
            UploadState::Failed(Failure {
                conflict: Some(view),
                ..
            }) => view.actions().contains(&action),
            _ => false,
        }
    }

    /// Press one of the conflict buttons (what a click does; see `offers`).
    pub fn press_conflict(&mut self, action: ConflictAction, cx: &mut Context<Self>) {
        self.resolve(action, cx);
    }

    fn comment_text(&self, cx: &Context<Self>) -> String {
        self.comment.read(cx).value().trim().to_string()
    }

    fn upload(&mut self, cx: &mut Context<Self>) {
        let comment = self.comment_text(cx);
        if !self.can_upload(comment.is_empty(), cx) {
            return;
        }
        self.notice = None;
        let source = self.source.read(cx).value().trim().to_string();
        let tags = self.changeset_tags(cx);
        cx.emit(DialogEvent::Upload {
            comment,
            source,
            tags,
        });
    }

    fn resolve(&mut self, action: ConflictAction, cx: &mut Context<Self>) {
        let UploadState::Failed(Failure {
            conflict: Some(view),
            ..
        }) = &self.state
        else {
            return;
        };
        cx.emit(DialogEvent::Conflict {
            action,
            conflict: view.conflict.clone(),
        });
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        if !self.state.can_dismiss() {
            return;
        }
        cx.emit(DialogEvent::Cancelled);
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        match key_action(modal::classify_key(ev), self.failure_kind()) {
            KeyAction::Cancel => self.cancel(cx),
            KeyAction::Upload => self.upload(cx),
            KeyAction::Ignore => {}
        }
    }
}

impl crate::ui::modal::ModalDialog for UploadDialog {
    fn initial_focus(&self, cx: &App) -> FocusHandle {
        // The comment field is only on screen while reviewing the changes.
        if matches!(self.state, UploadState::Editing) {
            self.comment.read(cx).focus_handle(cx)
        } else {
            self.focus_handle.clone()
        }
    }
}

impl Focusable for UploadDialog {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl UploadDialog {
    /// The validator's verdict: nothing at all when it has nothing to say
    /// about the changes, a discreet line when it found no problems, and
    /// otherwise the counts, a note on what blocks and a button that opens
    /// the list in the side panel (the list itself is not shown here).
    fn render_validation(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let muted = cx.theme().muted_foreground;
        let report = &self.validation;
        if !report.checked_changes {
            return div().into_any_element();
        }
        if report.is_empty() {
            return Label::new(summary_text(report))
                .text_size(muted_text_size())
                .text_color(muted)
                .into_any_element();
        }
        let theme = cx.theme().clone();
        let (headline_color, note) = if report.has_errors() {
            (theme.danger, tr!("validator.blocked"))
        } else {
            (theme.warning, tr!("validator.warnings_note"))
        };
        v_flex()
            .gap_1()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        Label::new(summary_text(report))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(headline_color),
                    )
                    .child(
                        Button::new("upload-show-findings")
                            .small()
                            .label(tr!("validator.show_in_panel"))
                            .on_click(cx.listener(|this, _, _w, cx| {
                                this.press_show_in_panel(cx);
                            })),
                    ),
            )
            .child(
                Label::new(note)
                    .text_size(muted_text_size())
                    .text_color(muted),
            )
            .into_any_element()
    }
}

impl UploadDialog {
    /// "Over the limit" or "n / 255" under a text field, as the text needs.
    fn length_note(&self, text: &str, cx: &Context<Self>) -> Option<gpui::AnyElement> {
        let count = value_chars(text);
        if count > MAX_VALUE_CHARS {
            Some(
                Label::new(tr!(
                    "dialog.upload.too_long",
                    count = count,
                    max = MAX_VALUE_CHARS
                ))
                .text_size(muted_text_size())
                .text_color(cx.theme().danger)
                .into_any_element(),
            )
        } else if count >= MAX_VALUE_CHARS - 40 {
            Some(
                Label::new(tr!(
                    "dialog.upload.chars_used",
                    count = count,
                    max = MAX_VALUE_CHARS
                ))
                .text_size(muted_text_size())
                .text_color(cx.theme().muted_foreground)
                .into_any_element(),
            )
        } else {
            None
        }
    }

    /// The comment field, with a "Recent" button beside it (when there are
    /// recent comments) that opens the list to pick one from.
    fn render_comment(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = cx.theme().clone();
        let mut field_row = div().flex().flex_row().items_center().gap_1().child(
            div()
                .flex_1()
                .min_w(gpui::px(0.0))
                .child(Input::new(&self.comment)),
        );
        if !self.recent_comments.is_empty() {
            field_row = field_row.child(
                Button::new("upload-recent-comments")
                    .small()
                    .ghost()
                    .label(tr!("dialog.upload.recent"))
                    .icon(if self.recent_open {
                        IconName::ChevronUp
                    } else {
                        IconName::ChevronDown
                    })
                    .tooltip(tr!("dialog.upload.recent_tooltip"))
                    .on_click(cx.listener(|this, _, _w, cx| this.toggle_recent_comments(cx))),
            );
        }
        let mut column = v_flex()
            .gap_1()
            .child(
                Label::new(tr!("dialog.upload.comment_label"))
                    .text_size(muted_text_size())
                    .text_color(theme.muted_foreground),
            )
            .child(field_row);
        if self.recent_open {
            let mut list = v_flex()
                .id("upload-recent-list")
                .max_h(gpui::px(130.0))
                .overflow_y_scroll()
                .border_1()
                .border_color(theme.border)
                .rounded(theme.radius)
                .bg(theme.background);
            for (index, text) in self.recent_comments.iter().enumerate() {
                list = list.child(
                    div()
                        .flex_none()
                        .px_2()
                        .py_1()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(theme.foreground)
                        .hover(|el| el.bg(theme.accent))
                        .cursor_pointer()
                        .child(text.clone())
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |this, _ev, window, cx| {
                                this.pick_recent_comment(index, window, cx);
                            }),
                        ),
                );
            }
            column = column.child(list);
        }
        if let Some(note) = self.length_note(self.comment.read(cx).value().as_ref(), cx) {
            column = column.child(note);
        }
        column.into_any_element()
    }

    /// Sources (with quick-add buttons), the imagery that will be recorded
    /// and the review request: what goes beyond the comment.
    fn render_extras(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = cx.theme().clone();
        let source_text = self.source.read(cx).value().to_string();

        let mut chips = div().flex().flex_row().flex_wrap().gap_1();
        for (index, chip) in SOURCE_CHIPS.iter().copied().enumerate() {
            chips = chips.child(
                Button::new(SharedString::from(format!("upload-source-chip-{index}")))
                    .small()
                    .outline()
                    .label(chip)
                    .selected(source_has_value(&source_text, chip))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.press_source_chip(chip, window, cx)
                    })),
            );
        }
        let mut column = v_flex()
            .gap_1()
            .child(
                Label::new(tr!("dialog.upload.source_label"))
                    .text_size(muted_text_size())
                    .text_color(theme.muted_foreground),
            )
            .child(Input::new(&self.source))
            .child(chips);
        if let Some(note) = self.length_note(&source_text, cx) {
            column = column.child(note);
        }

        if !self.imagery.is_empty() {
            let (text, button_label) = if self.imagery_cleared {
                (
                    tr!("dialog.upload.imagery_cleared"),
                    tr!("dialog.upload.imagery_include"),
                )
            } else {
                let recorded = self
                    .changeset_tags(cx)
                    .get("imagery_used")
                    .unwrap_or_default()
                    .replace(';', "; ");
                (
                    tr!("dialog.upload.imagery_used", names = recorded),
                    tr!("dialog.upload.imagery_clear"),
                )
            };
            let cleared = self.imagery_cleared;
            column = column.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w(gpui::px(0.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(muted_text_size())
                            .text_color(theme.muted_foreground)
                            .child(text),
                    )
                    .child(
                        Button::new("upload-imagery-toggle")
                            .small()
                            .ghost()
                            .label(button_label)
                            .on_click(cx.listener(move |this, _, _w, cx| {
                                this.set_imagery_cleared(!cleared, cx)
                            })),
                    ),
            );
        }

        column = column.child(
            Checkbox::new("upload-review-requested")
                .label(tr!("dialog.upload.review_requested"))
                .text_size(crate::ui::style::body_text_size())
                .checked(self.review_requested)
                .on_click(cx.listener(|this, checked: &bool, _w, cx| {
                    this.set_review_requested(*checked, cx)
                })),
        );
        column.into_any_element()
    }
}

impl Render for UploadDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let comment_empty = self.comment.read(cx).value().trim().is_empty();
        let in_flight = self.state.is_busy();

        let mut summary_list = v_flex().gap_1();
        if self.summaries.iter().all(|s| s.is_empty()) {
            summary_list =
                summary_list.child(Label::new(tr!("dialog.upload.no_changes")).text_color(muted));
        } else {
            for s in self.summaries.iter().filter(|s| !s.is_empty()) {
                summary_list =
                    summary_list.child(Label::new(s.describe()).text_color(cx.theme().foreground));
            }
        }

        let mut body = v_flex()
            .gap_3()
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        Label::new(tr!("dialog.upload.pending_changes"))
                            .text_size(muted_text_size())
                            .text_color(muted),
                    )
                    .child(summary_list),
            )
            .child(self.render_comment(cx))
            .child(self.render_extras(cx));

        let busy_row = |label: SharedString| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .text_color(cx.theme().foreground)
                .child(Spinner::new().small())
                .child(Label::new(label))
        };
        match &self.state {
            UploadState::Editing => {
                if self.changesets > 1 {
                    body = body.child(
                        Label::new(tr_count!("dialog.upload.large", self.changesets))
                            .text_color(cx.theme().foreground),
                    );
                }
                if let Some(notice) = &self.notice {
                    body = body.child(Label::new(notice.clone()).text_color(cx.theme().foreground));
                }
                body = body.child(self.render_validation(cx));
                if self.preview {
                    body = body.child(
                        Label::new(tr!("dialog.upload.preview_note"))
                            .text_size(muted_text_size())
                            .text_color(muted),
                    );
                }
            }
            UploadState::InFlight(handle) => {
                body = body.child(busy_row(handle.snapshot().label()));
            }
            UploadState::Resolving(label) => {
                body = body.child(busy_row(label.clone()));
            }
            UploadState::Failed(failure) => {
                let unknown = failure.kind == FailureKind::OutcomeUnknown;
                let title = if unknown {
                    tr!("dialog.upload.unknown_title")
                } else {
                    tr!("dialog.upload.failed")
                };
                let mut failed = v_flex()
                    .gap_2()
                    .child(
                        Label::new(title)
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(cx.theme().danger),
                    )
                    .child(Label::new(failure.message.clone()).text_color(cx.theme().danger));
                if let Some((done, total)) = self.partial.filter(|&(done, _)| done > 0) {
                    failed = failed.child(
                        Label::new(tr!("dialog.upload.partial", done = done, total = total))
                            .text_color(cx.theme().foreground),
                    );
                }
                if unknown {
                    failed = failed.child(
                        Label::new(tr!("dialog.upload.unknown_hint"))
                            .text_size(muted_text_size())
                            .text_color(muted),
                    );
                    if self.in_flight > 0 {
                        failed = failed.child(
                            Button::new("upload-select-in-flight")
                                .label(tr_count!("dialog.upload.select_in_flight", self.in_flight))
                                .small()
                                .on_click(cx.listener(|this, _, _w, cx| {
                                    this.press_select_in_flight(cx);
                                })),
                        );
                    }
                }
                if let Some(view) = &failure.conflict {
                    if let Some(hint) = view.hint() {
                        failed = failed.child(
                            Label::new(hint)
                                .text_size(muted_text_size())
                                .text_color(muted),
                        );
                    }
                    let actions = view.actions();
                    if !actions.is_empty() {
                        let mut row = div().flex().flex_row().flex_wrap().gap_2();
                        for action in actions {
                            row = row.child(
                                Button::new(SharedString::from(format!(
                                    "upload-conflict-{action:?}"
                                )))
                                .label(action.label())
                                .small()
                                .on_click(
                                    cx.listener(move |this, _, _w, cx| this.resolve(action, cx)),
                                ),
                            );
                        }
                        failed = failed.child(row);
                    }
                }
                if let Some(error) = &failure.resolve_error {
                    failed = failed.child(Label::new(error.clone()).text_color(cx.theme().danger));
                }
                body = body.child(failed);
            }
        }

        let confirm_label = match self.confirm_button_kind() {
            ConfirmKind::Retry => tr!("dialog.upload.retry"),
            ConfirmKind::UploadAgainAfterCheck => tr!("dialog.upload.retry_after_check"),
            ConfirmKind::UploadAnyway => tr!("validator.upload_anyway"),
            ConfirmKind::Upload => tr!("dialog.upload.confirm"),
        };
        let footer = modal::footer_buttons(
            Button::new("upload-cancel")
                .label(tr!("dialog.cancel"))
                .disabled(in_flight)
                .on_click(cx.listener(|this, _, _w, cx| this.cancel(cx))),
            Button::new("upload-confirm")
                .primary()
                .label(confirm_label)
                .disabled(!self.can_upload(comment_empty, cx))
                .on_click(cx.listener(|this, _, _w, cx| this.upload(cx))),
        );

        // The body scrolls when the window is too short for it, so the title
        // and the buttons stay on screen.
        let frame = modal::card(cx, gpui::px(420.0), tr!("dialog.upload.title"), body)
            .scroll_body(
                "upload-body",
                window.viewport_size().height - gpui::px(170.0),
            )
            .footer(footer)
            .build();

        modal::scrim(&self.focus_handle, cx.listener(Self::on_key_down), frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::selection::FeatureKind;

    #[test]
    fn confirm_label_follows_the_findings() {
        // No findings.
        assert_eq!(confirm_kind(None, 0, 0), ConfirmKind::Upload);
        // Warnings only: allowed, "anyway".
        assert_eq!(confirm_kind(None, 0, 3), ConfirmKind::UploadAnyway);
        // Errors only: blocked, plain "Upload".
        assert_eq!(confirm_kind(None, 2, 0), ConfirmKind::Upload);
        // Errors and warnings: still blocked, plain "Upload".
        assert_eq!(confirm_kind(None, 2, 3), ConfirmKind::Upload);
        // A failed attempt offers a retry whatever was found.
        assert_eq!(
            confirm_kind(Some(FailureKind::Other), 0, 0),
            ConfirmKind::Retry
        );
        assert_eq!(
            confirm_kind(Some(FailureKind::Refused), 0, 3),
            ConfirmKind::Retry
        );
    }

    #[test]
    fn keys_do_what_the_state_allows() {
        for failure in [
            None,
            Some(FailureKind::Refused),
            Some(FailureKind::Other),
            Some(FailureKind::OutcomeUnknown),
        ] {
            assert_eq!(key_action(ModalKey::Escape, failure), KeyAction::Cancel);
            assert_eq!(key_action(ModalKey::Other, failure), KeyAction::Ignore);
        }
        assert_eq!(key_action(ModalKey::Enter, None), KeyAction::Upload);
        assert_eq!(
            key_action(ModalKey::Enter, Some(FailureKind::Refused)),
            KeyAction::Upload
        );
        assert_eq!(
            key_action(ModalKey::Enter, Some(FailureKind::Other)),
            KeyAction::Upload
        );
        assert_eq!(
            key_action(ModalKey::Enter, Some(FailureKind::OutcomeUnknown)),
            KeyAction::Ignore,
            "Enter must not retry after an unknown outcome"
        );
    }

    #[test]
    fn an_unknown_outcome_is_never_offered_as_a_plain_retry() {
        for (errors, warnings) in [(0, 0), (0, 3), (2, 0)] {
            assert_eq!(
                confirm_kind(Some(FailureKind::OutcomeUnknown), errors, warnings),
                ConfirmKind::UploadAgainAfterCheck
            );
        }
        assert!(!enter_uploads(Some(FailureKind::OutcomeUnknown)));
        assert!(enter_uploads(Some(FailureKind::Other)));
        assert!(enter_uploads(Some(FailureKind::Refused)));
        assert!(enter_uploads(None));
    }

    #[test]
    fn upload_errors_map_to_failure_kinds() {
        use crate::osm_upload::UploadError;
        let conflict = UploadConflict {
            kind: ConflictKind::Other,
            object: None,
            status: 409,
            message: String::new(),
        };
        assert_eq!(
            failure_kind_of(&UploadError::Conflict(conflict)),
            FailureKind::Refused
        );
        assert_eq!(
            failure_kind_of(&UploadError::OutcomeUnknown {
                changeset_id: 1,
                url: "u".into(),
                detail: "d".into(),
            }),
            FailureKind::OutcomeUnknown
        );
        for other in [
            UploadError::Network("x".into()),
            UploadError::Http {
                status: 400,
                body: String::new(),
            },
            UploadError::Parse("x".into()),
        ] {
            assert_eq!(failure_kind_of(&other), FailureKind::Other);
        }
    }

    #[test]
    fn preview_label_uses_the_same_rule() {
        // The preview only disables the button; it has no label of its own,
        // so errors in a preview read "Upload" and warnings "Upload anyway".
        assert_eq!(confirm_kind(None, 1, 1), ConfirmKind::Upload);
        assert_eq!(confirm_kind(None, 0, 1), ConfirmKind::UploadAnyway);
    }

    #[test]
    fn layer_summary_describe_format() {
        let s = LayerSummary {
            layer_name: "Downtown".to_string(),
            created: 2,
            modified: 1,
            deleted: 0,
        };
        assert_eq!(s.describe(), "Downtown: 2 created, 1 modified, 0 deleted");
    }

    fn summary(created: usize) -> LayerSummary {
        LayerSummary {
            layer_name: "L".to_string(),
            created,
            modified: 0,
            deleted: 0,
        }
    }

    #[test]
    fn plan_upload_covers_every_state() {
        // Signed out always gets the sign-in prompt, changes or not.
        assert_eq!(plan_upload(None, &[summary(1)]), UploadPlan::SignIn);
        assert_eq!(plan_upload(None, &[]), UploadPlan::SignIn);
        // Signed in: no layers / no changes -> message; changes -> dialog.
        assert_eq!(plan_upload(Some("me"), &[]), UploadPlan::NothingToUpload);
        assert_eq!(
            plan_upload(Some("me"), &[summary(0)]),
            UploadPlan::NothingToUpload
        );
        assert_eq!(
            plan_upload(Some("me"), &[summary(0), summary(2)]),
            UploadPlan::ShowDialog
        );
    }

    #[test]
    fn confirm_is_disabled_while_the_upload_is_in_flight() {
        use crate::transfer::{TransferHandle, TransferKind, TransferPhase};
        let handle = TransferHandle::new(TransferKind::Upload, TransferPhase::OpeningChangeset);
        let in_flight = UploadState::InFlight(handle);
        assert!(!in_flight.confirm_enabled(false));
        assert!(!in_flight.can_dismiss());

        assert!(UploadState::Editing.confirm_enabled(false));
        assert!(!UploadState::Editing.confirm_enabled(true));
        assert!(UploadState::Editing.can_dismiss());

        let failed = UploadState::Failed(Failure {
            kind: FailureKind::Other,
            message: "nope".into(),
            conflict: None,
            resolve_error: None,
        });
        assert!(
            failed.confirm_enabled(false),
            "a failed upload can be retried"
        );
        assert!(failed.can_dismiss());

        let resolving = UploadState::Resolving("asking".into());
        assert!(!resolving.confirm_enabled(false));
        assert!(!resolving.can_dismiss());
    }

    fn view(
        kind: ConflictKind,
        object: Option<(FeatureKind, i64)>,
        located: bool,
        deleted_locally: bool,
    ) -> ConflictView {
        ConflictView {
            conflict: UploadConflict {
                kind,
                object,
                status: 409,
                message: String::new(),
            },
            located,
            deleted_locally,
        }
    }

    #[test]
    fn conflict_actions_follow_the_kind_of_conflict() {
        use ConflictAction::*;
        let node = Some((FeatureKind::Node, 12345));
        let mismatch = ConflictKind::VersionMismatch {
            provided: 3,
            server: 4,
        };
        assert_eq!(
            view(mismatch.clone(), node, true, false).actions(),
            vec![KeepMine, UseTheirs, Show]
        );
        // Deleted here, so there is nothing on the map to show.
        assert_eq!(
            view(mismatch.clone(), node, false, true).actions(),
            vec![KeepMine, UseTheirs]
        );
        assert!(view(mismatch, None, false, false).actions().is_empty());

        assert_eq!(
            view(ConflictKind::AlreadyDeleted, node, false, true).actions(),
            vec![DropMyChange]
        );
        // Deleted on the server but edited here: explained, shown, no fix.
        assert_eq!(
            view(ConflictKind::AlreadyDeleted, node, true, false).actions(),
            vec![Show]
        );
        assert_eq!(
            view(ConflictKind::StillInUse { by: vec![] }, node, true, false).actions(),
            vec![Show]
        );
        assert_eq!(
            view(ConflictKind::MissingDependency, node, true, false).actions(),
            vec![Show]
        );
        assert!(view(ConflictKind::Other, None, false, false)
            .actions()
            .is_empty());
    }

    #[test]
    fn layer_summary_is_empty_when_all_zero() {
        let s = LayerSummary {
            layer_name: "L".to_string(),
            created: 0,
            modified: 0,
            deleted: 0,
        };
        assert!(s.is_empty());
        let s2 = LayerSummary {
            layer_name: "L".to_string(),
            created: 1,
            modified: 0,
            deleted: 0,
        };
        assert!(!s2.is_empty());
    }
}
