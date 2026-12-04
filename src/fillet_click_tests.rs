//! Fillet mode: press on a way's corner and drag it inward; on release the
//! corner becomes a circular arc, as one undo step.

use super::*;
use crate::test_support::*;
use gpui::{point, Pixels, Point, TestAppContext};
use osm_gpui::coordinates::LatLon;
use osm_gpui::selection::FeatureKind;

/// An L: node 1 west of the centre, corner 2 at the centre, node 3 north.
fn l_way() -> OsmData {
    Build::new()
        .node_at(1, LAT, LON - 0.001)
        .node_at(2, LAT, LON)
        .node_at(3, LAT + 0.001, LON)
        .way(10, &[1, 2, 3], &[])
        .done()
}

/// The same L as two ways that meet at the corner.
fn two_ways() -> OsmData {
    Build::new()
        .node_at(1, LAT, LON - 0.001)
        .node_at(2, LAT, LON)
        .node_at(3, LAT + 0.001, LON)
        .way(10, &[1, 2], &[])
        .way(11, &[2, 3], &[])
        .done()
}

fn screen(view: &MapViewer, layer: LayerId, node: i64) -> (f64, f64) {
    let p = view
        .viewport
        .geo_to_screen(node_lat_lon(view, layer, node).unwrap());
    (p.x.to_f64(), p.y.to_f64())
}

fn drag(view: &mut MapViewer, from: Point<Pixels>, to: Point<Pixels>) {
    view.mode_press(from, gpui::Modifiers::default());
    view.pointer.last_mouse_pos = Some(to);
    assert!(view.mode_release(1, to), "the mode owns the press");
}

/// The centre and radius (screen pixels) of the circle through three points.
fn circle(a: (f64, f64), b: (f64, f64), c: (f64, f64)) -> ((f64, f64), f64) {
    let d = 2.0 * (a.0 * (b.1 - c.1) + b.0 * (c.1 - a.1) + c.0 * (a.1 - b.1));
    let sq = |p: (f64, f64)| p.0 * p.0 + p.1 * p.1;
    let ux = (sq(a) * (b.1 - c.1) + sq(b) * (c.1 - a.1) + sq(c) * (a.1 - b.1)) / d;
    let uy = (sq(a) * (c.0 - b.0) + sq(b) * (a.0 - c.0) + sq(c) * (b.0 - a.0)) / d;
    ((ux, uy), ((a.0 - ux).powi(2) + (a.1 - uy).powi(2)).sqrt())
}

#[gpui::test]
fn dragging_a_corner_in_rounds_it_with_an_arc(cx: &mut TestAppContext) {
    with_osm(cx, l_way(), EditMode::Fillet, |view, w, cx, layer| {
        let c = view.viewport.geo_to_screen(LatLon::new(LAT, LON));
        // Into the angle: towards node 1 (west) and node 3 (north).
        let to = c + point(px(-15.0), px(-15.0));
        drag(view, c, to);

        let ids = way_node_ids(view, layer, 10).unwrap();
        assert!(ids.len() >= 5, "the arc adds nodes: {ids:?}");
        assert_eq!((ids[0], *ids.last().unwrap()), (1, 3));
        // The corner node stays, in the middle of the arc, pulled in along
        // the drag but lagging behind the cursor.
        let mid = ids.iter().position(|&n| n == 2).unwrap();
        assert_eq!(mid, ids.len() / 2);
        let p2 = screen(view, layer, 2);
        let (dx, dy) = (p2.0 - c.x.to_f64(), p2.1 - c.y.to_f64());
        assert!((dx - dy).abs() < 1.0, "on the bisector: {dx}, {dy}");
        let pulled = dx.hypot(dy);
        let dragged = 15.0_f64.hypot(15.0);
        assert!(
            pulled > 1.0 && pulled <= dragged * osm_gpui::fillet::PULL_GAIN + 0.5,
            "the apex lags the cursor: {pulled} of {dragged}"
        );
        // Every arc node is on one circle.
        let arc: Vec<(f64, f64)> = ids[1..ids.len() - 1]
            .iter()
            .map(|&n| screen(view, layer, n))
            .collect();
        let (centre, r) = circle(arc[0], arc[arc.len() / 2], arc[arc.len() - 1]);
        for p in &arc {
            let d = ((p.0 - centre.0).powi(2) + (p.1 - centre.1).powi(2)).sqrt();
            assert!((d - r).abs() < 0.5, "off the circle by {}", d - r);
        }
        assert_eq!(view.undo_stack.cursor, 1, "one undo step");
        assert_eq!(view.selected.len(), 1, "the way is selected");

        view.on_undo(&Undo, w, cx);
        assert_eq!(way_node_ids(view, layer, 10).unwrap(), vec![1, 2, 3]);
        assert_eq!(node_lat_lon(view, layer, 2).unwrap(), LatLon::new(LAT, LON));
        assert_eq!(osm_counts(view, layer), (3, 1), "the arc's nodes are gone");
    });
}

