//! The command palette's non-command rows: positions, tag queries and
//! presets, picked through the real palette and handled by the map viewer.

use super::{active, select_features, setup, tags_of, CENTER_LAT, CENTER_LON};
use crate::{MapViewer, ShowCommandPalette};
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

#[gpui::test]
fn several_selected_features_get_no_preset_rows(cx: &mut TestAppContext) {
    let window = setup(cx);
    window
        .update(cx, |view, _window, _cx| {
            let layer = active(view);
            select_features(view, layer, &[(Node, 1), (Node, 2)]);
            assert!(view.palette_options().presets.is_none());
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
