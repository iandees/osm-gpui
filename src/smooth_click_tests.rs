//! Smooth mode: clicks and drags place the points of a smooth curve, which
//! becomes one way (one undo step) when finished.

use super::*;
use crate::test_support::*;
use gpui::{point, Pixels, Point, TestAppContext};
use osm_gpui::coordinates::LatLon;
use osm_gpui::selection::FeatureKind;

fn click(view: &mut MapViewer, at: Point<Pixels>, count: usize) {
    view.mode_press(at, gpui::Modifiers::default());
    assert!(view.mode_release(count, at), "the mode owns the press");
}

fn drag(view: &mut MapViewer, from: Point<Pixels>, to: Point<Pixels>) {
    view.mode_press(from, gpui::Modifiers::default());
    assert!(view.mode_release(1, to));
}

fn screen(view: &MapViewer, at: LatLon) -> (f64, f64) {
    let p = view.viewport.geo_to_screen(at);
    (p.x.to_f64(), p.y.to_f64())
}

fn near(a: (f64, f64), b: Point<Pixels>) -> bool {
    (a.0 - b.x.to_f64()).abs() < 0.5 && (a.1 - b.y.to_f64()).abs() < 0.5
}

/// The one way in `layer` that is selected, and its node positions on screen.
fn selected_way(view: &MapViewer, layer: LayerId) -> (Vec<i64>, Vec<(f64, f64)>) {
    let [sel] = view.selected.as_slice() else {
        panic!("one way should be selected, got {:?}", view.selected);
    };
    assert_eq!(sel.kind, FeatureKind::Way);
    let ids = way_node_ids(view, layer, sel.id).unwrap();
    let pts = ids
        .iter()
        .map(|&n| screen(view, node_lat_lon(view, layer, n).unwrap()))
        .collect();
    (ids, pts)
}

#[gpui::test]
fn clicks_make_one_smooth_way_through_every_point(cx: &mut TestAppContext) {
    with_osm(cx, empty_data(), EditMode::Smooth, |view, w, cx, layer| {
        let c = view.viewport.geo_to_screen(LatLon::new(LAT, LON));
        let pts = [
            c + point(px(-150.0), px(0.0)),
            c + point(px(-50.0), px(-60.0)),
            c + point(px(50.0), px(40.0)),
            c + point(px(150.0), px(0.0)),
        ];
        for p in pts {
            click(view, p, 1);
        }
        assert_eq!(osm_counts(view, layer), (0, 0), "nothing until finished");
        assert!(view.mode_state.is_drawing());

        view.finish_smooth(false);
        assert!(!view.mode_state.is_drawing());
        let (ids, screen_pts) = selected_way(view, layer);
        assert!(ids.len() > pts.len(), "the bends get nodes: {}", ids.len());
        assert_ne!(ids.first(), ids.last(), "open");
        // Every clicked point is a node, in order.
        let mut from = 0;
        for p in pts {
            let i = screen_pts[from..]
                .iter()
                .position(|q| near(*q, p))
                .expect("clicked point is a node");
            from += i + 1;
        }
        assert_eq!(view.undo_stack.cursor, 1, "one undo step");
        view.on_undo(&Undo, w, cx);
        assert_eq!(osm_counts(view, layer), (0, 0));
    });
}

#[gpui::test]
fn a_drag_bends_the_curve_out_along_the_handle(cx: &mut TestAppContext) {
    with_osm(
        cx,
        empty_data(),
        EditMode::Smooth,
        |view, _w, _cx, layer| {
            let c = view.viewport.geo_to_screen(LatLon::new(LAT, LON));
            let start = c + point(px(-100.0), px(0.0));
            // Leave the start heading straight up the screen.
            drag(view, start, start + point(px(0.0), px(-80.0)));
            click(view, c + point(px(100.0), px(0.0)), 1);
            view.finish_smooth(false);

            let (_, pts) = selected_way(view, layer);
            assert!(near(pts[0], start));
            assert!(
                pts[1].1 < pts[0].1 - 0.5,
                "the second node is above the start"
            );
            assert!(
                pts.iter().any(|p| p.1 < c.y.to_f64() - 20.0),
                "the curve bulges up"
            );
        },
    );
}

