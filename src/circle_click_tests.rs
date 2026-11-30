//! Circle mode: two clicks (centre, radius) create one closed way of evenly
//! spaced nodes as a single undo step; the vertex count is adjustable.

use super::*;
use crate::test_support::*;
use gpui::{point, TestAppContext};
use osm_gpui::coordinates::LatLon;

#[gpui::test]
fn two_clicks_make_one_circle_and_one_undo_removes_it(cx: &mut TestAppContext) {
    with_osm(cx, empty_data(), EditMode::Circle, |view, w, cx, layer| {
        let c = view.viewport.geo_to_screen(LatLon::new(LAT, LON));
        let edge = c + point(px(80.0), px(0.0));

        crate::modes::circle::click(view, c, false);
        assert!(view.circle_progress().is_some());
        assert_eq!(osm_counts(view, layer), (0, 0), "nothing is created early");

        crate::modes::circle::click(view, edge, false);
        assert!(view.circle_progress().is_none());
        let sides = osm_gpui::circle::DEFAULT_SIDES;
        assert_eq!(osm_counts(view, layer), (sides, 1));
        assert_eq!(view.undo_stack.cursor, 1, "one undo step");

        // The new way is closed, untagged and selected.
        let [sel] = view.selected.as_slice() else {
            panic!("the new way should be selected");
        };
        let editable = view
            .layer_manager
            .find_layer(layer)
            .unwrap()
            .as_editable()
            .unwrap();
        let ids = editable.way_node_ids(WayId(sel.id)).unwrap();
        assert_eq!(ids.len(), sides + 1);
        assert_eq!(ids.first(), ids.last());

        // Every node is 80 px from the centre, and the first is the click.
        for &id in &ids[..sides] {
            let p = view
                .viewport
                .geo_to_screen(editable.node_lat_lon(id).unwrap());
            let d = (p.x.to_f64() - c.x.to_f64()).hypot(p.y.to_f64() - c.y.to_f64());
            assert!((d - 80.0).abs() < 0.5, "off the circle by {}", d - 80.0);
        }
        let first = view
            .viewport
            .geo_to_screen(editable.node_lat_lon(ids[0]).unwrap());
        assert!((first.x.to_f64() - edge.x.to_f64()).abs() < 0.5);

        view.on_undo(&Undo, w, cx);
        assert_eq!(osm_counts(view, layer), (0, 0), "undo removes the circle");
    });
}

#[gpui::test]
fn the_vertex_count_follows_the_setting_and_stays_in_range(cx: &mut TestAppContext) {
    with_osm(
        cx,
        empty_data(),
        EditMode::Circle,
        |view, _w, _cx, layer| {
            let c = view.viewport.geo_to_screen(LatLon::new(LAT, LON));
            view.step_circle_sides(-100);
            assert_eq!(view.circle_sides, osm_gpui::circle::MIN_SIDES);
            view.step_circle_sides(8);
            assert_eq!(view.circle_sides, 11);

            crate::modes::circle::click(view, c, false);
            crate::modes::circle::click(view, c + point(px(50.0), px(0.0)), false);
            assert_eq!(osm_counts(view, layer), (11, 1));

            view.step_circle_sides(10_000);
            assert_eq!(view.circle_sides, osm_gpui::circle::MAX_SIDES);
        },
    );
}

#[gpui::test]
fn a_click_on_the_centre_makes_no_circle(cx: &mut TestAppContext) {
    with_osm(
        cx,
        empty_data(),
        EditMode::Circle,
        |view, _w, _cx, layer| {
            let c = view.viewport.geo_to_screen(LatLon::new(LAT, LON));
            crate::modes::circle::click(view, c, false);
            crate::modes::circle::click(view, c + point(px(1.0), px(1.0)), false);
            assert!(
                view.circle_progress().is_some(),
                "still waiting for a radius"
            );
            assert_eq!(osm_counts(view, layer), (0, 0));
        },
    );
}

#[gpui::test]
fn escape_drops_the_circle_then_leaves_the_mode(cx: &mut TestAppContext) {
    with_osm(
        cx,
        empty_data(),
        EditMode::Circle,
        |view, _w, cx, _layer| {
            let c = view.viewport.geo_to_screen(LatLon::new(LAT, LON));
            crate::modes::circle::click(view, c, false);
            view.escape(cx);
            assert!(view.circle_progress().is_none());
            assert_eq!(view.mode(), EditMode::Circle);
            view.escape(cx);
            assert_eq!(view.mode(), EditMode::Select);
        },
    );
}

#[gpui::test]
fn scrolling_changes_the_vertex_count_only_once_the_centre_is_placed(cx: &mut TestAppContext) {
    with_osm(
        cx,
        empty_data(),
        EditMode::Circle,
        |view, _w, _cx, _layer| {
            let c = view.viewport.geo_to_screen(LatLon::new(LAT, LON));
            let scroll = |dy: f32, modifiers: gpui::Modifiers| gpui::ScrollWheelEvent {
                position: c,
                delta: gpui::ScrollDelta::Lines(point(0.0, dy)),
                modifiers,
                touch_phase: gpui::TouchPhase::Moved,
            };
            let none = gpui::Modifiers::default();
            let before = view.circle_sides;
            assert!(!view.circle_scroll(&scroll(1.0, none)), "no centre: zoom");
            assert_eq!(view.circle_sides, before);

            crate::modes::circle::click(view, c, false);
            assert!(view.circle_scroll(&scroll(1.0, none)));
            assert_eq!(view.circle_sides, before + 1);
            assert!(view.circle_scroll(&scroll(-3.0, none)));
            assert_eq!(view.circle_sides, before - 2);
            assert!(
                !view.circle_scroll(&scroll(1.0, gpui::Modifiers::command())),
                "Cmd-scroll still zooms"
            );
        },
    );
}
