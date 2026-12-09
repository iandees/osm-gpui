//! Checking for a newer osm-gpui and installing it in place: the
//! `MapViewer` side of `osm_gpui::update`.
//!
//! One check runs at startup (unless turned off in Settings) and only says so
//! in the status bar when a newer release exists. Help > Check for Updates
//! (the app menu on macOS) opens a dialog that shows the same answer and, for
//! an available release, offers "Install and Restart": download with
//! progress, verify the checksum, swap the install, start the new version and
//! quit. Nothing is installed without that click.
//!
//! Installing restarts the app, so it is refused while any layer has unsaved
//! edits (a clean quit also deletes that run's autosaves, which would lose
//! them).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use gpui::{AppContext as _, Context, Window};
use osm_gpui::tr;
use osm_gpui::ui::update_dialog::{DialogEvent, UpdateDialog, UpdateStatus};
use osm_gpui::update::{self, Outcome};

use crate::MapViewer;

/// How a running download and install looks from the UI thread.
#[derive(Default)]
pub(crate) struct Transfer {
    done: AtomicU64,
    /// 0 when the server did not say.
    total: AtomicU64,
    /// Downloaded; unpacking and swapping.
    installing: AtomicBool,
    /// The user closed the dialog: stop at the next chunk.
    cancel: AtomicBool,
}

#[derive(Default)]
pub(crate) struct UpdateState {
    started: bool,
    /// The newest release a check found, when it is newer than this one.
    known: Option<Outcome>,
    /// A download or install in progress.
    transfer: Option<Arc<Transfer>>,
}

impl MapViewer {
    /// Once, from the first frame: tidy what an earlier update left, then
    /// look for a newer release unless that is turned off.
    pub(crate) fn start_update_check(&mut self, cx: &mut Context<Self>) {
        if self.app_update.started {
            return;
        }
        self.app_update.started = true;
        if !crate::may_persist_settings() || !osm_gpui::settings_store::snapshot().check_for_updates
        {
            return;
        }
        update::clean_up_after_update();
        self.run_update_check(true, cx);
    }

