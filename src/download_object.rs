//! File > Download Object…: download objects named by id (`n123`, `w456`, a
//! page address) as the server has them now, merge them into the editing
//! layer like any other download, then select them and zoom to them.
//!
//! The parsing and fetching are `osm_gpui::object_download`; the dialog is
//! `osm_gpui::ui::download_object_dialog`.

use gpui::{App, AppContext as _, Context, Entity, Window};
use schemars::JsonSchema;
use serde::Deserialize;

use osm_gpui::object_download::{self, short_name};
use osm_gpui::remote_control::{Extras, ObjRef, Select, ZoomMode};
use osm_gpui::transfer::{TransferHandle, TransferKind, TransferPhase};
use osm_gpui::ui::download_object_dialog::{DialogEvent, DownloadObjectDialog};
use osm_gpui::{auth, settings_store, tr};

use crate::remote_control_ui::RemotePending;
use crate::{with_map_viewer, MapViewer};

/// File > Download Object…. With `id` (what would be typed: `n123`,
/// `way 4, r5`, a page address) the dialog opens filled in and submitted, as a
/// typed answer would be: for scripts.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, JsonSchema, gpui::Action)]
#[action(namespace = osm_gpui)]
#[serde(deny_unknown_fields)]
pub(crate) struct DownloadObject {
    #[serde(default)]
    pub(crate) id: Option<String>,
}

/// Global handler for the menu, the command palette and the shortcut.
pub(crate) fn download_object(action: &DownloadObject, cx: &mut App) {
    let answer = action.id.clone();
    with_map_viewer(cx, |v, cx| v.request_download_object_dialog(answer, cx));
}

/// How the objects are named in the status bar: `n1`, or `n1, w2 and 3 more`.
fn describe(objects: &[ObjRef]) -> String {
    const SHOWN: usize = 3;
    let names: Vec<String> = objects.iter().take(SHOWN).map(short_name).collect();
    let mut text = names.join(", ");
    if objects.len() > SHOWN {
        text.push_str(&format!(" +{}", objects.len() - SHOWN));
    }
    text
}

impl MapViewer {
    /// Ask which objects to download (`render` opens the dialog, which needs
    /// the window). `answer` is what to type into it and submit, for a
    /// script.
    pub(crate) fn request_download_object_dialog(
        &mut self,
        answer: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.dialogs.pending_download_object_text = answer;
        self.dialogs.pending_download_object_dialog = true;
        cx.notify();
    }

