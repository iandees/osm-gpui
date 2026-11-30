//! What exactly one Add-mode click creates, how many undo steps it records,
//! and whether one undo returns the layer to its baseline (pending count 0
//! and no modified marker). Covers empty map, OSM node / way, and every kind
//! of GPX / GeoJSON reference snap target.

use super::*;
use crate::test_support::*;
use gpui::{point, size, TestAppContext};
use osm_gpui::coordinates::LatLon;
use osm_gpui::reference::{Builder, FeatureKind as RefKind, Format};

/// A standalone OSM node that a reference vertex also sits on.
const NODE_3: LatLon = LatLon::new(LAT + 0.0006, LON - 0.0005);
/// Reference line A: two vertices, well away from all OSM data.
const A_V1: LatLon = LatLon::new(LAT - 0.0006, LON - 0.0007);
const A_V2: LatLon = LatLon::new(LAT - 0.0006, LON + 0.0003);
/// A reference marker (waypoint).
const MARKER: LatLon = LatLon::new(LAT - 0.0006, LON + 0.0007);

/// Way 10 from node 1 to node 2 through the viewport centre, plus the
/// standalone node 3.
fn osm_data() -> OsmData {
    Build::new()
        .node_at(1, LAT, LON - 0.001)
        .node_at(2, LAT, LON + 0.001)
        .node_at(3, NODE_3.lat, NODE_3.lon)
        .way(10, &[1, 2], &[])
        .done()
}

fn gpx(lines: &[&[LatLon]], markers: &[LatLon]) -> osm_gpui::reference::ReferenceData {
    let mut b = Builder::new(Format::Gpx);
    for line in lines {
        let f = b.feature(RefKind::Track, "", Some("Track".into()), vec![]);
        b.line(f, line).unwrap();
    }
    for &at in markers {
        let f = b.feature(RefKind::Waypoint, "", Some("Marker".into()), vec![]);
        b.point(f, at).unwrap();
    }
    b.finish().unwrap()
}

/// Run `f` on a view with the OSM layer active (baseline: nothing pending,
/// nothing modified), in Add mode, plus the given reference layers.
fn with_refs(
    cx: &mut TestAppContext,
    refs: impl FnOnce(&Viewport) -> Vec<osm_gpui::reference::ReferenceData> + 'static,
    f: impl FnOnce(&mut MapViewer, &mut Window, &mut Context<MapViewer>, LayerId) + 'static,
) {
    with_osm(cx, osm_data(), EditMode::Add, move |view, w, cx, layer| {
        for (i, data) in refs(&view.viewport).into_iter().enumerate() {
            view.add_reference_dataset(format!("ref{i}"), data, cx);
        }
        // add_reference_dataset re-fits the viewport; restore ours.
        view.viewport = Viewport::new(LatLon::new(LAT, LON), 18.0, size(px(800.0), px(600.0)));
        view.active_layer = Some(layer);
        f(view, w, cx, layer);
    });
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
struct Outcome {
    nodes: usize,
    ways: usize,
    pending: usize,
    steps: usize,
}

fn state(view: &MapViewer, layer: LayerId) -> Outcome {
    let l = view.layer_manager.find_layer(layer).unwrap();
    let osm = l.as_osm().unwrap();
    let data = osm.get_osm_data().unwrap();
    Outcome {
        nodes: data.nodes.len(),
        ways: data.ways.len(),
        pending: view.active_layer_pending().unwrap(),
        steps: view.undo_stack.cursor,
    }
}

fn is_modified(view: &MapViewer, layer: LayerId) -> bool {
    view.layer_manager
        .find_layer(layer)
        .unwrap()
        .as_osm()
        .unwrap()
        .is_modified()
}

/// The screen position of the data's centre. The test window is laid out
/// (and the viewport resized) after the first update, so positions are always
/// taken relative to this rather than as absolute pixels.
fn center(view: &MapViewer) -> gpui::Point<gpui::Pixels> {
    view.viewport.geo_to_screen(LatLon::new(LAT, LON))
}

/// A spot far from every OSM and reference feature.
fn far(view: &MapViewer) -> gpui::Point<gpui::Pixels> {
    center(view) + point(px(300.0), px(200.0))
}

fn screen(view: &MapViewer, p: LatLon) -> gpui::Point<gpui::Pixels> {
    view.viewport.geo_to_screen(p)
}

/// Perform exactly one Add click and return the change it made relative to
/// the baseline; then undo once and assert the baseline is fully restored.
fn one_click_then_undo(
    view: &mut MapViewer,
    window: &mut Window,
    cx: &mut Context<MapViewer>,
    layer: LayerId,
    pt: gpui::Point<gpui::Pixels>,
    ctrl: bool,
) -> Outcome {
    let base = state(view, layer);
    assert_eq!(base.pending, 0, "baseline has nothing pending");
    assert!(!is_modified(view, layer), "baseline is not modified");
    view.set_add_progress(None);
    view.handle_add_click(pt, ctrl);
    let after = state(view, layer);
    let delta = Outcome {
        nodes: after.nodes - base.nodes,
        ways: after.ways - base.ways,
        pending: after.pending,
        steps: after.steps - base.steps,
    };
    assert!(is_modified(view, layer));
    view.on_undo(&Undo, window, cx);
    assert_eq!(state(view, layer), base, "one undo restores the baseline");
    assert!(
        !is_modified(view, layer),
        "after undoing back to the baseline the layer must not be marked modified"
    );
    delta
}

macro_rules! click_case {
    ($name:ident, $refs:expr, $pt:expr, $ctrl:expr, $expect:expr) => {
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            with_refs(cx, $refs, |view, w, cx, layer| {
                let pt = ($pt)(&*view);
                let got = one_click_then_undo(view, w, cx, layer, pt, $ctrl);
                assert_eq!(got, $expect, "{}", stringify!($name));
            });
        }
    };
}