#[gpui::test]
fn a_double_click_finishes_the_curve(cx: &mut TestAppContext) {
    with_osm(
        cx,
        empty_data(),
        EditMode::Smooth,
        |view, _w, _cx, layer| {
            let c = view.viewport.geo_to_screen(LatLon::new(LAT, LON));
            click(view, c + point(px(-100.0), px(0.0)), 1);
            click(view, c + point(px(0.0), px(-50.0)), 1);
            let end = c + point(px(100.0), px(0.0));
            click(view, end, 1);
            click(view, end, 2);
            assert!(!view.mode_state.is_drawing());
            let (ids, pts) = selected_way(view, layer);
            assert!(near(*pts.last().unwrap(), end));
            assert_eq!(osm_counts(view, layer).1, 1);
            assert_eq!(ids.len(), osm_counts(view, layer).0, "no stray nodes");
        },
    );
}

#[gpui::test]
fn clicking_the_first_point_closes_the_curve(cx: &mut TestAppContext) {
    with_osm(
        cx,
        empty_data(),
        EditMode::Smooth,
        |view, _w, _cx, layer| {
            let c = view.viewport.geo_to_screen(LatLon::new(LAT, LON));
            let first = c + point(px(-80.0), px(0.0));
            click(view, first, 1);
            click(view, c + point(px(0.0), px(-80.0)), 1);
            click(view, c + point(px(80.0), px(0.0)), 1);
            click(view, first + point(px(2.0), px(1.0)), 1);
            assert!(!view.mode_state.is_drawing());
            let (ids, _) = selected_way(view, layer);
            assert_eq!(ids.first(), ids.last(), "closed");
            assert!(ids.len() > 4);
        },
    );
}

#[gpui::test]
fn escape_drops_the_curve(cx: &mut TestAppContext) {
    with_osm(cx, empty_data(), EditMode::Smooth, |view, _w, cx, layer| {
        let c = view.viewport.geo_to_screen(LatLon::new(LAT, LON));
        click(view, c, 1);
        click(view, c + point(px(80.0), px(10.0)), 1);
        view.escape(cx);
        assert!(!view.mode_state.is_drawing());
        assert_eq!(view.mode(), EditMode::Smooth);
        assert_eq!(osm_counts(view, layer), (0, 0));
    });
}

#[gpui::test]
fn backspace_takes_back_the_last_point(cx: &mut TestAppContext) {
    with_osm(
        cx,
        empty_data(),
        EditMode::Smooth,
        |view, _w, _cx, _layer| {
            let c = view.viewport.geo_to_screen(LatLon::new(LAT, LON));
            click(view, c, 1);
            click(view, c + point(px(80.0), px(10.0)), 1);
            assert!(view.remove_last_smooth_anchor());
            assert_eq!(view.smooth_progress().unwrap().anchors.len(), 1);
            assert!(view.remove_last_smooth_anchor());
            assert!(!view.mode_state.is_drawing());
            assert!(!view.remove_last_smooth_anchor());
        },
    );
}

#[gpui::test]
fn the_curve_starts_from_an_existing_node(cx: &mut TestAppContext) {
    let data = Build::new().node_at(1, LAT, LON).done();
    with_osm(cx, data, EditMode::Smooth, |view, _w, _cx, layer| {
        let c = view.viewport.geo_to_screen(LatLon::new(LAT, LON));
        click(view, c + point(px(2.0), px(2.0)), 1);
        click(view, c + point(px(100.0), px(-40.0)), 1);
        click(view, c + point(px(200.0), px(0.0)), 1);
        view.finish_smooth(false);
        let (ids, _) = selected_way(view, layer);
        assert_eq!(ids[0], 1, "joined to the existing node");
        assert_eq!(node_lat_lon(view, layer, 1).unwrap(), LatLon::new(LAT, LON));
    });
}

#[gpui::test]
fn a_single_point_makes_nothing(cx: &mut TestAppContext) {
    with_osm(
        cx,
        empty_data(),
        EditMode::Smooth,
        |view, _w, _cx, layer| {
            let c = view.viewport.geo_to_screen(LatLon::new(LAT, LON));
            click(view, c, 1);
            view.finish_smooth(false);
            assert_eq!(osm_counts(view, layer), (0, 0));
            assert!(!view.mode_state.is_drawing());
        },
    );
}