    pub(crate) fn check_for_pending_download_object_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !std::mem::take(&mut self.dialogs.pending_download_object_dialog)
            || self.dialogs.download_object_dialog.is_some()
        {
            return;
        }
        let dialog = cx.new(|cx| DownloadObjectDialog::new(window, cx));
        let answer = self.dialogs.pending_download_object_text.take();
        cx.subscribe(
            &dialog,
            |this: &mut Self, entity, event: &DialogEvent, cx| match event {
                DialogEvent::Cancelled => {
                    this.dialogs.download_object_dialog = None;
                    cx.notify();
                }
                DialogEvent::Submit {
                    objects,
                    relation_members,
                } => this.start_download_objects(objects.clone(), *relation_members, entity, cx),
            },
        )
        .detach();
        self.dialogs.download_object_dialog = Some(dialog.clone());
        if let Some(text) = answer {
            dialog.update(cx, |d, cx| {
                d.set_text(&text, window, cx);
                d.press_download(cx);
            });
        }
        cx.notify();
    }

    /// Fetch `objects` (in the background) and put them on the map. The
    /// dialog stays open, busy, until then; a failure is shown in it and
    /// nothing is merged.
    fn start_download_objects(
        &mut self,
        objects: Vec<ObjRef>,
        relation_members: bool,
        dialog: Entity<DownloadObjectDialog>,
        cx: &mut Context<Self>,
    ) {
        if self.transfer.is_some() {
            let busy = tr!("download_object.busy").to_string();
            dialog.update(cx, |d, cx| d.fail(busy.into(), cx));
            return;
        }
        let base_url = settings_store::api_base_url();
        osm_gpui::capabilities::ensure_fetched(self.http.clone(), &base_url);
        if osm_gpui::capabilities::for_server(&base_url).is_offline() {
            let offline = tr!("status.api_offline").to_string();
            dialog.update(cx, |d, cx| d.fail(offline.into(), cx));
            return;
        }
        dialog.update(cx, |d, cx| d.begin(cx));

        // Like any download, this holds the transfer until the data is on
        // the map, so it never merges alongside another.
        let progress = TransferHandle::new(TransferKind::Download, TransferPhase::Requesting);
        self.transfer = Some(progress.clone());
        self.poll_transfer(progress.clone(), cx);
        let described = describe(&objects);
        self.set_status(tr!(
            "status.download_object.downloading",
            objects = described
        ));
        cx.notify();

        let http = self.http.clone();
        let fetch_objects = objects.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    // Reading objects is public: like a map download, it
                    // never waits on the keychain and goes out anonymously
                    // without a token already in memory.
                    let token = auth::fresh_token_if_loaded(
                        http.as_ref(),
                        &auth::oauth_base_for(&base_url),
                    )
                    .map(|t| t.access_token);
                    object_download::fetch_all(
                        http.as_ref(),
                        &base_url,
                        token.as_deref(),
                        &fetch_objects,
                        relation_members,
                    )
                })
                .await;

            let _ = this.update(cx, |this, cx| {
                if progress.is_cancelled() {
                    this.transfer = None;
                    this.set_status(tr!("transfer.download.cancelled"));
                    let message = tr!("transfer.download.cancelled").to_string();
                    dialog.update(cx, |d, cx| d.fail(message.into(), cx));
                    cx.notify();
                    return;
                }
                match result {
                    Ok(data) => {
                        this.dialogs.download_object_dialog = None;
                        // Once merged: select what was asked for and zoom to
                        // it, in the active layer.
                        this.remote_pending = Some(RemotePending::new(
                            Select {
                                objects,
                                keep_current: false,
                            },
                            ZoomMode::Selection,
                            &Extras::default(),
                            false,
                        ));
                        // Says "Downloaded …" with a summary once merged.
                        this.apply_download_off_thread(data, cx);
                    }
                    Err(e) => {
                        this.transfer = None;
                        this.status_message = None;
                        let message = e.to_string();
                        dialog.update(cx, |d, cx| d.fail(message.into(), cx));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use osm_gpui::selection::FeatureKind;

    fn n(id: i64) -> ObjRef {
        ObjRef {
            kind: FeatureKind::Node,
            id,
            version: None,
        }
    }

    #[test]
    fn describes_a_few_objects_by_name() {
        assert_eq!(describe(&[n(1)]), "n1");
        assert_eq!(describe(&[n(1), n(2), n(3)]), "n1, n2, n3");
        assert_eq!(describe(&[n(1), n(2), n(3), n(4), n(5)]), "n1, n2, n3 +2");
    }

    use gpui::TestAppContext;
    use osm_gpui::http::{HttpClient, HttpError, HttpRequest, HttpResponse};
    use osm_gpui::ids::WayId;
    use osm_gpui::selection::FeatureRef;
    use std::sync::{Arc, Mutex};

    const WAY_FULL: &str = r#"<osm version="0.6">
      <node id="1" lat="40.0" lon="-74.0" version="1"/>
      <node id="2" lat="40.001" lon="-74.001" version="1"/>
      <way id="9" version="2"><nd ref="1"/><nd ref="2"/><tag k="highway" v="path"/></way>
    </osm>"#;

    /// Answers `/way/9/full` with `way`, everything else with 404, and
    /// records every request.
    struct Server {
        way: Result<&'static str, u16>,
        seen: Mutex<Vec<String>>,
    }

    impl HttpClient for Server {
        fn request(&self, req: HttpRequest) -> Result<HttpResponse, HttpError> {
            self.seen.lock().unwrap().push(req.url.clone());
            match (req.url.ends_with("/api/0.6/way/9/full"), self.way) {
                (true, Ok(body)) => Ok(HttpResponse {
                    status: 200,
                    body: body.as_bytes().to_vec(),
                }),
                (true, Err(status)) => Err(HttpError::Status {
                    status,
                    body: Vec::new(),
                }),
                (false, _) => Err(HttpError::Status {
                    status: 404,
                    body: Vec::new(),
                }),
            }
        }
    }

    /// Open the dialog answered with `text`, as a script would, against
    /// `server`, and let it finish. Returns the viewer (in a window with the
    /// gpui-component root its inputs need).
    fn run(cx: &mut TestAppContext, server: Arc<Server>, text: &str) -> gpui::Entity<MapViewer> {
        cx.update(gpui_component::init);
        let injected: Arc<dyn HttpClient> = server;
        let mut viewer = None;
        let window = cx.add_window(|window, cx| {
            let view = cx.new(|cx| MapViewer::new(window, cx));
            viewer = Some(view.clone());
            gpui_component::Root::new(view, window, cx)
        });
        let viewer = viewer.unwrap();
        let text = text.to_string();
        window
            .update(cx, |_, window, cx| {
                viewer.update(cx, |view, cx| {
                    view.http = injected;
                    view.request_download_object_dialog(Some(text), cx);
                    view.check_for_pending_download_object_dialog(window, cx);
                })
            })
            .unwrap();
        cx.run_until_parked();
        viewer
    }

    #[gpui::test]
    fn a_downloaded_way_is_merged_and_selected(cx: &mut TestAppContext) {
        let server = Arc::new(Server {
            way: Ok(WAY_FULL),
            seen: Mutex::new(Vec::new()),
        });
        let window = run(cx, server.clone(), "https://www.openstreetmap.org/way/9");
        assert!(server
            .seen
            .lock()
            .unwrap()
            .iter()
            .any(|u| u.ends_with("/api/0.6/way/9/full")));
        window.read_with(cx, |view, _| {
            assert!(view.transfer.is_none(), "the download finished");
            assert!(view.dialogs.download_object_dialog.is_none());
            let layer_id = view.active_layer.expect("a layer for the download");
            let editable = view
                .layer_manager
                .find_layer(layer_id)
                .and_then(|l| l.as_editable())
                .unwrap();
            assert_eq!(editable.way_node_ids(WayId(9)).map(|n| n.len()), Some(2));
            assert_eq!(
                view.selected,
                vec![FeatureRef {
                    layer_id,
                    kind: FeatureKind::Way,
                    id: 9,
                }]
            );
        });
    }

    #[gpui::test]
    fn a_deleted_object_is_reported_in_the_dialog(cx: &mut TestAppContext) {
        let server = Arc::new(Server {
            way: Err(410),
            seen: Mutex::new(Vec::new()),
        });
        let window = run(cx, server, "w9");
        window.read_with(cx, |view, cx| {
            assert!(view.transfer.is_none());
            assert!(view.layer_manager.layers().is_empty(), "nothing merged");
            let dialog = view
                .dialogs
                .download_object_dialog
                .clone()
                .expect("the dialog stays open");
            let dialog = dialog.read(cx);
            assert!(!dialog.is_busy());
            assert!(dialog.error().is_some_and(|e| e.contains("w9")));
        });
    }

    #[gpui::test]
    fn a_bad_reference_is_refused_without_a_request(cx: &mut TestAppContext) {
        let server = Arc::new(Server {
            way: Ok(WAY_FULL),
            seen: Mutex::new(Vec::new()),
        });
        let window = run(cx, server.clone(), "hello");
        assert!(!server
            .seen
            .lock()
            .unwrap()
            .iter()
            .any(|u| u.contains("/way/")));
        window.read_with(cx, |view, cx| {
            let dialog = view.dialogs.download_object_dialog.clone().unwrap();
            assert!(dialog.read(cx).error().is_some());
            assert!(view.transfer.is_none());
        });
    }
}
