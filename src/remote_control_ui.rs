//! The app side of JOSM Remote Control (see `osm_gpui::remote_control` for
//! the server, the protocol and the consent rules): carrying out the commands
//! the listener thread queues, on the main thread, and showing the question a
//! request that needs the user's consent asks.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use gpui::{App, AppContext as _, Context, Window};

use osm_gpui::coordinates::{GeoBounds, LatLon};
use osm_gpui::ids::{NodeId, RelationId, WayId};
use osm_gpui::layers::osm_layer::OsmLayer;
use osm_gpui::osm::OsmData;
use osm_gpui::osm_file::LoadedFile;
use osm_gpui::remote_control::consent::{Answer, Broker};
use osm_gpui::remote_control::files::{self, ImportError, Imported};
use osm_gpui::remote_control::params::{self, ImageryKind, ImagerySpec, TagChange};
use osm_gpui::remote_control::{
    Command, CommandQueue, Extras, Gate, LayerTarget, ObjRef, Select, ZoomMode,
};
use osm_gpui::selection::{FeatureKind, FeatureRef};
use osm_gpui::transfer::{TransferHandle, TransferKind, TransferPhase};
use osm_gpui::ui::remote_consent_dialog::{DialogEvent, RemoteConsentDialog};
use osm_gpui::{auth, osm_api, settings_store, tr};

use crate::selection_actions::{record_edit, refused};
use crate::undo::{EditLabel, UndoableAction};
use crate::{script_harness, with_map_viewer, LayerRequest, MapViewer};

/// What to do once the data a request asked for is on the map.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RemotePending {
    select: Select,
    /// Zoom to the selection when there is one.
    zoom_to_selection: bool,
    addtags: Vec<TagChange>,
    search: Option<String>,
    /// Where the downloaded data goes.
    layer: LayerTarget,
}

impl RemotePending {
    fn new(select: Select, zoom_mode: ZoomMode, extras: &Extras, default_new_layer: bool) -> Self {
        Self {
            select,
            zoom_to_selection: zoom_mode == ZoomMode::Selection,
            addtags: extras.addtags.clone(),
            search: extras.search.clone(),
            layer: extras.layer.target(default_new_layer),
        }
    }
}

static BROKER: OnceLock<Arc<Broker>> = OnceLock::new();

/// The consent broker of the running listener, if there is one.
pub(crate) fn broker() -> Option<&'static Arc<Broker>> {
    BROKER.get()
}

/// Start the listener thread (when this is not a scripted run) and the task
/// that hands its commands to the map window.
pub(crate) fn start(cx: &mut App) {
    if script_harness::script_mode() {
        return;
    }
    let queue = Arc::new(CommandQueue::default());
    let broker = Arc::new(Broker::default());
    let _ = BROKER.set(broker.clone());
    let (wake_tx, mut wake_rx) = futures::channel::mpsc::unbounded::<()>();
    {
        // A question opened or closed: have the window look at it.
        let wake = Mutex::new(wake_tx.clone());
        broker.set_notifier(move || {
            let _ = wake.lock().unwrap().unbounded_send(());
        });
    }
    {
        let queue = queue.clone();
        let wake = Mutex::new(wake_tx);
        let gate = Gate::new(broker.clone(), settings_store::remote_permission_allowed);
        osm_gpui::remote_control::spawn(
            format!("127.0.0.1:{}", osm_gpui::remote_control::PORT),
            || settings_store::snapshot().remote_control,
            move |command| {
                let queued = queue.push(command);
                if queued {
                    let _ = wake.lock().unwrap().unbounded_send(());
                }
                queued
            },
            gate,
        );
    }
    cx.spawn(async move |cx| {
        use futures::StreamExt;
        while wake_rx.next().await.is_some() {
            for command in queue.take() {
                // The setting may have been switched off since the request.
                if !settings_store::snapshot().remote_control {
                    continue;
                }
                cx.update(|cx| {
                    with_map_viewer(cx, |v, cx| v.handle_remote_command(command, cx));
                    cx.activate(true);
                });
            }
            // A question may have opened (show it) or closed (drop it).
            let asking = broker.current().is_some();
            cx.update(|cx| {
                with_map_viewer(cx, |_, cx| cx.notify());
                if asking {
                    cx.activate(true);
                }
            });
        }
    })
    .detach();
}