fn all_refs(_: &Viewport) -> Vec<osm_gpui::reference::ReferenceData> {
    vec![gpx(
        &[
            &[A_V1, A_V2],
            &[NODE_3, LatLon::new(LAT + 0.0010, LON - 0.0003)],
        ],
        &[MARKER],
    )]
}

const NODE_ONLY: Outcome = Outcome {
    nodes: 1,
    ways: 0,
    pending: 1,
    steps: 1,
};

click_case!(
    empty_map_click_is_one_node_one_step,
    all_refs,
    far,
    false,
    NODE_ONLY
);

click_case!(
    click_on_a_reference_vertex_is_one_node_one_step,
    all_refs,
    |v: &MapViewer| screen(v, A_V1),
    false,
    NODE_ONLY
);

click_case!(
    click_near_a_reference_vertex_is_one_node_one_step,
    all_refs,
    |v: &MapViewer| screen(v, A_V1) + point(px(3.0), px(-3.0)),
    false,
    NODE_ONLY
);

click_case!(
    click_on_a_reference_segment_is_one_node_one_step,
    all_refs,
    |v: &MapViewer| {
        let a = screen(v, A_V1);
        let b = screen(v, A_V2);
        point((a.x + b.x) / 2.0, a.y + px(4.0))
    },
    false,
    NODE_ONLY
);

click_case!(
    click_on_a_reference_marker_is_one_node_one_step,
    all_refs,
    |v: &MapViewer| screen(v, MARKER),
    false,
    NODE_ONLY
);

click_case!(
    ctrl_click_on_a_reference_vertex_is_one_node_one_step,
    all_refs,
    |v: &MapViewer| screen(v, A_V1),
    true,
    NODE_ONLY
);

// First click on an existing standalone OSM node that a reference vertex also
// sits on: the click reuses the node, so it changes nothing; the way starts
// from it on the next click.
#[gpui::test]
fn first_click_on_an_osm_node_with_a_reference_vertex_changes_nothing(cx: &mut TestAppContext) {
    with_refs(cx, all_refs, |view, _w, _cx, layer| {
        let base = state(view, layer);
        view.handle_add_click(screen(view, NODE_3), false);
        assert_eq!(state(view, layer), base);
        assert_eq!(view.add_progress().map(|p| p.last_node_id), Some(NodeId(3)));
    });
}

// Click on an OSM way's line: a node is spliced into the way. That is two
// pending objects (the new node and the modified way) but ONE undo step.
click_case!(
    click_on_an_osm_way_splices_a_node_in_one_step,
    |_: &Viewport| Vec::new(),
    |v: &MapViewer| center(v) + point(px(0.0), px(1.0)),
    false,
    Outcome {
        nodes: 1,
        ways: 0,
        pending: 2,
        steps: 1
    }
);

