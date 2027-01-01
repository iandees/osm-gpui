//! Zoom to Layer (the Layers list) and View > Zoom to Active Layer.

use super::{setup, CENTER_LAT, CENTER_LON};
use crate::{ZoomToActiveLayer, ZoomToLayer};
use gpui::TestAppContext;
use osm_gpui::coordinates::LatLon;

/// Somewhere the fixture is nowhere near.
fn far_away() -> LatLon {
    LatLon::new(CENTER_LAT + 20.0, CENTER_LON + 20.0)
}

#[gpui::test]
fn zoom_to_layer_and_active_layer_bring_the_data_back(cx: &mut TestAppContext) {
    let window = setup(cx);
    window
        .update(cx, |view, window, cx| {
            let index = view
                .layer_manager
                .layers()
                .iter()
                .position(|l| Some(l.id()) == view.active_layer)
                .unwrap();
            let extent = view.layer_manager.layers()[index].extent().unwrap();
            let centre = |view: &crate::MapViewer| view.viewport.visible_bounds();

            view.viewport.pan_to(far_away());
            view.on_zoom_to_layer(&ZoomToLayer { index }, window, cx);
            let seen = centre(view);
            assert!(seen.contains(LatLon::new(extent.min_lat, extent.min_lon)));
            assert!(seen.contains(LatLon::new(extent.max_lat, extent.max_lon)));

            view.viewport.pan_to(far_away());
            view.on_zoom_to_active_layer(&ZoomToActiveLayer, window, cx);
            let seen = centre(view);
            assert!(seen.contains(LatLon::new(extent.min_lat, extent.min_lon)));
            assert!(seen.contains(LatLon::new(extent.max_lat, extent.max_lon)));
        })
        .unwrap();
}

#[gpui::test]
fn zoom_to_a_missing_layer_leaves_the_view_alone(cx: &mut TestAppContext) {
    let window = setup(cx);
    window
        .update(cx, |view, window, cx| {
            view.viewport.pan_to(far_away());
            view.on_zoom_to_layer(&ZoomToLayer { index: 99 }, window, cx);
            assert!(view.viewport.visible_bounds().contains(far_away()));
            assert!(view.status_message.is_some());
        })
        .unwrap();
}