    /// Ask GitHub in the background. `quiet` (the startup check): failures
    /// and "up to date" say nothing, and a newer release goes in the status
    /// bar.
    fn run_update_check(&mut self, quiet: bool, cx: &mut Context<Self>) {
        let http = self.http.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { update::check(http.as_ref(), osm_gpui::version::VERSION) })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(outcome) => {
                        this.app_update.known = match &outcome {
                            Outcome::UpToDate => None,
                            other => Some(other.clone()),
                        };
                        if quiet {
                            if let Outcome::Available(r) = &outcome {
                                this.set_status(tr!(
                                    "status.update_available",
                                    version = r.version.clone()
                                ));
                            }
                        } else {
                            let status = this.update_status(cx);
                            this.set_update_status(status, cx);
                        }
                    }
                    Err(e) => {
                        eprintln!("update check failed: {e}");
                        if !quiet {
                            this.set_update_status(UpdateStatus::Failed(e), cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Whether any layer has edits that are not saved or uploaded.
    fn has_unsaved_layers(&self) -> bool {
        self.layer_manager
            .layers()
            .iter()
            .filter_map(|l| l.as_osm())
            .any(|l| l.is_modified())
    }

    /// What the dialog should show for what is known now.
    fn update_status(&self, _cx: &Context<Self>) -> UpdateStatus {
        match &self.app_update.known {
            None => UpdateStatus::UpToDate,
            Some(Outcome::UpToDate) => UpdateStatus::UpToDate,
            Some(Outcome::Available(r)) => UpdateStatus::Available {
                version: r.version.clone(),
                unsaved: self.has_unsaved_layers(),
            },
            Some(Outcome::NoPackage { version, .. }) => UpdateStatus::NoPackage {
                version: version.clone(),
            },
        }
    }

    fn set_update_status(&mut self, status: UpdateStatus, cx: &mut Context<Self>) {
        if let Some(dialog) = &self.dialogs.update_dialog {
            dialog.update(cx, |d, cx| d.set_status(status, cx));
        }
    }

    /// The "Check for Updates…" menu item.
    pub(crate) fn on_check_for_updates(
        &mut self,
        _: &crate::CheckForUpdates,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialogs.update_dialog.is_some() {
            return;
        }
        // A release the startup check already found needs no second request.
        let (status, check) = match self.app_update.known {
            Some(_) => (self.update_status(cx), false),
            None => (UpdateStatus::Checking, true),
        };
        let dialog = cx.new(|cx| UpdateDialog::new(status, window, cx));
        self.open_dialog(
            |d| &mut d.update_dialog,
            dialog,
            |this, _entity, event: &DialogEvent, cx| this.on_update_dialog_event(event, cx),
            cx,
        );
        if check {
            self.run_update_check(false, cx);
        }
        cx.notify();
    }

    /// Handle one event of the update dialog; whether it is done (closed).
    fn on_update_dialog_event(&mut self, event: &DialogEvent, cx: &mut Context<Self>) -> bool {
        match event {
            DialogEvent::Closed => {
                if let Some(t) = &self.app_update.transfer {
                    // Unpacking and swapping cannot be abandoned half way.
                    if t.installing.load(Ordering::Relaxed) {
                        return false;
                    }
                    t.cancel.store(true, Ordering::Relaxed);
                }
                return true;
            }
            DialogEvent::Install => {
                if self.has_unsaved_layers() {
                    let status = self.update_status(cx);
                    self.set_update_status(status, cx);
                } else {
                    self.start_update_install(cx);
                }
            }
            DialogEvent::ViewRelease => {
                let url = match &self.app_update.known {
                    Some(Outcome::Available(r)) => Some(r.page_url.clone()),
                    Some(Outcome::NoPackage { page_url, .. }) => Some(page_url.clone()),
                    _ => None,
                };
                if let Some(url) = url {
                    let _ = open::that(url);
                }
            }
            DialogEvent::Retry => {
                self.set_update_status(UpdateStatus::Checking, cx);
                self.run_update_check(false, cx);
            }
        }
        false
    }

    /// Download the known release, install it, start it and quit.
    fn start_update_install(&mut self, cx: &mut Context<Self>) {
        let Some(Outcome::Available(release)) = self.app_update.known.clone() else {
            return;
        };
        if self.app_update.transfer.is_some() {
            return;
        }
        let transfer = Arc::new(Transfer::default());
        self.app_update.transfer = Some(transfer.clone());
        self.set_update_status(
            UpdateStatus::Downloading {
                done: 0,
                total: None,
            },
            cx,
        );

        let http = self.http.clone();
        let worker = transfer.clone();
        let job = cx.background_executor().spawn(async move {
            let bytes = update::download(http.as_ref(), &release, &mut |done, total| {
                worker.done.store(done, Ordering::Relaxed);
                worker.total.store(total.unwrap_or(0), Ordering::Relaxed);
                !worker.cancel.load(Ordering::Relaxed)
            })?;
            worker.installing.store(true, Ordering::Relaxed);
            update::install(&bytes)
        });

        // Show progress while the job runs.
        let watched = transfer.clone();
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(150))
                .await;
            let keep_going = this.update(cx, |this, cx| {
                let current = this
                    .app_update
                    .transfer
                    .as_ref()
                    .is_some_and(|t| Arc::ptr_eq(t, &watched));
                if !current {
                    return false;
                }
                let status = if watched.installing.load(Ordering::Relaxed) {
                    UpdateStatus::Installing
                } else {
                    let total = watched.total.load(Ordering::Relaxed);
                    UpdateStatus::Downloading {
                        done: watched.done.load(Ordering::Relaxed),
                        total: (total > 0).then_some(total),
                    }
                };
                this.set_update_status(status, cx);
                true
            });
            if !matches!(keep_going, Ok(true)) {
                break;
            }
        })
        .detach();

        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |this, cx| {
                this.app_update.transfer = None;
                match result {
                    Ok(installed) => match update::relaunch(&installed) {
                        Ok(()) => cx.quit(),
                        Err(e) => this.set_update_status(UpdateStatus::Failed(e), cx),
                    },
                    // The user closed the dialog; nothing to report.
                    Err(_) if transfer.cancel.load(Ordering::Relaxed) => {}
                    Err(e) => this.set_update_status(UpdateStatus::Failed(e), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }
}