// A reference line 3 px from the OSM way and a click between them: the OSM
// way wins and the new node lies on the OSM way, not on the reference line.
#[gpui::test]
fn osm_way_snap_wins_over_a_nearby_reference_line(cx: &mut TestAppContext) {
    let refs = |vp: &Viewport| {
        let c = vp.geo_to_screen(LatLon::new(LAT, LON));
        let a = vp.screen_to_geo(c + point(px(-150.0), px(3.0)));
        let b = vp.screen_to_geo(c + point(px(150.0), px(3.0)));
        vec![gpx(&[&[a, b]], &[])]
    };
    with_refs(cx, refs, |view, w, cx, layer| {
        let pt = center(view) + point(px(0.0), px(2.0));
        assert!(
            view.reference_snap_at(pt).is_some(),
            "reference line is in reach"
        );
        view.set_add_progress(None);
        view.handle_add_click(pt, false);
        // The new node is on the OSM way (lat == LAT), not on the
        // reference line 3 px below it.
        let created = view.selected[0].id;
        assert!((node_lat_lon(view, layer, created).unwrap().lat - LAT).abs() < 1e-7);
        assert_eq!(
            state(view, layer),
            Outcome {
                nodes: 4,
                ways: 1,
                pending: 2,
                steps: 1
            }
        );
        view.on_undo(&Undo, w, cx);
        assert_eq!(state(view, layer).pending, 0);
        assert!(!is_modified(view, layer));
    });
}

// The node lands exactly on the reference vertex / marker / segment point.
#[gpui::test]
fn the_new_node_lands_on_the_snap_target(cx: &mut TestAppContext) {
    with_refs(cx, all_refs, |view, _w, _cx, layer| {
        for (target, pt) in [
            (A_V1, screen(view, A_V1) + point(px(3.0), px(3.0))),
            (MARKER, screen(view, MARKER) + point(px(-2.0), px(2.0))),
        ] {
            view.set_add_progress(None);
            view.handle_add_click(pt, false);
            let id = view.selected[0].id;
            let LatLon { lat, lon } = node_lat_lon(view, layer, id).unwrap();
            assert!((lat - target.lat).abs() < 1e-9 && (lon - target.lon).abs() < 1e-9);
        }
    });
}

// A hidden reference layer does not snap: the node lands under the cursor.
#[gpui::test]
fn a_hidden_reference_layer_does_not_snap_the_click(cx: &mut TestAppContext) {
    with_refs(cx, all_refs, |view, w, cx, layer| {
        let ref_id = view.layer_manager.layers()[0].id();
        view.toggle_layer_visibility(ref_id);
        let pt = screen(view, A_V1) + point(px(4.0), px(4.0));
        let got = one_click_then_undo(view, w, cx, layer, pt, false);
        assert_eq!(got, NODE_ONLY);
        view.set_add_progress(None);
        view.handle_add_click(pt, false);
        let LatLon { lat, lon } = node_lat_lon(view, layer, view.selected[0].id).unwrap();
        assert!((lat - A_V1.lat).abs() > 1e-7 || (lon - A_V1.lon).abs() > 1e-7);
    });
}

// Click a reference vertex, click elsewhere, press Enter: a two-node way.
// Two clicks, two undo steps; each undo reverts exactly one click.
#[gpui::test]
fn two_clicks_and_enter_make_a_two_node_way_in_two_steps(cx: &mut TestAppContext) {
    with_refs(cx, all_refs, |view, w, cx, layer| {
        let base = state(view, layer);
        view.handle_add_click(screen(view, A_V1), false);
        let after1 = state(view, layer);
        assert_eq!((after1.nodes, after1.ways, after1.pending), (4, 1, 1));
        assert_eq!(after1.steps, 1);
        view.handle_add_click(far(view), false);
        let after2 = state(view, layer);
        assert_eq!((after2.nodes, after2.ways, after2.pending), (5, 2, 3));
        assert_eq!(after2.steps, 2);
        // Enter finishes the way: no edit, no extra step.
        view.set_add_progress(None);
        assert_eq!(state(view, layer), after2);
        assert!(view.add_progress().is_none());

        view.on_undo(&Undo, w, cx);
        assert_eq!((state(view, layer).nodes, state(view, layer).ways), (4, 1));
        assert_eq!(state(view, layer).pending, 1);
        assert!(is_modified(view, layer));
        view.on_undo(&Undo, w, cx);
        assert_eq!(state(view, layer), base);
        assert!(!is_modified(view, layer));
    });
}