/// Fetch every requested object from the server into one dataset. Objects the
/// server no longer has (deleted, or never existed) are skipped; an error is
/// returned only when nothing could be fetched.
fn fetch_objects(
    http: &dyn osm_gpui::http::HttpClient,
    base_url: &str,
    token: Option<&str>,
    objects: &[ObjRef],
    relation_members: bool,
) -> Result<OsmData, osm_api::OsmApiError> {
    let mut out = OsmData::default();
    let mut last_error = None;
    let mut fetched_any = false;
    for obj in objects {
        let result = match obj.kind {
            FeatureKind::Relation if relation_members => {
                osm_api::fetch_relation_full_with(http, base_url, token, obj.id)
            }
            kind => osm_api::fetch_element_with(
                http,
                base_url,
                token,
                kind,
                obj.id,
                kind == FeatureKind::Way,
            )
            .map(|e| match e {
                osm_api::ServerElement::Present(data) => data,
                osm_api::ServerElement::Gone => OsmData::default(),
            }),
        };
        match result {
            Ok(data) => {
                fetched_any = true;
                merge_into(&mut out, data);
            }
            Err(osm_api::OsmApiError::Http { status: 404, .. }) => fetched_any = true,
            Err(e) => last_error = Some(e),
        }
    }
    match (fetched_any, last_error) {
        (false, Some(e)) => Err(e),
        _ => Ok(out),
    }
}

/// Add `other`'s objects to `into` (the first copy of an object wins).
fn merge_into(into: &mut OsmData, other: OsmData) {
    for (id, node) in other.nodes {
        into.nodes.entry(id).or_insert(node);
    }
    for (id, way) in other.ways {
        into.ways.entry(id).or_insert(way);
    }
    for relation in other.relations {
        if !into.relations.iter().any(|r| r.id == relation.id) {
            into.relations.push(relation);
        }
    }
}

/// Where a document to open comes from.
enum Source {
    Url(String),
    File(PathBuf),
    Data(String),
}

impl Source {
    /// What the status bar calls it.
    fn describe(&self) -> String {
        match self {
            Source::Url(url) => url.clone(),
            Source::File(path) => path.display().to_string(),
            Source::Data(_) => tr!("status.remote_control.data_source").to_string(),
        }
    }

    /// The layer name when the request gave none.
    fn default_layer_name(&self) -> String {
        match self {
            Source::Url(url) => files::layer_name_from_url(url),
            Source::File(path) => path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(|s| s.strip_suffix(".osm").unwrap_or(s).to_string())
                .unwrap_or_else(|| "OSM".to_string()),
            Source::Data(_) => crate::DOWNLOAD_LAYER_NAME.to_string(),
        }
    }
}

/// Read a document, on a background thread.
fn load_source(
    http: &dyn osm_gpui::http::HttpClient,
    source: Source,
    handle: &TransferHandle,
) -> Result<Imported, ImportError> {
    match source {
        Source::Url(url) => {
            let bytes = files::fetch_limited(http, &url, files::MAX_IMPORT_BYTES, Some(handle))?;
            handle.set_phase(TransferPhase::Reading);
            files::parse_bytes(bytes, &files::name_hint_from_url(&url), Some(handle))
        }
        Source::Data(text) => files::parse_bytes(text.into_bytes(), "", Some(handle)),
        Source::File(path) => {
            // The path the user confirmed must still be where it was.
            match files::resolve_confirmed_path(&path) {
                Ok(again) if again == path => {}
                _ => {
                    return Err(ImportError::Format(
                        tr!("status.remote_control.file_changed").to_string(),
                    ))
                }
            }
            let reference = if osm_gpui::osm_file::is_osm_container_name(&path) {
                None
            } else {
                osm_gpui::reference::sniff_path(&path)
            };
            match reference {
                Some(format) => osm_gpui::reference::load_file(&path, format)
                    .map(Imported::Reference)
                    .map_err(|e| ImportError::Format(e.to_string())),
                None => match osm_gpui::osm_file::load(&path, Some(handle)) {
                    Ok(loaded) => Ok(Imported::Osm(Box::new(loaded))),
                    Err(osm_gpui::osm_file::OpenError::Cancelled) => Err(ImportError::Cancelled),
                    Err(e) => Err(ImportError::Format(e.to_string())),
                },
            }
        }
    }
}

