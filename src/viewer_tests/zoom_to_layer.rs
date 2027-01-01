//! Zoom to Layer (the Layers list) and View > Zoom to Active Layer.

use super::{setup, CENTER_LAT, CENTER_LON};
use crate::modes::keys::MapKey;
use crate::{NextView, PreviousView, ZoomToActiveLayer, ZoomToLayer};
use gpui::{Modifiers, TestAppContext};
use osm_gpui::coordinates::LatLon;
use osm_gpui::edit_mode::EditMode;
use osm_gpui::keybindings::{apply_keymap, Keymap};
use osm_gpui::settings_store::AppSettings;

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
fn previous_view_undoes_the_last_jump_even_after_panning(cx: &mut TestAppContext) {
    let window = setup(cx);
    window
        .update(cx, |view, window, cx| {
            view.view_history = Default::default();
            view.viewport.pan_to(far_away());
            let start = (view.viewport.center(), view.viewport.zoom_level());

            view.on_zoom_to_active_layer(&ZoomToActiveLayer, window, cx);
            // A second time goes nowhere, so adds no step.
            view.on_zoom_to_active_layer(&ZoomToActiveLayer, window, cx);
            view.viewport
                .pan_to(LatLon::new(CENTER_LAT - 5.0, CENTER_LON));
            let panned = (view.viewport.center(), view.viewport.zoom_level());
            view.on_previous_view(&PreviousView, window, cx);
            assert_eq!((view.viewport.center(), view.viewport.zoom_level()), start);

            view.on_previous_view(&PreviousView, window, cx);
            assert_eq!(view.viewport.center(), start.0);
            assert!(view.status_message.is_some());

            // Forward again is to where Previous View was used from.
            view.on_next_view(&NextView, window, cx);
            assert_eq!((view.viewport.center(), view.viewport.zoom_level()), panned);

            // A new jump leaves nothing to go forward to.
            view.on_previous_view(&PreviousView, window, cx);
            view.on_zoom_to_active_layer(&ZoomToActiveLayer, window, cx);
            let here = view.viewport.center();
            view.status_message = None;
            view.on_next_view(&NextView, window, cx);
            assert_eq!(view.viewport.center(), here);
            assert!(view.status_message.is_some());
        })
        .unwrap();
}

/// The JOSM keymap's digits reach the views through the map's key handler.
#[test]
fn josm_digits_are_view_keys() {
    let mut settings = AppSettings::default();
    apply_keymap(&mut settings, Keymap::Josm, false);
    for (key, id) in [
        ("1", "zoom_to_data"),
        ("2", "zoom_to_active_layer"),
        ("3", "zoom_to_selection"),
        ("8", "previous_view"),
        ("9", "next_view"),
    ] {
        let meaning = MapKey::classify(
            key,
            Modifiers::none(),
            false,
            false,
            EditMode::Select,
            &settings,
        );
        assert_eq!(meaning, MapKey::View(id), "{key}");
    }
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
