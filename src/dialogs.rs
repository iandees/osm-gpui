//! The modal dialogs a `MapViewer` can have open, and the requests to open one.

use osm_gpui::ui::{
    about_dialog::AboutDialog, command_palette::CommandPalette,
    custom_imagery_dialog::CustomImageryDialog, delete_layer_dialog::DeleteLayerDialog,
    download_object_dialog::DownloadObjectDialog, esri_layer_dialog::EsriLayerDialog,
    find_dialog::FindDialog, join_live_dialog::JoinLiveDialog, notice_dialog::NoticeDialog,
    nsi_dialog::NsiPresetDialog, opening_hours_dialog::OpeningHoursDialog,
    parallel_dialog::ParallelDialog, pmtiles_dialog::PmtilesDialog,
    preset_picker_dialog::PresetPickerDialog, quit_confirm_dialog::QuitConfirmDialog,
    relation_picker_dialog::RelationPickerDialog, restore_dialog::RestoreDialog,
    revert_changeset_dialog::RevertChangesetDialog, sign_in_dialog::SignInDialog,
    split_way_dialog::SplitWayDialog, terrace_dialog::TerraceDialog, update_dialog::UpdateDialog,
    upload_dialog::UploadDialog,
};

/// Each dialog is `Some` while it is open. `MapViewer::open_modals` lists them
/// all in mount order.
#[derive(Default)]
pub(crate) struct Dialogs {
    pub(crate) custom_imagery_dialog: Option<gpui::Entity<CustomImageryDialog>>,
    /// "Add Map Feature Filter…", while open.
    pub(crate) feature_filter_dialog:
        Option<gpui::Entity<osm_gpui::ui::feature_filter_dialog::FeatureFilterDialog>>,
    /// The Map Features date range, while open.
    pub(crate) date_range_dialog:
        Option<gpui::Entity<osm_gpui::ui::date_range_dialog::DateRangeDialog>>,
    /// Active Esri (ArcGIS REST) layer browser, if open.
    pub(crate) esri_layer_dialog: Option<gpui::Entity<EsriLayerDialog>>,
    pub(crate) pmtiles_dialog: Option<gpui::Entity<PmtilesDialog>>,
    /// Active "unsaved changes" quit-confirmation dialog, if open.
    pub(crate) quit_confirm_dialog: Option<gpui::Entity<QuitConfirmDialog>>,
    pub(crate) delete_layer_dialog: Option<gpui::Entity<DeleteLayerDialog>>,
    /// The question before a Delete removes features from relations.
    pub(crate) relation_delete_dialog:
        Option<gpui::Entity<osm_gpui::ui::layer_protection_dialog::LayerProtectionDialog>>,
    /// The startup offer to restore autosaved layers, if showing.
    pub(crate) restore_dialog: Option<gpui::Entity<RestoreDialog>>,
    /// Edit > Find, while open.
    pub(crate) find_dialog: Option<gpui::Entity<FindDialog>>,
    pub(crate) command_palette: Option<gpui::Entity<CommandPalette>>,
    pub(crate) about_dialog: Option<gpui::Entity<AboutDialog>>,
    /// Check for Updates, while open.
    pub(crate) update_dialog: Option<gpui::Entity<UpdateDialog>>,
    /// Settings, drawn inside the main window, while open.
    pub(crate) settings: Option<gpui::Entity<osm_gpui::ui::settings_window::SettingsWindow>>,
    pub(crate) upload_dialog: Option<gpui::Entity<UploadDialog>>,
    pub(crate) sign_in_dialog: Option<gpui::Entity<SignInDialog>>,
    /// Active "can't do that" notice (an upload refused for a server size
    /// limit), if open.
    pub(crate) notice_dialog: Option<gpui::Entity<NoticeDialog>>,
    /// Set when an edit or an upload met a protected layer; `render` opens
    /// the confirmation (it needs the window) and clears it.
    pub(crate) pending_protection: Option<ProtectionPrompt>,
    /// What the open confirmation is for.
    pub(crate) active_protection: Option<ProtectionPrompt>,
    /// The confirmation of an upload override was given: `render` opens the
    /// upload dialog again.
    pub(crate) reopen_upload: bool,
    /// The confirmation before a protected layer is edited or uploaded.
    pub(crate) layer_protection_dialog:
        Option<gpui::Entity<osm_gpui::ui::layer_protection_dialog::LayerProtectionDialog>>,
    /// The question a Remote Control request asks (read a file, fetch an
    /// address, add data), while one is waiting for an answer.
    pub(crate) remote_consent_dialog:
        Option<gpui::Entity<osm_gpui::ui::remote_consent_dialog::RemoteConsentDialog>>,
    /// Dialogs asked for by something with no `Window`; `render` opens them
    /// (see [`PendingOpen`]) and empties the queue.
    pub(crate) pending_opens: Vec<PendingOpen>,
    pub(crate) relation_picker_dialog: Option<gpui::Entity<RelationPickerDialog>>,
    pub(crate) parallel_dialog: Option<gpui::Entity<ParallelDialog>>,
    /// What the parallel-way dialog was last submitted with, offered again
    /// next time (this session only).
    pub(crate) parallel_params: osm_gpui::parallel::ParallelParams,
    pub(crate) terrace_dialog: Option<gpui::Entity<TerraceDialog>>,
    /// The part count the terrace dialog was last submitted with.
    pub(crate) terrace_parts: usize,
    pub(crate) revert_dialog: Option<gpui::Entity<RevertChangesetDialog>>,
    pub(crate) download_object_dialog: Option<gpui::Entity<DownloadObjectDialog>>,
    /// File > Live Session > "Join Live Session…", if open.
    pub(crate) join_live_dialog: Option<gpui::Entity<JoinLiveDialog>>,
    /// Active NSI preset search dialog, if open.
    pub(crate) nsi_dialog: Option<gpui::Entity<NsiPresetDialog>>,
    /// Active "change feature type" preset picker dialog, if open.
    pub(crate) preset_picker_dialog: Option<gpui::Entity<PresetPickerDialog>>,
    /// The editor opened from an hours field's button, if open.
    pub(crate) opening_hours_dialog: Option<gpui::Entity<OpeningHoursDialog>>,
    /// Active "which part keeps the history" dialog, if open.
    pub(crate) split_way_dialog: Option<gpui::Entity<SplitWayDialog>>,
    /// The spot the context menu's "Split Way Here" would split at, set when
    /// the menu opens and used for the dialog's answer.
    pub(crate) split_target: Option<SplitTarget>,
}