// A double-click finishes the way: the first click places the last node, the
// second one only stops drawing (no duplicate node), and the next click starts
// a fresh way rather than extending the finished one.
#[gpui::test]
fn double_click_finishes_the_way_without_a_duplicate_node(cx: &mut TestAppContext) {
    with_refs(cx, all_refs, |view, _w, cx, layer| {
        view.handle_add_click(screen(view, A_V1), false);
        view.handle_add_click(far(view), false);
        let before = state(view, layer);
        assert!(view.add_progress().is_some());
        view.mode_click(far(view), false, 2, false, cx);
        assert!(view.add_progress().is_none());
        assert_eq!(state(view, layer), before);
        // The next click starts a new lone node, not a continuation.
        view.mode_click(screen(view, A_V1), false, 1, false, cx);
        assert_eq!(state(view, layer).ways, before.ways);
        assert!(view.add_progress().is_some_and(|p| p.way_id.is_none()));
    });
}

// Closing a way by clicking its first node already finishes it, so the second
// click of that double-click must not start a new way or splice a node into
// the closed one.
#[gpui::test]
fn double_click_on_the_first_node_closes_the_way_without_a_stray_node(cx: &mut TestAppContext) {
    with_refs(
        cx,
        |_| vec![],
        |view, _w, cx, layer| {
            let a = screen(view, A_V1);
            view.mode_click(a, false, 1, false, cx);
            view.mode_click(screen(view, A_V2), false, 1, false, cx);
            view.mode_click(screen(view, MARKER), false, 1, false, cx);
            // First click of the double-click: connects back to the first node.
            view.mode_click(a, false, 1, false, cx);
            assert!(view.add_progress().is_none());
            let closed = state(view, layer);
            // Second click of the double-click: nothing more happens.
            view.mode_click(a, false, 2, false, cx);
            assert!(view.add_progress().is_none());
            assert_eq!(state(view, layer), closed);
        },
    );
}

// Escape (cancelling the in-progress way) neither adds nor removes steps:
// the first node stays and one undo still removes it.
#[gpui::test]
fn escape_after_the_first_click_keeps_the_node_and_adds_no_step(cx: &mut TestAppContext) {
    with_refs(cx, all_refs, |view, w, cx, layer| {
        view.handle_add_click(screen(view, A_V1), false);
        let after = state(view, layer);
        view.set_add_progress(None);
        assert_eq!(state(view, layer), after);
        view.on_undo(&Undo, w, cx);
        assert_eq!(state(view, layer).pending, 0);
        assert!(!is_modified(view, layer));
    });
}

// Second click on an OSM node that also carries a reference vertex: the OSM
// node wins, no new node is created, and the way ends there.
#[gpui::test]
fn second_click_on_an_osm_node_under_a_reference_vertex_connects_to_the_osm_node(
    cx: &mut TestAppContext,
) {
    with_refs(cx, all_refs, |view, w, cx, layer| {
        // Make node 3 hittable as a selectable node: tag it.
        view.layer_manager
            .find_layer_mut(layer)
            .unwrap()
            .as_editable_mut()
            .unwrap()
            .set_tag(
                osm_gpui::selection::FeatureKind::Node,
                3,
                "amenity",
                "bench",
            )
            .unwrap();
        let base = state(view, layer);
        let base_pending = base.pending;
        view.handle_add_click(far(view), false);
        let first = state(view, layer);
        view.handle_add_click(screen(view, NODE_3), false);
        let second = state(view, layer);
        // One new node (the first click) and a way; the second click made
        // no node.
        assert_eq!(second.nodes, first.nodes);
        assert_eq!(second.ways, first.ways + 1);
        let way = view.selected[0].id;
        let nodes = view
            .layer_manager
            .find_layer(layer)
            .and_then(|l| l.as_editable())
            .and_then(|e| e.way_node_ids(WayId(way)))
            .unwrap();
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[1], NodeId(3));
        assert_eq!(second.steps, first.steps + 1);
        // Drawing continues from the node just connected to.
        assert!(view
            .add_progress()
            .is_some_and(|p| p.last_node_id == NodeId(3)));
        // Undo the connect: the OSM node stays.
        view.on_undo(&Undo, w, cx);
        assert_eq!(state(view, layer).nodes, first.nodes);
        assert!(view
            .layer_manager
            .find_layer(layer)
            .and_then(|l| l.as_editable())
            .and_then(|e| e.node_lat_lon(NodeId(3)))
            .is_some());
        let _ = base_pending;
    });
}

fn way_nodes_of(view: &MapViewer, layer: LayerId, way: i64) -> Vec<NodeId> {
    view.layer_manager
        .find_layer(layer)
        .and_then(|l| l.as_editable())
        .and_then(|e| e.way_node_ids(WayId(way)))
        .unwrap()
}