impl MapViewer {
    /// Carry out one request that arrived through Remote Control. Consent, where
    /// the request needed it, was settled before it got here.
    pub(crate) fn handle_remote_command(&mut self, command: Command, cx: &mut Context<Self>) {
        match command {
            Command::Zoom {
                bounds,
                select,
                zoom_mode,
                extras,
            } => {
                self.remote_note_changeset(&extras);
                self.fit_to_extent(bounds);
                let pending = RemotePending::new(select, zoom_mode, &extras, false);
                self.finish_remote_pending(pending);
                cx.notify();
            }
            Command::LoadAndZoom {
                bounds,
                select,
                zoom_mode,
                extras,
            } => {
                self.remote_note_changeset(&extras);
                let pending = RemotePending::new(select, zoom_mode, &extras, false);
                self.remote_load_and_zoom(bounds, pending, cx)
            }
            Command::LoadObject {
                objects,
                relation_members,
                extras,
            } => {
                self.remote_note_changeset(&extras);
                // The loaded objects are what gets selected and shown.
                let pending = RemotePending::new(
                    Select {
                        objects: objects.clone(),
                        keep_current: false,
                    },
                    ZoomMode::Selection,
                    &extras,
                    false,
                );
                self.remote_load_objects(objects, relation_members, pending, cx)
            }
            Command::Import { url, extras } => {
                self.remote_note_changeset(&extras);
                self.remote_open(Source::Url(url), extras, cx)
            }
            Command::OpenFile { path, extras } => {
                self.remote_note_changeset(&extras);
                self.remote_open(Source::File(path), extras, cx)
            }
            Command::LoadData { data, extras } => {
                self.remote_note_changeset(&extras);
                self.remote_open(Source::Data(data), extras, cx)
            }
            Command::Imagery(spec) => self.remote_add_imagery(spec, cx),
            Command::AddNode { lat, lon, tags } => self.remote_add_node(lat, lon, tags, cx),
            Command::AddWay { points, tags } => self.remote_add_way(points, tags, cx),
        }
    }

    /// Remember what the request suggests for the changeset, for the upload
    /// dialog.
    fn remote_note_changeset(&mut self, extras: &Extras) {
        if !extras.changeset.is_empty() {
            self.remote_changeset = Some(extras.changeset.clone());
        }
    }

    /// The changeset comment a request suggested, hashtags included.
    pub(crate) fn remote_changeset_comment(&self) -> Option<String> {
        self.remote_changeset
            .as_ref()
            .and_then(|h| h.comment_with_hashtags())
    }

    /// The name of the new layer a Remote Control download goes into, when it
    /// is to get one.
    pub(crate) fn remote_new_layer_name(&self) -> Option<String> {
        match &self.remote_pending.as_ref()?.layer {
            LayerTarget::New(name) => Some(
                name.clone()
                    .unwrap_or_else(|| crate::DOWNLOAD_LAYER_NAME.to_string()),
            ),
            LayerTarget::Active => None,
        }
    }

    fn remote_load_and_zoom(
        &mut self,
        bounds: GeoBounds,
        pending: RemotePending,
        cx: &mut Context<Self>,
    ) {
        self.fit_to_extent(bounds);
        if self.transfer.is_none() {
            self.remote_pending = Some(pending);
            self.request_download_of(bounds, cx);
            if self.transfer.is_none() {
                // Refused (area too large, server offline): the status bar
                // says why; nothing will arrive to select.
                self.remote_pending = None;
            }
        } else {
            self.set_status(tr!("transfer.busy"));
        }
        cx.notify();
    }

