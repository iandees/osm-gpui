//! File > Save and Save As: writing a data layer back to its `.osm` file.
//!
//! Saving is separate from uploading. The file records pending edits the way
//! JOSM does (see `osm_gpui::osm_export`), so a saved layer still has them to
//! upload, but closing the app no longer loses them.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use gpui::{Context, Window};

use osm_gpui::layers::{osm_layer::OsmLayer, LayerId, MapLayer};
use osm_gpui::osm_file::{Compression, Format, LoadReport};
use osm_gpui::tr;

use crate::{MapViewer, SaveOsmFile, SaveOsmFileAs};

/// What a data layer's file on disk holds.
pub(crate) struct FileSave {
    /// Where Save writes. `None` when the layer's file is not plain OSM XML
    /// (`.pbf`, `.gz`, `.bz2`): Save asks for a new file instead of putting
    /// XML under that name.
    target: Option<PathBuf>,
    /// The layer revision the file matches.
    revision: u64,
    /// Whether the file records pending edits.
    had_edits: bool,
    /// The file is as it was opened, so the next Save keeps a copy of it.
    needs_backup: bool,
}

/// `area.osm` -> `area.osm~`, the name JOSM gives its backups.
fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push("~");
    PathBuf::from(name)
}

/// Replace `path` with `bytes` so that a failure leaves the old file: a
/// temporary sibling, flushed, then renamed over the target. A symlink keeps
/// pointing at its (rewritten) file, and the file keeps its permissions.
fn write_file(path: &Path, bytes: &[u8], backup: bool) -> std::io::Result<()> {
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let existing = std::fs::metadata(&path).ok();
    if backup && existing.is_some() {
        std::fs::copy(&path, backup_path(&path))?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let result = (|| {
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        if let Some(existing) = &existing {
            file.set_permissions(existing.permissions())?;
        }
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, &path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

impl MapViewer {
    /// Record that layer `id` was just opened from `path`.
    pub(crate) fn note_opened_file(&mut self, id: LayerId, path: &Path, report: &LoadReport) {
        let Some(layer) = self.layer_manager.find_layer(id).and_then(|l| l.as_osm()) else {
            return;
        };
        let plain_xml = report.format == Format::Xml && report.compression == Compression::None;
        let save = FileSave {
            target: plain_xml.then(|| path.to_path_buf()),
            revision: layer.edit_revision(),
            had_edits: layer.is_modified(),
            needs_backup: plain_xml,
        };
        self.file_saves.insert(id, save);
    }

    /// The file Save writes layer `id` to without asking.
    pub(crate) fn save_target(&self, id: LayerId) -> Option<&Path> {
        self.file_saves.get(&id)?.target.as_deref()
    }

    /// Whether closing the app would lose work in `layer`: edits that are in
    /// no file, or a file that no longer matches the layer and records edits
    /// (which reopening it would bring back).
    pub(crate) fn has_unsaved_work(&self, layer: &OsmLayer) -> bool {
        match self.file_saves.get(&layer.id()) {
            Some(save) if save.revision == layer.edit_revision() => false,
            Some(save) => layer.is_modified() || save.had_edits,
            None => layer.is_modified(),
        }
    }

    /// The layer Save writes: the active data layer, or with none active the
    /// first one holding data.
    fn layer_to_save(&self) -> Option<&OsmLayer> {
        self.active_layer
            .and_then(|id| self.layer_manager.find_layer(id))
            .into_iter()
            .chain(self.layer_manager.layers().iter().map(|l| l.as_ref()))
            .filter_map(|l| l.as_osm())
            .find(|l| l.get_osm_data().is_some())
    }

    pub(crate) fn on_save_osm_file(
        &mut self,
        _: &SaveOsmFile,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.save_layer(false, cx);
    }

    pub(crate) fn on_save_osm_file_as(
        &mut self,
        _: &SaveOsmFileAs,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.save_layer(true, cx);
    }

    /// Save the layer to its file, asking for one first if it has none or
    /// `choose` is set.
    fn save_layer(&mut self, choose: bool, cx: &mut Context<Self>) {
        // One at a time: an older write must not land after a newer one.
        if self.save_in_progress {
            return;
        }
        let Some((id, name)) = self.layer_to_save().map(|l| (l.id(), l.name().to_string())) else {
            self.set_status(tr!("status.no_data_to_save"));
            cx.notify();
            return;
        };
        let known = self.save_target(id).map(Path::to_path_buf);
        if let Some(path) = known.filter(|_| !choose) {
            self.write_layer(id, path, cx);
            return;
        }
        self.save_in_progress = true;
        cx.spawn(async move |this, cx| {
            let file = rfd::AsyncFileDialog::new()
                .add_filter(tr!("menu.open_dialog.osm_files").as_ref(), &["osm"])
                .set_title(tr!("menu.save_dialog.title").as_ref())
                .set_file_name(format!("{name}.osm"))
                .save_file()
                .await;
            let _ = this.update(cx, |this, cx| {
                this.save_in_progress = false;
                if let Some(file) = file {
                    this.write_layer(id, file.path().to_path_buf(), cx);
                }
            });
        })
        .detach();
    }

    /// Write layer `id` to `path` in the background and, once it is there,
    /// make `path` the file Save writes to.
    pub(crate) fn write_layer(&mut self, id: LayerId, path: PathBuf, cx: &mut Context<Self>) {
        let Some((xml, revision, had_edits)) = self
            .layer_manager
            .find_layer(id)
            .and_then(|l| l.as_osm())
            .and_then(|l| Some((l.export_xml()?, l.edit_revision(), l.is_modified())))
        else {
            return;
        };
        let backup = self
            .file_saves
            .get(&id)
            .is_some_and(|s| s.needs_backup && s.target.as_ref() == Some(&path));
        self.save_in_progress = true;
        let write_path = path.clone();
        let write = cx
            .background_executor()
            .spawn(async move { write_file(&write_path, xml.as_bytes(), backup) });
        cx.spawn(async move |this, cx| {
            let result = write.await;
            let _ = this.update(cx, |this, cx| {
                this.save_in_progress = false;
                match result {
                    Ok(()) => {
                        this.set_status(tr!("status.saved", path = path.display()));
                        this.file_saves.insert(
                            id,
                            FileSave {
                                target: Some(path),
                                revision,
                                had_edits,
                                needs_backup: false,
                            },
                        );
                    }
                    Err(e) => this.set_status(tr!("status.save_failed", error = e)),
                }
                cx.notify();
            });
        })
        .detach();
    }
}
