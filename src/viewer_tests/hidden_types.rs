//! The edits that set a feature's type without a picker (typed and pasted
//! tags, drawing a building) while the Map Features filter that would hold it
//! is hidden: they go ahead, and the status line says where the feature went.

use super::{active, select_features, setup, status, tags_of};
use crate::{EditMode, MapViewer, TagEditContext};
use gpui::TestAppContext;
use osm_gpui::selection::FeatureKind::Way;
use osm_gpui::tags::Tags;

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

/// Type `key=value` into a new tag row of way 10.
fn type_tag(view: &mut MapViewer, key: &str, value: &str) {
    let ctx = TagEditContext {
        features: vec![osm_gpui::selection::FeatureRef {
            layer_id: active(view),
            kind: Way,
            id: 10,
        }],
        original_key: String::new(),
        original_value: String::new(),
        is_add: true,
    };
    view.apply_tag_edit(&ctx, key, value);
}

#[gpui::test]
fn a_typed_tag_the_hidden_filter_claims_is_applied_and_reported(cx: &mut TestAppContext) {
    let window = setup(cx);
    window
        .update(cx, |view, _window, _cx| {
            let layer = active(view);
            select_features(view, layer, &[(Way, 10)]);
            hide_filters(view, &["traffic_roads"]);
            view.status_message = None;

            type_tag(view, "highway", "residential");
            assert!(
                tags_of(view, Way, 10).contains(&("highway".into(), "residential".into())),
                "the edit is applied, not refused"
            );
            let said = status(view).unwrap_or_default();
            assert!(
                said.contains("Traffic roads"),
                "the filter is named: {said}"
            );

            // Further typing inside the filter the way is in already is no
            // news.
            view.status_message = None;
            type_tag(view, "highway", "primary");
            assert_eq!(status(view), None, "already in the hidden filter");
        })
        .unwrap();
}

#[gpui::test]
fn a_typed_tag_for_a_filter_that_is_shown_says_nothing(cx: &mut TestAppContext) {
    let window = setup(cx);
    window
        .update(cx, |view, _window, _cx| {
            let layer = active(view);
            select_features(view, layer, &[(Way, 10)]);
            hide_filters(view, &["paths"]);
            view.status_message = None;

            type_tag(view, "highway", "residential");
            assert_eq!(status(view), None);

            // Nothing hidden at all: nothing to check.
            hide_filters(view, &[]);
            type_tag(view, "name", "Main Street");
            assert_eq!(status(view), None);
        })
        .unwrap();
}

#[gpui::test]
fn pasted_tags_the_hidden_filter_claims_are_applied_and_reported(cx: &mut TestAppContext) {
    let window = setup(cx);
    window
        .update(cx, |view, _window, cx| {
            let layer = active(view);
            select_features(view, layer, &[(Way, 10)]);
            hide_filters(view, &["traffic_roads"]);
            view.clipboards
                .set_tags(Tags::from([("highway", "residential")]));
            view.status_message = None;

            view.run_selection_action("paste_tags", cx);
            assert!(tags_of(view, Way, 10).contains(&("highway".into(), "residential".into())));
            let said = status(view).unwrap_or_default();
            assert!(
                said.contains("Traffic roads"),
                "the filter is named: {said}"
            );
        })
        .unwrap();
}

#[gpui::test]
fn entering_building_mode_with_buildings_hidden_says_so(cx: &mut TestAppContext) {
    let window = setup(cx);
    window
        .update(cx, |view, _window, _cx| {
            hide_filters(view, &["traffic_roads"]);
            view.status_message = None;
            view.switch_to_mode(EditMode::Building);
            assert_eq!(status(view), None, "buildings are shown");

            view.switch_to_mode(EditMode::Select);
            hide_filters(view, &["buildings"]);
            view.switch_to_mode(EditMode::Building);
            let said = status(view).unwrap_or_default();
            assert!(said.contains("Buildings"), "the filter is named: {said}");

            // Staying in the mode does not repeat it.
            view.status_message = None;
            view.switch_to_mode(EditMode::Building);
            assert_eq!(status(view), None);
        })
        .unwrap();
}