    fn remote_load_objects(
        &mut self,
        objects: Vec<ObjRef>,
        relation_members: bool,
        pending: RemotePending,
        cx: &mut Context<Self>,
    ) {
        if self.transfer.is_some() {
            self.set_status(tr!("transfer.busy"));
            cx.notify();
            return;
        }
        let progress = TransferHandle::new(TransferKind::Download, TransferPhase::Requesting);
        self.transfer = Some(progress.clone());
        self.poll_transfer(progress, cx);
        self.set_status(tr!("status.remote_control.loading", count = objects.len()));
        cx.notify();

        let http = self.http.clone();
        let base_url = settings_store::api_base_url();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let token = auth::fresh_token_if_loaded(
                        http.as_ref(),
                        &auth::oauth_base_for(&base_url),
                    )
                    .map(|t| t.access_token);
                    fetch_objects(
                        http.as_ref(),
                        &base_url,
                        token.as_deref(),
                        &objects,
                        relation_members,
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(data) if !data.nodes.is_empty() || !data.relations.is_empty() => {
                    this.remote_pending = Some(pending);
                    this.apply_download_off_thread(data, cx);
                }
                Ok(_) => {
                    this.transfer = None;
                    this.set_status(tr!("status.remote_control.none_found"));
                    cx.notify();
                }
                Err(e) => {
                    this.transfer = None;
                    this.set_status(tr!("status.remote_control.failed", detail = e.to_string()));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Called when a download has landed: do what a Remote Control request
    /// asked for with it.
    pub(crate) fn apply_remote_pending(&mut self) {
        if let Some(pending) = self.remote_pending.take() {
            self.finish_remote_pending(pending);
        }
    }

    /// Select (by `select`, or by the search, which wins), tag the selection
    /// and zoom to it.
    fn finish_remote_pending(&mut self, pending: RemotePending) {
        if let Some(query) = &pending.search {
            match self.apply_find(query, osm_gpui::search::SearchMode::Replace) {
                Ok(0) => self.set_status(tr!("status.remote_control.search_none")),
                Ok(_) => {}
                Err(e) => self.set_status(tr!(
                    "status.remote_control.search_failed",
                    detail = e.to_string()
                )),
            }
        } else if !pending.select.is_empty() {
            self.select_remote_objects(&pending.select);
        }
        if !pending.addtags.is_empty() {
            self.remote_apply_tags(&pending.addtags);
        }
        if pending.zoom_to_selection && !self.selected.is_empty() {
            let selected = self.selected.clone();
            self.fit_to_features(&selected);
        }
    }

    /// Select those of `select` that the active layer holds (and what is
    /// selected now, for `currentselection`).
    fn select_remote_objects(&mut self, select: &Select) {
        let Some(layer_id) = self.active_layer else {
            return;
        };
        let Some(editable) = self
            .layer_manager
            .find_layer(layer_id)
            .and_then(|l| l.as_editable())
        else {
            return;
        };
        let mut held: Vec<FeatureRef> = select
            .objects
            .iter()
            .filter(|o| match o.kind {
                FeatureKind::Node => editable.node_lat_lon(NodeId(o.id)).is_some(),
                FeatureKind::Way => editable.way_node_ids(WayId(o.id)).is_some(),
                FeatureKind::Relation => editable.relation(RelationId(o.id)).is_some(),
            })
            .map(|o| FeatureRef {
                layer_id,
                kind: o.kind,
                id: o.id,
            })
            .collect();
        if select.keep_current {
            for f in &self.selected {
                if !held.contains(f) {
                    held.push(*f);
                }
            }
        }
        if held.is_empty() {
            self.set_status(tr!("status.remote_control.not_loaded"));
            return;
        }
        self.set_selection(held);
    }

    /// Put `changes` on the selected objects of the active layer, as one
    /// undo step.
    fn remote_apply_tags(&mut self, changes: &[TagChange]) {
        let Some(layer_id) = self.active_layer else {
            self.set_status(tr!("status.remote_control.no_layer"));
            return;
        };
        let features: Vec<FeatureRef> = self
            .selected
            .iter()
            .filter(|f| f.layer_id == layer_id)
            .copied()
            .collect();
        if features.is_empty() {
            self.set_status(tr!("status.remote_control.not_loaded"));
            return;
        }
        if self.refuse_edit_during_upload() {
            return;
        }
        let Some(editable) = self
            .layer_manager
            .find_layer_mut(layer_id)
            .and_then(|l| l.as_editable_mut())
        else {
            self.set_status(tr!("status.remote_control.no_layer"));
            return;
        };
        let result = record_edit(layer_id, editable, |rec| {
            for feature in &features {
                for (key, value) in changes {
                    let current = rec
                        .layer()
                        .feature_tags(feature)
                        .and_then(|t| t.get(key).map(str::to_string));
                    match (value, current) {
                        (Some(v), Some(c)) if *v == c => continue,
                        (None, None) => continue,
                        _ => {}
                    }
                    match value {
                        Some(v) => rec.set_tag(feature.kind, feature.id, key, v),
                        None => rec.remove_tag(feature.kind, feature.id, key),
                    }
                    .map_err(refused)?;
                }
            }
            Ok(())
        });
        match result {
            Ok(((), ops)) if !ops.is_empty() => {
                self.undo_stack.push(UndoableAction::edit(
                    layer_id,
                    EditLabel::ChangedTags(ops.len()),
                    ops,
                ));
                self.data_generation += 1;
                self.set_status(tr!("status.remote_control.tagged", count = features.len()));
            }
            Ok(_) => {}
            Err(message) => self.set_status(message),
        }
    }

    /// The active layer if it can be edited, else a new empty one (made
    /// active), as the first edit of a session does.
    fn remote_edit_layer(&mut self) -> osm_gpui::layers::LayerId {
        let usable = self.active_layer.filter(|&l| {
            self.layer_manager
                .find_layer_mut(l)
                .is_some_and(|layer| layer.as_editable_mut().is_some())
        });
        if let Some(layer_id) = usable {
            return layer_id;
        }
        let name = self.layer_manager.unique_name(crate::DOWNLOAD_LAYER_NAME);
        let layer_id = self.layer_manager.alloc_id();
        let layer = OsmLayer::new_with_data_styled(
            layer_id,
            name,
            Arc::new(OsmData::default()),
            osm_gpui::style::custom::active_stylesheet(),
        );
        self.layer_manager.add_layer(Box::new(layer));
        self.note_download_origin(layer_id);
        self.active_layer = Some(layer_id);
        layer_id
    }

    fn remote_add_node(
        &mut self,
        lat: f64,
        lon: f64,
        tags: Vec<TagChange>,
        cx: &mut Context<Self>,
    ) {
        if self.refuse_edit_during_upload() {
            return;
        }
        let layer_id = self.remote_edit_layer();
        let Some(editable) = self
            .layer_manager
            .find_layer_mut(layer_id)
            .and_then(|l| l.as_editable_mut())
        else {
            return;
        };
        let result = record_edit(layer_id, editable, |rec| {
            let id = rec.add_node(LatLon::new(lat, lon));
            for (key, value) in &tags {
                if let Some(value) = value {
                    rec.set_tag(FeatureKind::Node, id.get(), key, value)
                        .map_err(refused)?;
                }
            }
            Ok(id)
        });
        match result {
            Ok((id, ops)) => {
                let feature = FeatureRef {
                    layer_id,
                    kind: FeatureKind::Node,
                    id: id.get(),
                };
                self.undo_stack.push(
                    UndoableAction::edit(layer_id, EditLabel::CreatedNode, ops)
                        .selecting(vec![feature]),
                );
                self.data_generation += 1;
                self.set_selection(vec![feature]);
                self.fit_to_extent(GeoBounds::new(lat, lat, lon, lon));
                self.set_status(tr!("status.remote_control.created_node"));
            }
            Err(message) => self.set_status(message),
        }
        cx.notify();
    }

    fn remote_add_way(
        &mut self,
        points: Vec<(f64, f64)>,
        tags: Vec<TagChange>,
        cx: &mut Context<Self>,
    ) {
        if self.refuse_edit_during_upload() {
            return;
        }
        let layer_id = self.remote_edit_layer();
        let Some(editable) = self
            .layer_manager
            .find_layer_mut(layer_id)
            .and_then(|l| l.as_editable_mut())
        else {
            return;
        };
        let way_tags = params::tags_from_changes(&tags);
        let result = record_edit(layer_id, editable, |rec| {
            let nodes: Vec<NodeId> = points
                .iter()
                .map(|&(lat, lon)| rec.add_node(LatLon::new(lat, lon)))
                .collect();
            Ok(rec.add_way(nodes, way_tags.clone()))
        });
        match result {
            Ok((id, ops)) => {
                let feature = FeatureRef {
                    layer_id,
                    kind: FeatureKind::Way,
                    id: id.get(),
                };
                self.undo_stack.push(
                    UndoableAction::edit(
                        layer_id,
                        EditLabel::Text(tr!("status.remote_control.created_way").to_string()),
                        ops,
                    )
                    .selecting(vec![feature]),
                );
                self.data_generation += 1;
                self.set_selection(vec![feature]);
                self.fit_to_features(&[feature]);
                self.set_status(tr!("status.remote_control.created_way"));
            }
            Err(message) => self.set_status(message),
        }
        cx.notify();
    }

    /// Show a background layer a request described. It is not saved to the
    /// custom imagery list: a web page does not get to add to that.
    fn remote_add_imagery(&mut self, spec: ImagerySpec, cx: &mut Context<Self>) {
        let request = if spec.url.is_some() {
            spec.url_template().map(|template| {
                let name = spec
                    .title
                    .clone()
                    .unwrap_or_else(|| files::layer_name_from_url(spec.url.as_deref().unwrap()));
                LayerRequest::Imagery {
                    name,
                    url_template: template,
                    min_zoom: spec.min_zoom,
                    max_zoom: spec.max_zoom,
                    attribution: None,
                    imagery_id: None,
                    tile_size: osm_gpui::layers::tile_layer::STANDARD_TILE_SIZE,
                }
            })
        } else {
            let id = match (&spec.id, spec.kind) {
                (Some(id), _) => id.clone(),
                (None, ImageryKind::Bing) => "Bing".to_string(),
                _ => String::new(),
            };
            crate::IMAGERY_INDEX
                .get()
                .and_then(|index| {
                    index
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .iter()
                        .find(|e| e.id.eq_ignore_ascii_case(&id))
                        .cloned()
                })
                .filter(|e| !e.url_template.is_empty())
                .map(|e| LayerRequest::Imagery {
                    name: spec.title.clone().unwrap_or(e.name),
                    url_template: e.url_template,
                    min_zoom: spec.min_zoom.or(e.min_zoom),
                    max_zoom: spec.max_zoom.or(e.max_zoom),
                    attribution: e.attribution,
                    imagery_id: Some(e.id),
                    tile_size: osm_gpui::layers::tile_layer::STANDARD_TILE_SIZE,
                })
                .ok_or_else(|| format!("unknown imagery '{id}'"))
        };
        match request {
            Ok(request) => {
                let name = match &request {
                    LayerRequest::Imagery { name, .. } => name.clone(),
                    LayerRequest::OsmCarto => String::new(),
                };
                self.apply_layer_request(request, cx);
                self.set_status(tr!("status.remote_control.imagery_added", name = name));
            }
            Err(detail) => {
                self.set_status(tr!("status.remote_control.imagery_failed", detail = detail))
            }
        }
        cx.notify();
    }

    /// Fetch, read or parse a document and open it in a layer: with progress
    /// and Cancel in the status bar, off the UI thread.
    fn remote_open(&mut self, source: Source, extras: Extras, cx: &mut Context<Self>) {
        if self.transfer.is_some() {
            self.set_status(tr!("transfer.busy"));
            cx.notify();
            return;
        }
        let (kind, phase) = match &source {
            Source::Url(_) => (TransferKind::Download, TransferPhase::Requesting),
            _ => (TransferKind::Open, TransferPhase::OpeningFile),
        };
        let handle = TransferHandle::new(kind, phase);
        self.transfer = Some(handle.clone());
        self.poll_transfer(handle.clone(), cx);
        let described = source.describe();
        self.set_status(match &source {
            Source::Url(url) => tr!("status.remote_control.importing", url = url.clone()),
            _ => tr!("status.opening", name = described.clone()),
        });
        cx.notify();

        let layer_name = extras
            .layer
            .layer_name
            .clone()
            .unwrap_or_else(|| source.default_layer_name());
        // Opened documents get their own layer unless the request says not.
        let into_new_layer = matches!(extras.layer.target(true), LayerTarget::New(_));
        let http = self.http.clone();
        cx.spawn(async move |this, cx| {
            let worker_handle = handle.clone();
            let loaded = cx
                .background_executor()
                .spawn(async move { load_source(http.as_ref(), source, &worker_handle) })
                .await;
            let imported = match loaded {
                Ok(imported) => imported,
                Err(e) => {
                    let _ = this.update(cx, |this, cx| {
                        this.remote_open_failed(&handle, &described, e, cx)
                    });
                    return;
                }
            };
            match imported {
                Imported::Reference(data) => {
                    let _ = this.update(cx, |this, cx| {
                        if this.transfer.as_ref().is_some_and(|t| t.is_same(&handle)) {
                            this.transfer = None;
                        }
                        this.add_reference_dataset(layer_name.clone(), data, cx);
                        this.set_status(tr!("status.remote_control.opened", name = layer_name));
                    });
                }
                Imported::Osm(loaded) => {
                    let LoadedFile {
                        data,
                        edits,
                        report,
                    } = *loaded;
                    if report.nodes + report.ways + report.relations == 0 {
                        // Notes and other documents without map data: no
                        // empty layer.
                        let _ = this.update(cx, |this, cx| {
                            if this.transfer.as_ref().is_some_and(|t| t.is_same(&handle)) {
                                this.transfer = None;
                            }
                            this.set_status(tr!(
                                "status.remote_control.empty",
                                source = described.clone()
                            ));
                            cx.notify();
                        });
                        return;
                    }
                    let merge = !into_new_layer
                        && this
                            .update(cx, |this, _| this.has_osm_layer())
                            .unwrap_or(false);
                    if merge {
                        // Merged into the active layer like a download.
                        let _ = this.update(cx, |this, cx| {
                            this.apply_download_off_thread(data, cx);
                        });
                        return;
                    }
                    handle.set_phase(TransferPhase::BuildingLayer);
                    let Ok((layer_id, name, sheet)) =
                        this.update(cx, |this, _| this.prepare_open_layer(&layer_name))
                    else {
                        return;
                    };
                    let data = Arc::new(data);
                    let build_data = data.clone();
                    let layer = cx
                        .background_executor()
                        .spawn(async move {
                            OsmLayer::new_with_edits_styled(
                                layer_id, name, build_data, &edits, sheet,
                            )
                        })
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        if this.transfer.as_ref().is_some_and(|t| t.is_same(&handle)) {
                            this.transfer = None;
                        }
                        this.layer_manager.add_layer(Box::new(layer));
                        this.active_layer = Some(layer_id);
                        if !this.first_dataset_fitted {
                            this.fit_to_osm_data(&data);
                            this.first_dataset_fitted = true;
                        }
                        this.data_generation += 1;
                        this.set_status(tr!(
                            "open_file.opened",
                            name = layer_name,
                            nodes = osm_gpui::limits::group_digits(report.nodes),
                            ways = osm_gpui::limits::group_digits(report.ways),
                            relations = osm_gpui::limits::group_digits(report.relations)
                        ));
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    /// Whether the active layer is a data layer a download can merge into.
    fn has_osm_layer(&self) -> bool {
        self.active_layer
            .and_then(|id| self.layer_manager.find_layer(id))
            .and_then(|l| l.as_osm())
            .is_some()
    }

    fn remote_open_failed(
        &mut self,
        handle: &TransferHandle,
        source: &str,
        error: ImportError,
        cx: &mut Context<Self>,
    ) {
        if self.transfer.as_ref().is_some_and(|t| t.is_same(handle)) {
            self.transfer = None;
        }
        let message = match error {
            ImportError::Cancelled => tr!("open_file.cancelled"),
            other => tr!(
                "status.remote_control.import_failed",
                source = source,
                detail = other.to_string()
            ),
        };
        self.set_status(message);
        cx.notify();
    }

    /// Open the question a waiting request asks, close it when the request
    /// stopped waiting (answered elsewhere, timed out). Called every frame.
    pub(crate) fn sync_remote_consent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(asked) = broker() else {
            return;
        };
        let current = asked.current();
        let open = self
            .dialogs
            .remote_consent_dialog
            .as_ref()
            .map(|d| d.read(cx).prompt_id());
        match (current, open) {
            (Some((id, _)), Some(open)) if id == open => {}
            (Some((id, info)), _) => {
                let dialog = cx.new(|cx| RemoteConsentDialog::new(id, info, window, cx));
                cx.subscribe(
                    &dialog,
                    |this: &mut Self, entity, event: &DialogEvent, cx| {
                        let DialogEvent::Answered(answer) = event;
                        let (id, permissions) = {
                            let d = entity.read(cx);
                            (d.prompt_id(), d.info().permissions.clone())
                        };
                        // Stored before the answer is given, so the requests
                        // waiting behind this one find it allowed.
                        if *answer == Answer::AllowAlways {
                            settings_store::set_remote_permissions(&permissions, true, true);
                        }
                        if let Some(broker) = broker() {
                            broker.answer(id, *answer);
                        }
                        this.dialogs.remote_consent_dialog = None;
                        cx.notify();
                    },
                )
                .detach();
                self.dialogs.remote_consent_dialog = Some(dialog);
                cx.notify();
            }
            (None, Some(_)) => {
                self.dialogs.remote_consent_dialog = None;
                cx.notify();
            }
            (None, None) => {}
        }
    }
}