// A slow second click on the node just placed must not repeat it in the way.
#[gpui::test]
fn clicking_the_last_node_again_adds_nothing(cx: &mut TestAppContext) {
    with_refs(
        cx,
        |_| vec![],
        |view, _w, _cx, layer| {
            view.handle_add_click(screen(view, A_V1), false);
            view.handle_add_click(screen(view, A_V2), false);
            let way = view.selected[0].id;
            let before = state(view, layer);
            view.handle_add_click(screen(view, A_V2), false);
            assert_eq!(state(view, layer), before);
            assert_eq!(way_nodes_of(view, layer, way).len(), 2);
            // Drawing carries on from the same node.
            assert!(view.add_progress().is_some_and(|p| p.way_id.is_some()));
        },
    );
}

// Closing a two-node way back onto its first node would make a ring of two
// distinct nodes.
#[gpui::test]
fn a_two_node_way_is_not_closed_onto_its_first_node(cx: &mut TestAppContext) {
    with_refs(
        cx,
        |_| vec![],
        |view, _w, _cx, layer| {
            view.handle_add_click(screen(view, A_V1), false);
            view.handle_add_click(screen(view, A_V2), false);
            let way = view.selected[0].id;
            let before = state(view, layer);
            view.handle_add_click(screen(view, A_V1), false);
            assert_eq!(state(view, layer), before);
            assert_eq!(way_nodes_of(view, layer, way).len(), 2);
            assert!(view.add_progress().is_some());
        },
    );
}

// The second click of a new way on the lone first node makes no way.
#[gpui::test]
fn a_second_click_on_the_lone_first_node_makes_no_way(cx: &mut TestAppContext) {
    with_refs(
        cx,
        |_| vec![],
        |view, _w, _cx, layer| {
            view.handle_add_click(screen(view, A_V1), false);
            let before = state(view, layer);
            view.handle_add_click(screen(view, A_V1), false);
            assert_eq!(state(view, layer), before);
            assert!(view.add_progress().is_some_and(|p| p.way_id.is_none()));
        },
    );
}

// With three nodes, clicking the first one still closes the ring.
#[gpui::test]
fn a_three_node_way_still_closes_onto_its_first_node(cx: &mut TestAppContext) {
    with_refs(
        cx,
        |_| vec![],
        |view, _w, _cx, layer| {
            view.handle_add_click(screen(view, A_V1), false);
            view.handle_add_click(screen(view, A_V2), false);
            view.handle_add_click(screen(view, MARKER), false);
            let way = view.selected[0].id;
            view.handle_add_click(screen(view, A_V1), false);
            let nodes = way_nodes_of(view, layer, way);
            assert_eq!(nodes.len(), 4);
            assert_eq!(nodes.first(), nodes.last());
            assert!(view.add_progress().is_none());
        },
    );
}

// Starting a way on a vertex that already exists reuses it: no node is
// spliced in on top of it (that left a zero-length segment in the way).
#[gpui::test]
fn first_click_on_an_existing_node_starts_the_way_from_it(cx: &mut TestAppContext) {
    with_osm(cx, osm_data(), EditMode::Add, |view, _w, _cx, layer| {
        let base = state(view, layer);
        view.handle_add_click(screen(view, LatLon::new(LAT, LON - 0.001)), false);
        assert_eq!(state(view, layer), base);
        assert_eq!(view.add_progress().map(|p| p.last_node_id), Some(NodeId(1)));
        view.handle_add_click(far(view), false);
        let after = state(view, layer);
        assert_eq!((after.nodes, after.ways), (base.nodes + 1, base.ways + 1));
        let l = view.layer_manager.find_layer(layer).unwrap();
        let data = l.as_osm().unwrap().get_osm_data().unwrap();
        let way = data.ways.values().find(|w| w.id != WayId(10)).unwrap();
        assert_eq!(way.nodes.first().copied(), Some(NodeId(1)));
        assert_eq!(data.ways[&WayId(10)].nodes, vec![NodeId(1), NodeId(2)]);
    });
}

