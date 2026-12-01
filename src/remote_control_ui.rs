//! The app side of JOSM Remote Control (see `osm_gpui::remote_control` for
//! the server and the protocol): carrying out the commands the listener thread
//! queues, on the main thread.

use std::sync::Arc;

use gpui::{App, Context};

use osm_gpui::coordinates::GeoBounds;
use osm_gpui::ids::{NodeId, RelationId, WayId};
use osm_gpui::osm::OsmData;
use osm_gpui::remote_control::{Command, CommandQueue, ObjRef};
use osm_gpui::selection::{FeatureKind, FeatureRef};
use osm_gpui::transfer::{TransferHandle, TransferKind, TransferPhase};
use osm_gpui::{auth, osm_api, settings_store, tr};

use crate::{script_harness, with_map_viewer, MapViewer};

/// Objects to select, and whether to zoom to them, once a download ends.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RemotePending {
    select: Vec<ObjRef>,
    zoom: bool,
}

/// Start the listener thread (when this is not a scripted run) and the task
/// that hands its commands to the map window.
pub(crate) fn start(cx: &mut App) {
    if script_harness::script_mode() {
        return;
    }
    let queue = Arc::new(CommandQueue::default());
    let (wake_tx, mut wake_rx) = futures::channel::mpsc::unbounded::<()>();
    {
        let queue = queue.clone();
        osm_gpui::remote_control::spawn(
            format!("127.0.0.1:{}", osm_gpui::remote_control::PORT),
            || settings_store::snapshot().remote_control,
            move |command| {
                let queued = queue.push(command);
                if queued {
                    let _ = wake_tx.unbounded_send(());
                }
                queued
            },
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

impl MapViewer {
    /// Carry out one request that arrived through Remote Control.
    pub(crate) fn handle_remote_command(&mut self, command: Command, cx: &mut Context<Self>) {
        match command {
            Command::Zoom { bounds, select } => {
                self.fit_to_extent(bounds);
                self.select_remote_objects(&select, false);
                cx.notify();
            }
            Command::LoadAndZoom { bounds, select } => {
                self.remote_load_and_zoom(bounds, select, cx)
            }
            Command::LoadObject {
                objects,
                relation_members,
            } => self.remote_load_objects(objects, relation_members, cx),
        }
    }

    fn remote_load_and_zoom(
        &mut self,
        bounds: GeoBounds,
        select: Vec<ObjRef>,
        cx: &mut Context<Self>,
    ) {
        self.fit_to_extent(bounds);
        if self.transfer.is_none() {
            self.remote_pending = (!select.is_empty()).then_some(RemotePending {
                select,
                zoom: false,
            });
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
        let wanted = objects.clone();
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
                    this.remote_pending = Some(RemotePending {
                        select: wanted,
                        zoom: true,
                    });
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

    /// Called when a download has landed: select what a Remote Control
    /// request asked for.
    pub(crate) fn apply_remote_pending(&mut self) {
        if let Some(pending) = self.remote_pending.take() {
            self.select_remote_objects(&pending.select, pending.zoom);
        }
    }

    /// Select those of `objects` that the active layer holds, and optionally
    /// zoom to them.
    fn select_remote_objects(&mut self, objects: &[ObjRef], zoom: bool) {
        if objects.is_empty() {
            return;
        }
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
        let held: Vec<FeatureRef> = objects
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
        if held.is_empty() {
            self.set_status(tr!("status.remote_control.not_loaded"));
            return;
        }
        self.set_selection(held.clone());
        if zoom {
            self.fit_to_features(&held);
        }
    }
}
