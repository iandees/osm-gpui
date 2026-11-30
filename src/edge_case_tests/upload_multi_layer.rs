//! Several layers with pending edits uploaded as one changeset.

use super::*;
use osm_gpui::coordinates::LatLon;
use osm_gpui::osm_upload::build_osm_change_xml;
use osm_gpui::tags::Tags;

fn base() -> OsmData {
    Build::new().nodes(&[1, 2]).done()
}

fn draw_new_way(s: &mut Session) {
    let e = s.editable_mut();
    let a = e.add_node(LatLon::new(0.1, 0.1));
    let b = e.add_node(LatLon::new(0.2, 0.2));
    e.add_way(vec![a, b], Tags::new());
}

#[gpui::test]
fn new_ids_never_collide_across_layers(cx: &mut TestAppContext) {
    with_session(cx, base(), |s| {
        let first = s.layer;
        let id = s.view.layer_manager.alloc_id();
        s.view
            .layer_manager
            .add_layer(Box::new(OsmLayer::new_with_data(
                id,
                "Second".to_string(),
                Arc::new(base()),
            )));
        draw_new_way(s);
        s.view.active_layer = Some(id);
        let mut t = Session {
            view: &mut *s.view,
            cx: &mut *s.cx,
            layer: id,
        };
        draw_new_way(&mut t);
        let xml = build_osm_change_xml(
            1,
            &[
                ("A", layer_diff(t.view, first)),
                ("B", layer_diff(t.view, id)),
            ],
        );
        let mut seen = std::collections::HashSet::new();
        for part in xml.split('<') {
            let l = part.trim_start();
            if l.starts_with("node id=\"-") || l.starts_with("way id=\"-") {
                let tag = l.split_whitespace().take(2).collect::<Vec<_>>().join(" ");
                assert!(seen.insert(tag.clone()), "duplicate create {tag}\n{xml}");
            }
        }
        assert_eq!(seen.len(), 6, "{xml}");
    });
}

#[test]
fn an_object_modified_in_two_layers_is_reported() {
    let node = |id: i64| OsmNode {
        id: osm_gpui::ids::NodeId(id),
        lat: 0.0,
        lon: 0.0,
        version: 1,
        tags: Tags::new(),
    };
    let a = LayerDiff {
        modified_nodes: vec![node(5), node(6)],
        ..Default::default()
    };
    let b = LayerDiff {
        modified_nodes: vec![node(5)],
        created_nodes: vec![node(-1)],
        ..Default::default()
    };
    let c = LayerDiff {
        created_nodes: vec![node(-1)],
        ..Default::default()
    };
    assert_eq!(LayerDiff::shared_real_ids(&[&a, &b, &c]), vec![("node", 5)]);
    assert!(LayerDiff::shared_real_ids(&[&a, &c]).is_empty());
}
