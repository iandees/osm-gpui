//! Fillet mode: press on a way's corner and drag it inward; on release the
//! corner becomes a circular arc, as one undo step.

use super::*;
use crate::test_support::*;
use gpui::{point, Pixels, Point, TestAppContext};
use osm_gpui::coordinates::LatLon;
use osm_gpui::selection::{FeatureKind, FeatureRef};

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

/// A closed square ring: 1 at the centre, 2 east, 3 north-east, 4 north.
fn square() -> OsmData {
    Build::new()
        .node_at(1, LAT, LON)
        .node_at(2, LAT, LON + 0.001)
        .node_at(3, LAT + 0.001, LON + 0.001)
        .node_at(4, LAT + 0.001, LON)
        .way(10, &[1, 2, 3, 4, 1], &[])
        .done()
}

fn select_nodes(view: &mut MapViewer, layer: LayerId, nodes: &[i64]) {
    view.set_selection(
        nodes
            .iter()
            .map(|&id| FeatureRef {
                layer_id: layer,
                kind: FeatureKind::Node,
                id,
            })
            .collect(),
    );
}

/// The distance in metres between two nodes.
fn metres(view: &MapViewer, layer: LayerId, a: i64, b: i64) -> f64 {
    let (a, b) = (
        node_lat_lon(view, layer, a).unwrap(),
        node_lat_lon(view, layer, b).unwrap(),
    );
    let proj = osm_gpui::geometry::LocalProjection::new(a);
    let p = proj.project(b);
    p.0.hypot(p.1)
}

#[gpui::test]
fn dragging_one_of_several_selected_corners_rounds_them_all(cx: &mut TestAppContext) {
    with_osm(cx, square(), EditMode::Fillet, |view, w, cx, layer| {
        select_nodes(view, layer, &[1, 2]);
        let c = view.viewport.geo_to_screen(LatLon::new(LAT, LON));
        // Far into corner 1 (towards the square's middle), so the radius
        // hits the cap the shared side 1-2 sets.
        view.mode_press(c, gpui::Modifiers::default());
        let to = c + point(px(2000.0), px(-2000.0));
        view.pointer.last_mouse_pos = Some(to);
        let (radius, corners) = view.fillet_preview_radius().unwrap();
        assert_eq!(corners, 2);
        assert!(view.mode_release(1, to));

        let ids = way_node_ids(view, layer, 10).unwrap();
        assert!(ids.len() > 9, "both corners got arcs: {ids:?}");
        assert_eq!(ids.first(), ids.last(), "still closed");
        // Between corners 1 and 2 the arcs leave a straight stretch.
        let i1 = ids.iter().position(|&n| n == 1).unwrap();
        let i2 = ids.iter().position(|&n| n == 2).unwrap();
        let (end1, start2) = (ids[i1 + (i2 - i1) / 2], ids[i1 + (i2 - i1) / 2 + 1]);
        let gap = metres(view, layer, end1, start2);
        assert!(gap > 0.5, "the arcs don't meet: {gap} m");
        // Corners 3 and 4 were not selected and stay put.
        assert_eq!(
            node_lat_lon(view, layer, 3).unwrap(),
            LatLon::new(LAT + 0.001, LON + 0.001)
        );
        assert_eq!(
            node_lat_lon(view, layer, 4).unwrap(),
            LatLon::new(LAT + 0.001, LON)
        );
        // Both corners moved in by the same amount (same radius, same angle).
        let moved = |view: &MapViewer, node: i64, was: LatLon| {
            let p = osm_gpui::geometry::LocalProjection::new(was)
                .project(node_lat_lon(view, layer, node).unwrap());
            p.0.hypot(p.1)
        };
        let m1 = moved(view, 1, LatLon::new(LAT, LON));
        let m2 = moved(view, 2, LatLon::new(LAT, LON + 0.001));
        assert!(m1 > 1.0 && (m1 - m2).abs() < 0.01, "{m1} vs {m2}");
        assert!(radius > 1.0);
        assert_eq!(view.undo_stack.cursor, 1, "one undo step");

        view.on_undo(&Undo, w, cx);
        assert_eq!(way_node_ids(view, layer, 10).unwrap(), vec![1, 2, 3, 4, 1]);
        assert_eq!(osm_counts(view, layer), (4, 1), "the arcs' nodes are gone");
    });
}

#[gpui::test]
fn an_unselected_corner_is_rounded_alone(cx: &mut TestAppContext) {
    with_osm(cx, square(), EditMode::Fillet, |view, _w, _cx, layer| {
        select_nodes(view, layer, &[2, 3]);
        let c = view.viewport.geo_to_screen(LatLon::new(LAT, LON));
        view.mode_press(c, gpui::Modifiers::default());
        view.pointer.last_mouse_pos = Some(c + point(px(15.0), px(-15.0)));
        assert_eq!(view.fillet_preview_radius().unwrap().1, 1);
        assert!(view.mode_release(1, c + point(px(15.0), px(-15.0))));
        assert_eq!(
            node_lat_lon(view, layer, 2).unwrap(),
            LatLon::new(LAT, LON + 0.001)
        );
    });
}

#[gpui::test]
fn shift_clicking_corners_adds_them_to_the_selection(cx: &mut TestAppContext) {
    with_osm(cx, square(), EditMode::Fillet, |view, _w, _cx, layer| {
        let shift = gpui::Modifiers {
            shift: true,
            ..Default::default()
        };
        let click = |view: &mut MapViewer, node: i64, modifiers| {
            let p = screen(view, layer, node);
            let at = point(px(p.0 as f32), px(p.1 as f32));
            view.mode_press(at, modifiers);
            assert!(view.mode_release(1, at));
        };
        click(view, 1, gpui::Modifiers::default());
        click(view, 2, shift);
        click(view, 3, shift);
        let ids: Vec<i64> = view.selected.iter().map(|f| f.id).collect();
        assert_eq!(ids, vec![1, 2, 3]);
        click(view, 2, shift);
        let ids: Vec<i64> = view.selected.iter().map(|f| f.id).collect();
        assert_eq!(ids, vec![1, 3], "a second shift-click deselects");
        click(view, 3, gpui::Modifiers::default());
        let ids: Vec<i64> = view.selected.iter().map(|f| f.id).collect();
        assert_eq!(ids, vec![3], "a plain click selects just that corner");
    });
}

#[gpui::test]
fn the_drag_previews_its_radius(cx: &mut TestAppContext) {
    with_osm(cx, l_way(), EditMode::Fillet, |view, _w, _cx, _layer| {
        let c = view.viewport.geo_to_screen(LatLon::new(LAT, LON));
        view.mode_press(c, gpui::Modifiers::default());
        assert!(view.fillet_drag().is_some());
        view.pointer.last_mouse_pos = Some(c + point(px(-10.0), px(-10.0)));
        let small = view.fillet_preview_radius().unwrap().0;
        view.pointer.last_mouse_pos = Some(c + point(px(-20.0), px(-20.0)));
        let big = view.fillet_preview_radius().unwrap().0;
        assert!(small > 0.0 && big > small, "{small} then {big}");
    });
}
