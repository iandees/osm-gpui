//! The app's side of opening an OSM data file (`.osm`, `.osm.pbf`,
//! `.osm.bz2`, `.osm.gz`; see `osm_gpui::osm_file`): progress and Cancel in
//! the status bar, reading and layer construction on background threads, and
//! the status line afterwards.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::Context;

use osm_gpui::layers::{osm_layer::OsmLayer, LayerId};
use osm_gpui::osm::OsmData;
use osm_gpui::osm_file::{self, LoadReport, OpenError};
use osm_gpui::style::Stylesheet;
use osm_gpui::tr;
use osm_gpui::transfer::{TransferHandle, TransferKind, TransferPhase};

use crate::{with_map_viewer, MapViewer};

/// How long a file waits for another transfer before looking again.
const BUSY_RETRY: Duration = Duration::from_millis(250);
/// Give up waiting for the transfer slot after this many retries (10 min).
const BUSY_RETRIES: usize = 2400;

/// A layer name from a file name: `area.osm.pbf` -> `area`.
fn layer_stem(path: &Path) -> String {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("OSM");
    match stem
        .strip_suffix(".osm")
        .or_else(|| stem.strip_suffix(".OSM"))
    {
        Some(rest) if !rest.is_empty() => rest.to_string(),
        _ => stem.to_string(),
    }
}

/// Read the OSM data file at `path` into a new layer; `file_name` is for
/// messages.
pub(crate) async fn open_osm_data(path: PathBuf, file_name: String, cx: &mut gpui::AsyncApp) {
    let stem = layer_stem(&path);

    // One transfer at a time: a second file (a multi-file drop) waits for
    // the first.
    let mut handle = None;
    for _ in 0..BUSY_RETRIES {
        let mut got = None;
        cx.update(|cx| with_map_viewer(cx, |v, cx| got = v.begin_open(cx)));
        if got.is_some() {
            handle = got;
            break;
        }
        cx.background_executor().timer(BUSY_RETRY).await;
    }
    let Some(handle) = handle else { return };

    let read_handle = handle.clone();
    let read_path = path.clone();
    let loaded = cx
        .background_executor()
        .spawn(async move { osm_file::load(&read_path, Some(&read_handle)) })
        .await;

    let loaded = match loaded {
        Ok(loaded) => loaded,
        Err(e) => {
            cx.update(|cx| {
                with_map_viewer(cx, |v, cx| v.finish_open_failed(&handle, &path, e, cx))
            });
            return;
        }
    };

    // Ids, names and the stylesheet come from the UI thread; the layer's
    // indexes and caches (the slow part for a big file) are built here.
    handle.set_phase(TransferPhase::BuildingLayer);
    let mut prepared = None;
    cx.update(|cx| with_map_viewer(cx, |v, _| prepared = Some(v.prepare_open_layer(&stem))));
    let Some((layer_id, layer_name, sheet)) = prepared else {
        return;
    };
    let osm_file::LoadedFile {
        data,
        edits,
        report,
    } = loaded;
    let data = Arc::new(data);
    let build_data = data.clone();
    let layer = cx
        .background_executor()
        .spawn(async move {
            OsmLayer::new_with_edits_styled(layer_id, layer_name, build_data, &edits, sheet)
        })
        .await;

    cx.update(|cx| {
        with_map_viewer(cx, |v, cx| {
            v.finish_open(&handle, &path, &file_name, layer, data, report, cx)
        })
    });
}

impl MapViewer {
    /// Claim the transfer slot for opening `file_name`; `None` while another
    /// transfer is running.
    fn begin_open(&mut self, cx: &mut Context<Self>) -> Option<TransferHandle> {
        if self.transfer.is_some() {
            return None;
        }
        let handle = TransferHandle::new(TransferKind::Open, TransferPhase::OpeningFile);
        self.status_message = None;
        self.transfer = Some(handle.clone());
        self.poll_transfer(handle.clone(), cx);
        cx.notify();
        Some(handle)
    }

    pub(crate) fn prepare_open_layer(&mut self, stem: &str) -> (LayerId, String, Arc<Stylesheet>) {
        (
            self.layer_manager.alloc_id(),
            self.layer_manager.unique_name(stem),
            osm_gpui::style::custom::active_stylesheet(),
        )
    }

    fn finish_open_failed(
        &mut self,
        handle: &TransferHandle,
        path: &Path,
        error: OpenError,
        cx: &mut Context<Self>,
    ) {
        if self.transfer.as_ref().is_some_and(|t| t.is_same(handle)) {
            self.transfer = None;
        }
        let message = match error {
            OpenError::Cancelled => tr!("open_file.cancelled"),
            other => tr!(
                "status.open_failed",
                path = path.display(),
                error = other.to_string()
            ),
        };
        self.set_status(message);
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_open(
        &mut self,
        handle: &TransferHandle,
        path: &Path,
        file_name: &str,
        layer: OsmLayer,
        data: Arc<OsmData>,
        report: LoadReport,
        cx: &mut Context<Self>,
    ) {
        if self.transfer.as_ref().is_some_and(|t| t.is_same(handle)) {
            self.transfer = None;
        }
        let layer_id = osm_gpui::layers::MapLayer::id(&layer);
        self.layer_manager.add_layer(Box::new(layer));
        if self.active_layer.is_none() {
            self.active_layer = Some(layer_id);
        }
        if !self.first_dataset_fitted {
            self.fit_to_osm_data(&data);
            self.first_dataset_fitted = true;
        }
        self.note_last_layer_source(path);
        self.note_opened_file(layer_id, path, &report);
        self.data_generation += 1;
        let mut message = tr!(
            "open_file.opened",
            name = file_name,
            nodes = osm_gpui::limits::group_digits(report.nodes),
            ways = osm_gpui::limits::group_digits(report.ways),
            relations = osm_gpui::limits::group_digits(report.relations)
        )
        .to_string();
        if report.unversioned > 0 {
            message.push(' ');
            message.push_str(&tr!("open_file.unversioned", count = report.unversioned));
        }
        self.set_status(message);
        cx.notify();
    }
}
