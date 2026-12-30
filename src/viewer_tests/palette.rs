//! The command palette's non-command rows: positions, tag queries and
//! presets, picked through the real palette and handled by the map viewer.

use super::{active, select_features, setup, status, tags_of, CENTER_LAT, CENTER_LON};
use crate::{GoToPlace, MapViewer, ShowCommandPalette};
use gpui::TestAppContext;
use osm_gpui::coordinates::LatLon;
use osm_gpui::selection::FeatureKind::{Node, Way};
use osm_gpui::ui::command_palette::{PresetMode, Row};

/// Open the palette, type `query`, and pick the first row `pick` accepts,
/// returning the rows listed. All in one update: the palette closes before
/// the window draws (the test window has no gpui-component root, which the
/// search field needs to paint). The host's answer to the query change (the
/// Find count) is asked for directly, as the event would only arrive after
/// the update.
fn pick(
    cx: &mut TestAppContext,
    window: gpui::WindowHandle<MapViewer>,
    query: &str,
    pick: impl Fn(&Row) -> bool,
) -> Vec<Row> {
    window
        .update(cx, |view, window, cx| {
            view.on_show_command_palette(&ShowCommandPalette, window, cx);
            let palette = view.dialogs.command_palette.clone().expect("palette opens");
            palette.update(cx, |p, cx| p.set_query(query, window, cx));
            view.palette_query_changed(&palette, query.trim(), cx);
            palette.update(cx, |p, cx| {
                let rows = p.rows().to_vec();
                let at = rows
                    .iter()
                    .position(&pick)
                    .unwrap_or_else(|| panic!("no such row for {query:?}: {rows:?}"));
                p.run_at(at, cx);
                rows
            })
        })
        .unwrap()
}

#[gpui::test]
fn a_typed_position_moves_the_map_there(cx: &mut TestAppContext) {
    let window = setup(cx);
    pick(cx, window, "51.5, -0.12", |r| matches!(r, Row::GoTo(_)));
    window
        .update(cx, |view, _window, _cx| {
            assert!(view.dialogs.command_palette.is_none(), "picking closes it");
            let LatLon { lat, lon } = view.viewport.center();
            assert!((lat - 51.5).abs() < 1e-6 && (lon + 0.12).abs() < 1e-6);
            assert!(view.viewport.zoom_level() >= 17.0);
        })
        .unwrap();

    pick(
        cx,
        window,
        "https://www.openstreetmap.org/#map=12/40.0/-75.0",
        |r| matches!(r, Row::GoTo(_)),
    );
    window
        .update(cx, |view, _window, _cx| {
            assert_eq!(view.viewport.zoom_level(), 12.0);
        })
        .unwrap();
}

#[gpui::test]
fn a_tag_query_selects_what_it_matches_and_shows_the_count(cx: &mut TestAppContext) {
    let window = setup(cx);
    let rows = pick(cx, window, "type:node", |r| matches!(r, Row::Find { .. }));
    assert_eq!(
        rows[0],
        Row::Find {
            query: "type:node".into(),
            count: Some(2),
            tag_like: true
        }
    );
    window
        .update(cx, |view, _window, _cx| {
            let kinds: Vec<_> = view.selected.iter().map(|f| (f.kind, f.id)).collect();
            assert_eq!(kinds, [(Node, 1), (Node, 2)]);
        })
        .unwrap();
}

#[gpui::test]
fn with_nothing_selected_a_preset_adds_a_point_at_the_map_centre(cx: &mut TestAppContext) {
    let window = setup(cx);
    let steps = window
        .update(cx, |view, _window, _cx| {
            view.set_selection(Vec::new());
            view.undo_stack.actions.len()
        })
        .unwrap();
    pick(
        cx,
        window,
        "bench",
        |r| matches!(r, Row::Preset { id, .. } if id == "amenity/bench"),
    );
    window
        .update(cx, |view, _window, _cx| {
            let [added] = view.selected.as_slice() else {
                panic!("the new point is selected: {:?}", view.selected);
            };
            assert_eq!(added.kind, Node);
            assert!(tags_of(view, Node, added.id).contains(&("amenity".into(), "bench".into())));
            let at = super::node_position(view, added.id);
            assert!((at.lat - CENTER_LAT).abs() < 1e-6 && (at.lon - CENTER_LON).abs() < 1e-6);
            assert_eq!(view.undo_stack.actions.len(), steps + 1, "one undo step");
        })
        .unwrap();
}

