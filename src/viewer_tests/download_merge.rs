//! Merging a download into the active layer, exporting a layer, and the downloaded-area overlay.

use super::{empty_tags, setup, setup_network, way_fixture, CENTER_LAT, CENTER_LON};
use crate::autosave_driver::LayerOrigin;
use crate::{download_layer_name, MapViewer, ToggleDownloadedArea};
use gpui::{point, px, TestAppContext};
use osm_gpui::coordinates::LatLon;
use osm_gpui::ids::NodeId;
use osm_gpui::osm::{OsmData, OsmNode};
use osm_gpui::settings_store;

/// The way fixture's data plus one extra node (id 50), as a second
/// download overlapping the first would return.
fn overlapping_download() -> OsmData {
    let mut data = way_fixture(CENTER_LAT, CENTER_LON);
    data.nodes.insert(
        NodeId(50),
        OsmNode {
            id: NodeId(50),
            lat: CENTER_LAT + 0.001,
            lon: CENTER_LON,
            version: 1,
            tags: empty_tags(),
        },
    );
    data
}

#[gpui::test]
fn download_merges_into_the_active_layer_and_keeps_local_edits(cx: &mut TestAppContext) {
    let window = setup(cx);
    window
        .update(cx, |view, _window, _cx| {
            let layer_id = view.active_layer.unwrap();
            // A local edit to node 1 before the second download arrives.
            view.layer_manager
                .find_layer_mut(layer_id)
                .and_then(|l| l.as_editable_mut())
                .unwrap()
                .commit_node_moves(&[(
                    NodeId(1),
                    LatLon::new(CENTER_LAT + 0.0005, CENTER_LON - 0.001),
                )])
                .unwrap();

            view.apply_download(overlapping_download());

            assert_eq!(view.layer_manager.layers().len(), 1, "no second layer");
            let layer = view.layer_manager.find_layer(layer_id).unwrap();
            let editable = layer.as_editable().unwrap();
            assert!(
                editable.node_lat_lon(NodeId(50)).is_some(),
                "new node merged in"
            );
            assert_eq!(
                editable.node_lat_lon(NodeId(1)),
                Some(LatLon::new(CENTER_LAT + 0.0005, CENTER_LON - 0.001)),
                "local move kept"
            );
            // Still exactly one pending edit: the move.
            let osm = layer.as_osm().unwrap();
            assert_eq!(osm.diff_for_upload().counts(), (0, 1, 0));
            assert!(osm.is_modified());
            let (message, _) = view.status_message.clone().unwrap();
            assert_eq!(message, "Downloaded OSM data: 1 new, 1 local edit kept");
        })
        .unwrap();
}

#[gpui::test]
fn download_with_no_active_layer_creates_one(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let window = cx.add_window(MapViewer::new);
    window
        .update(cx, |view, _window, _cx| {
            assert!(view.active_layer.is_none());

            view.apply_download(overlapping_download());

            let layers = view.layer_manager.layers();
            assert_eq!(layers.len(), 1);
            assert_eq!(layers[0].name(), download_layer_name());
            assert_eq!(layers[0].name(), "OSM data");
            assert_eq!(view.active_layer, Some(layers[0].id()));
            assert!(!layers[0].as_osm().unwrap().is_modified());
        })
        .unwrap();
}

#[gpui::test]
fn a_download_never_merges_into_a_layer_from_another_server(cx: &mut TestAppContext) {
    let root = std::env::temp_dir().join(format!(
        "osm-gpui-cross-server-{}-{:08x}",
        std::process::id(),
        rand::random::<u32>()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let window = setup(cx);
    let first = window
        .update(cx, |view, _window, cx| {
            view.init_autosave(Some(root.clone()), cx);
            let id = view.active_layer.unwrap();
            // The active layer came from this server: a download merges.
            view.note_layer_origin(
                id,
                LayerOrigin {
                    api_server: Some(settings_store::api_base_url()),
                    source_path: None,
                },
            );
            view.apply_download_off_thread(overlapping_download(), cx);
            id
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |view, _window, cx| {
            assert_eq!(view.layer_manager.layers().len(), 1, "merged");
            // Now say it came from OpenHistoricalMap: the next download (from
            // OpenStreetMap) gets a layer of its own.
            view.note_layer_origin(
                first,
                LayerOrigin {
                    api_server: Some(settings_store::OHM_API_URL.to_string()),
                    source_path: None,
                },
            );
            view.apply_download_off_thread(overlapping_download(), cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |view, _window, _cx| {
            let layers = view.layer_manager.layers();
            assert_eq!(layers.len(), 2, "a second layer");
            let new = view.active_layer.unwrap();
            assert_ne!(new, first);
            let name = view.layer_manager.find_layer(new).unwrap().name();
            assert_eq!(name, "OSM data");
        })
        .unwrap();
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn exported_layer_reopens_with_the_same_pending_edits(cx: &mut TestAppContext) {
    let window = setup(cx);
    window
        .update(cx, |view, _window, cx| {
            let layer_id = view.active_layer.unwrap();
            // Two kinds of pending edit: a moved node and a created one.
            view.layer_manager
                .find_layer_mut(layer_id)
                .and_then(|l| l.as_editable_mut())
                .unwrap()
                .commit_node_moves(&[(
                    NodeId(1),
                    LatLon::new(CENTER_LAT + 0.0005, CENTER_LON - 0.001),
                )])
                .unwrap();
            view.handle_add_click(point(px(50.0), px(50.0)), false);
            let pending = view
                .layer_manager
                .find_layer(layer_id)
                .unwrap()
                .as_osm()
                .unwrap()
                .diff_for_upload()
                .counts();
            assert_eq!(pending, (1, 1, 0));

            let (name, xml) = view.exportable_layer().expect("active layer exports");
            assert_eq!(name, "L");

            // Reopen the exported document as File > Open would.
            let (data, edits) = osm_gpui::osm::OsmParser::parse_str_with_edits(&xml).unwrap();
            view.add_osm_dataset("reopened".to_string(), data, &edits, cx);

            let reopened = view
                .layer_manager
                .layer_named("reopened")
                .unwrap()
                .as_osm()
                .unwrap();
            assert_eq!(reopened.diff_for_upload().counts(), pending);
            assert!(reopened.is_modified());
        })
        .unwrap();
}

#[gpui::test]
fn show_downloaded_area_toggles_and_defaults_on(cx: &mut TestAppContext) {
    let window = setup_network(cx);
    window
        .update(cx, |view, _window, cx| {
            assert!(view.shows_downloaded_area());
            view.set_show_downloaded_area(false, cx);
            assert!(!view.shows_downloaded_area());
            // Setting the current value again is a no-op.
            view.set_show_downloaded_area(false, cx);
            assert!(!view.shows_downloaded_area());
            view.on_toggle_downloaded_area(&ToggleDownloadedArea, _window, cx);
            assert!(view.shows_downloaded_area());
        })
        .unwrap();
}