#[gpui::test]
fn two_ways_meeting_at_the_corner_both_get_half_the_arc(cx: &mut TestAppContext) {
    with_osm(cx, two_ways(), EditMode::Fillet, |view, _w, _cx, layer| {
        let c = view.viewport.geo_to_screen(LatLon::new(LAT, LON));
        drag(view, c, c + point(px(-15.0), px(-15.0)));

        let a = way_node_ids(view, layer, 10).unwrap();
        let b = way_node_ids(view, layer, 11).unwrap();
        assert_eq!(
            (a[0], *a.last().unwrap()),
            (1, 2),
            "still ends at the corner"
        );
        assert_eq!((b[0], *b.last().unwrap()), (2, 3), "still starts at it");
        assert!(a.len() > 2 && b.len() > 2);
        assert_eq!(a.len(), b.len(), "the arc is split evenly");
        assert_eq!(view.selected.len(), 2, "both ways are selected");
    });
}

#[gpui::test]
fn a_click_on_a_corner_selects_it_and_changes_nothing(cx: &mut TestAppContext) {
    with_osm(cx, l_way(), EditMode::Fillet, |view, _w, _cx, layer| {
        let c = view.viewport.geo_to_screen(LatLon::new(LAT, LON));
        drag(view, c, c + point(px(1.0), px(0.0)));
        assert_eq!(way_node_ids(view, layer, 10).unwrap(), vec![1, 2, 3]);
        assert_eq!(view.undo_stack.cursor, 0);
        let [sel] = view.selected.as_slice() else {
            panic!("the corner should be selected");
        };
        assert_eq!((sel.kind, sel.id), (FeatureKind::Node, 2));
    });
}

#[gpui::test]
fn dragging_outward_does_nothing(cx: &mut TestAppContext) {
    with_osm(cx, l_way(), EditMode::Fillet, |view, _w, _cx, layer| {
        let c = view.viewport.geo_to_screen(LatLon::new(LAT, LON));
        drag(view, c, c + point(px(15.0), px(15.0)));
        assert_eq!(way_node_ids(view, layer, 10).unwrap(), vec![1, 2, 3]);
        assert_eq!(view.undo_stack.cursor, 0);
    });
}

#[gpui::test]
fn an_end_node_is_not_a_corner(cx: &mut TestAppContext) {
    with_osm(cx, l_way(), EditMode::Fillet, |view, _w, _cx, layer| {
        let p1 = screen(view, layer, 1);
        let at = point(px(p1.0 as f32), px(p1.1 as f32));
        view.mode_press(at, gpui::Modifiers::default());
        assert!(view.fillet_drag().is_none());
        assert!(view.fillet_corner_at(at).is_none());
    });
}

#[gpui::test]
fn the_drag_previews_its_radius(cx: &mut TestAppContext) {
    with_osm(cx, l_way(), EditMode::Fillet, |view, _w, _cx, _layer| {
        let c = view.viewport.geo_to_screen(LatLon::new(LAT, LON));
        view.mode_press(c, gpui::Modifiers::default());
        assert!(view.fillet_drag().is_some());
        view.pointer.last_mouse_pos = Some(c + point(px(-10.0), px(-10.0)));
        let small = view.fillet_preview_radius().unwrap();
        view.pointer.last_mouse_pos = Some(c + point(px(-20.0), px(-20.0)));
        let big = view.fillet_preview_radius().unwrap();
        assert!(small > 0.0 && big > small, "{small} then {big}");
    });
}