#[gpui::test]
fn with_one_feature_selected_a_preset_changes_it(cx: &mut TestAppContext) {
    let window = setup(cx);
    window
        .update(cx, |view, _window, _cx| {
            let layer = active(view);
            select_features(view, layer, &[(Way, 10)]);
            let options = view.palette_options();
            assert_eq!(options.presets.map(|s| s.mode), Some(PresetMode::Apply));
        })
        .unwrap();
    pick(
        cx,
        window,
        "residential road",
        |r| matches!(r, Row::Preset { id, .. } if id == "highway/residential"),
    );
    window
        .update(cx, |view, _window, _cx| {
            assert!(tags_of(view, Way, 10).contains(&("highway".into(), "residential".into())));
        })
        .unwrap();
}

/// Hide the Map Features filters keyed `keys`, and show the others.
fn hide_filters(view: &mut MapViewer, keys: &[&str]) {
    let hidden: Vec<String> = keys.iter().map(|k| k.to_string()).collect();
    let layer = active(view);
    view.layer_manager
        .find_layer_mut(layer)
        .and_then(|l| l.as_osm_mut())
        .expect("an OSM layer")
        .set_feature_filters(std::sync::Arc::new(
            osm_gpui::feature_filters::FeatureFilterSet::new(&[], &hidden),
        ));
}

#[gpui::test]
fn a_preset_a_hidden_filter_would_claim_is_refused(cx: &mut TestAppContext) {
    let window = setup(cx);
    let residential = |r: &Row| matches!(r, Row::Preset { id, .. } if id == "highway/residential");
    window
        .update(cx, |view, _window, _cx| {
            let layer = active(view);
            select_features(view, layer, &[(Way, 10)]);
            hide_filters(view, &["traffic_roads"]);
        })
        .unwrap();
    pick(cx, window, "residential road", residential);
    window
        .update(cx, |view, _window, _cx| {
            assert!(tags_of(view, Way, 10).is_empty(), "nothing is applied");
            let said = status(view).unwrap_or_default();
            assert!(
                said.contains("Traffic roads"),
                "the filter is named: {said}"
            );
            // A hidden filter the type does not belong to is no obstacle.
            hide_filters(view, &["paths"]);
        })
        .unwrap();
    pick(cx, window, "residential road", residential);
    window
        .update(cx, |view, _window, _cx| {
            assert!(tags_of(view, Way, 10).contains(&("highway".into(), "residential".into())));
        })
        .unwrap();
}

#[gpui::test]
fn with_points_hidden_a_preset_adds_no_point(cx: &mut TestAppContext) {
    let window = setup(cx);
    let steps = window
        .update(cx, |view, _window, _cx| {
            view.set_selection(Vec::new());
            hide_filters(view, &["points"]);
            view.undo_stack.actions.len()
        })
        .unwrap();
    pick(
        cx,
        window,
        "bench",
        |r| matches!(r, Row::Preset { id, .. } if id == "amenity/bench"),
    );
    window
        .update(cx, |view, _window, _cx| {
            assert!(view.selected.is_empty(), "no point is added or selected");
            assert_eq!(view.undo_stack.actions.len(), steps, "no undo step");
            let said = status(view).unwrap_or_default();
            assert!(said.contains("Points"), "the filter is named: {said}");
        })
        .unwrap();
}

#[gpui::test]
fn several_selected_features_are_offered_presets_to_apply(cx: &mut TestAppContext) {
    let window = setup(cx);
    window
        .update(cx, |view, _window, _cx| {
            let layer = active(view);
            select_features(view, layer, &[(Node, 1), (Node, 2)]);
            let scope = view.palette_options().presets.expect("preset rows");
            assert_eq!(scope.mode, PresetMode::Apply);
            assert_eq!(scope.required.len(), 2, "each point is asked");
            assert!(view.palette_options().find);
        })
        .unwrap();
}