/// A dialog something asked to open but could not, for lack of a `Window`
/// (a menu action, a script, a background task). `MapViewer::render` drains
/// [`Dialogs::pending_opens`] and opens each one.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PendingOpen {
    /// "Add to Relation…".
    RelationPicker,
    /// "Create Parallel Way…".
    Parallel,
    /// "Terrace…".
    Terrace,
    /// File > "Revert Changeset…", with what a script asked it to be answered
    /// with.
    Revert(Option<String>),
    /// File > "Download Object…", with what a script asked it to be answered
    /// with.
    DownloadObject(Option<String>),
    /// File > Live Session > "Join Live Session…", with the link to start
    /// with (one found on the clipboard).
    JoinLive(Option<String>),
    /// A notice (title, message) a background task wants shown.
    Notice(String, String),
    /// Ask before a Delete or Delete Way Segment (the action id) that changes
    /// these relations (their display names).
    ConfirmRelationDelete(&'static str, Vec<String>),
}

impl Dialogs {
    /// Queue `open` for the next `render`. A dialog already asked for is not
    /// queued twice.
    pub(crate) fn request(&mut self, open: PendingOpen) {
        if !self.pending_opens.contains(&open) {
            self.pending_opens.push(open);
        }
    }

    /// Whether `open` is waiting for the next `render`.
    #[cfg(test)]
    pub(crate) fn is_pending(&self, open: &PendingOpen) -> bool {
        self.pending_opens.contains(open)
    }
}

/// What a protected layer's confirmation is about.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ProtectionPrompt {
    /// Editing the locked layer.
    Edit(osm_gpui::layers::LayerId),
    /// Uploading these layers' changes.
    Upload(Vec<osm_gpui::layers::LayerId>),
}

/// A spot on a way to split it at: on the segment that starts at node
/// `segment`, at `at`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SplitTarget {
    pub(crate) layer_id: osm_gpui::layers::LayerId,
    pub(crate) way: osm_gpui::ids::WayId,
    pub(crate) segment: usize,
    pub(crate) at: osm_gpui::coordinates::LatLon,
}