// A slow second click of a double-click arrives with click_count 1 on the node
// just placed. It must not stack that node twice in the way, nor start a way
// from a node to itself.
#[gpui::test]
fn single_click_on_the_last_placed_node_adds_nothing(cx: &mut TestAppContext) {
    with_refs(
        cx,
        |_| vec![],
        |view, _w, cx, layer| {
            let b = screen(view, A_V2);
            view.mode_click(screen(view, A_V1), false, 1, false, cx);
            // One node in: a repeat click on it must not make a [a, a] way.
            let first = state(view, layer);
            view.mode_click(screen(view, A_V1), false, 1, false, cx);
            assert_eq!(state(view, layer), first);
            view.mode_click(b, false, 1, false, cx);
            let two = state(view, layer);
            // Two nodes in: a repeat click on the last must not extend with it.
            view.mode_click(b, false, 1, false, cx);
            assert_eq!(state(view, layer), two);
            let way = view.add_progress().and_then(|p| p.way_id).unwrap();
            let nodes = view
                .layer_manager
                .find_layer(layer)
                .and_then(|l| l.as_editable())
                .and_then(|e| e.way_node_ids(way))
                .unwrap();
            assert!(nodes.windows(2).all(|w| w[0] != w[1]), "{nodes:?}");
        },
    );
}

fn building_count(view: &MapViewer, layer: LayerId) -> (usize, usize) {
    let s = state(view, layer);
    (s.nodes, s.ways)
}

// A second Building corner on top of the first has no edge: it is ignored
// and the first corner stays.
#[gpui::test]
fn building_second_corner_on_the_first_is_ignored(cx: &mut TestAppContext) {
    with_osm(
        cx,
        osm_data(),
        EditMode::Building,
        |view, _w, _cx, layer| {
            let a = screen(view, LatLon::new(LAT - 0.0005, LON - 0.0003));
            crate::modes::building::click(view, a);
            crate::modes::building::click(view, a);
            let progress = view.building_progress().copied().unwrap();
            assert!(progress.corner_b.is_none());
            let base = building_count(view, layer);
            // The next click, elsewhere, sets the second corner as usual.
            crate::modes::building::click(
                view,
                screen(view, LatLon::new(LAT - 0.0005, LON + 0.0003)),
            );
            assert!(view.building_progress().unwrap().corner_b.is_some());
            assert_eq!(building_count(view, layer), base);
        },
    );
}

// A third click on the first edge's own line has no depth: no building is made
// (no coincident nodes), the rectangle stays pending, and a click with depth
// finishes it.
#[gpui::test]
fn building_third_click_on_the_edge_line_makes_nothing(cx: &mut TestAppContext) {
    with_osm(
        cx,
        osm_data(),
        EditMode::Building,
        |view, _w, _cx, layer| {
            let a = LatLon::new(LAT - 0.0005, LON - 0.0003);
            let b = LatLon::new(LAT - 0.0005, LON + 0.0003);
            crate::modes::building::click(view, screen(view, a));
            crate::modes::building::click(view, screen(view, b));
            let base = state(view, layer);
            crate::modes::building::click(view, screen(view, LatLon::new(LAT - 0.0005, LON)));
            assert_eq!(state(view, layer), base);
            assert!(view
                .building_progress()
                .is_some_and(|p| p.corner_b.is_some()));
            crate::modes::building::click(view, screen(view, LatLon::new(LAT - 0.0009, LON)));
            let done = state(view, layer);
            assert_eq!((done.nodes, done.ways), (base.nodes + 4, base.ways + 1));
            assert!(view.building_progress().is_none());
        },
    );
}

fn extrude_new_way(view: &mut MapViewer, layer: LayerId, up: LatLon) {
    let drag = ExtrudeDrag {
        layer,
        way_id: WayId(10),
        node_a: NodeId(1),
        node_b: NodeId(2),
        segment: 0,
        style: ExtrudeStyle::NewWay,
        down: screen(view, LatLon::new(LAT, LON)),
    };
    let up = screen(view, up);
    view.commit_extrude(&drag, up);
}

// Extruding a new way and dropping it on the edge's own line would stack the
// new nodes on the old ones: nothing is made. Dropped off the line it works.
#[gpui::test]
fn extrude_new_way_dropped_on_the_edge_line_makes_nothing(cx: &mut TestAppContext) {
    with_osm(cx, osm_data(), EditMode::Extrude, |view, _w, _cx, layer| {
        let base = state(view, layer);
        extrude_new_way(view, layer, LatLon::new(LAT, LON + 0.0005));
        assert_eq!(state(view, layer), base);
        extrude_new_way(view, layer, LatLon::new(LAT - 0.0005, LON));
        let done = state(view, layer);
        assert_eq!((done.nodes, done.ways), (base.nodes + 2, base.ways + 1));
    });
}