#[gpui::test]
fn typing_a_place_name_offers_a_search_but_sends_nothing(cx: &mut TestAppContext) {
    use osm_gpui::http::fake::FakeClient;
    use std::sync::Arc;

    let window = setup(cx);
    let client = Arc::new(FakeClient::new(Vec::new()));
    let http: Arc<dyn osm_gpui::http::HttpClient> = client.clone();
    window
        .update(cx, |view, window, cx| {
            view.http = http;
            view.on_show_command_palette(&ShowCommandPalette, window, cx);
            let palette = view.dialogs.command_palette.clone().unwrap();
            for text in ["pit", "pitts", "pittsburgh"] {
                palette.update(cx, |p, cx| p.set_query(text, window, cx));
                view.palette_query_changed(&palette, text, cx);
            }
            palette.update(cx, |p, cx| {
                assert_eq!(
                    p.rows().last(),
                    Some(&Row::SearchPlaces {
                        query: "pittsburgh".into()
                    })
                );
                // Close before the window draws (see `pick`).
                p.press_cancel(cx);
            });
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(client.request_count(), 0, "nothing is sent while typing");
}

/// View > Go to Place…: typing lists only the place search, Enter asks for
/// it, and picking a place found moves the map. All in one update, like
/// `pick`: the palette's events reach the host only after it, so the host's
/// part is asked for directly.
#[gpui::test]
fn go_to_place_searches_on_enter_and_moves_the_map_to_the_place(cx: &mut TestAppContext) {
    use osm_gpui::geocode::Place;

    let window = setup(cx);
    window
        .update(cx, |view, window, cx| {
            view.on_go_to_place(&GoToPlace, window, cx);
            let palette = view.dialogs.command_palette.clone().expect("palette opens");
            palette.update(cx, |p, cx| {
                // No commands: nothing is listed until something is typed.
                assert!(p.rows().is_empty(), "{:?}", p.rows());
                // "add" names commands, but here it is only a place to look up.
                p.set_query("add", window, cx);
                assert_eq!(
                    p.rows(),
                    [Row::SearchPlaces {
                        query: "add".into()
                    }]
                );
                p.set_query("40.44, -79.98", window, cx);
                assert!(matches!(p.rows(), [Row::GoTo(_)]));
                p.set_query("pittsburgh", window, cx);
            });
            view.palette_query_changed(&palette, "pittsburgh", cx);
            assert!(
                !view.place_lookup.pending(),
                "nothing asked for while typing"
            );
            palette.update(cx, |p, cx| {
                assert_eq!(
                    p.rows(),
                    [Row::SearchPlaces {
                        query: "pittsburgh".into()
                    }]
                );
                // Enter picks the highlighted row, the first: the search
                // starts (its row gives way while it runs).
                assert_eq!(p.selected_path(), p.shown_paths().first().cloned());
                p.run_at(0, cx);
                assert!(p.rows().is_empty(), "{:?}", p.rows());
            });
            view.palette_search_places(&palette, "pittsburgh", cx);
            assert!(view.place_lookup.pending(), "the search waits to be sent");

            // The answer, as `place_poll` hands it over.
            let found = vec![Place {
                name: "Pittsburgh, PA".into(),
                lat: 40.44,
                lon: -79.99,
                bounds: None,
            }];
            palette.update(cx, |p, cx| {
                p.set_places("pittsburgh", found, cx);
                assert_eq!(p.rows(), [Row::Place(0)]);
                p.run_at(0, cx);
            });
        })
        .unwrap();
    window
        .update(cx, |view, _window, _cx| {
            assert!(view.dialogs.command_palette.is_none(), "picking closes it");
            assert!(!view.place_lookup.pending());
            let LatLon { lat, lon } = view.viewport.center();
            assert!((lat - 40.44).abs() < 1e-6 && (lon + 79.99).abs() < 1e-6);
        })
        .unwrap();
}

/// Go to Place is bound to Cmd/Ctrl-L on the map, and its View menu item is
/// one of the palette's commands, with that shortcut.
#[gpui::test]
fn go_to_place_has_a_shortcut_and_a_palette_entry(cx: &mut TestAppContext) {
    let window = setup(cx);
    let settings = osm_gpui::settings_store::AppSettings::default();
    let bindings = crate::key_bindings_from_settings(&settings, cfg!(target_os = "macos"));
    let binding = bindings
        .iter()
        .find(|b| b.action().as_any().is::<GoToPlace>())
        .expect("Go to Place is bound");
    let expected = gpui::Keystroke::parse("secondary-l").unwrap();
    assert_eq!(binding.keystrokes()[0].modifiers(), &expected.modifiers);
    assert_eq!(binding.keystrokes()[0].key(), "l");
    assert!(format!("{binding:?}").contains(crate::MAP_VIEWER_KEY_CONTEXT));

    cx.update(|cx| cx.bind_keys(bindings));
    window
        .update(cx, |view, _window, cx| {
            let (center, state) = view.imagery_menu_context();
            let entries = crate::menu::palette_entries(cx, center, state, view.menu_toggles());
            let entry = entries
                .iter()
                .find(|e| e.action.as_any().is::<GoToPlace>())
                .expect("listed in the palette");
            assert_eq!(entry.path, "View › Go to Place…");
            assert!(entry.shortcut.is_some());
        })
        .unwrap();
}
