//! Tests for `OsmLayer`, one file per area; the fixtures several areas share live here.

mod batching;
mod buildings_3d;
mod changeset_revert;
mod chunked;
mod conflicts;
mod create_and_delete;
mod edit_ops;
mod feature_filters;
mod fresh_rebuild;
mod hit_testing;
mod layer_primitives;
mod marker_visibility;
mod moves_and_tags;
mod multipolygon;
mod node_way_primitives;
mod relation_overlay;
mod relations;
mod render_geometry;
mod upload_diff;
mod vertex_preview;
mod viewfields;
mod way_lod;

use crate::coordinates::{LatLon, Mercator};
use crate::ids::{NodeId, WayId};
use crate::layers::osm_layer::OsmLayer;
use crate::layers::LayerId;
use crate::osm::{OsmData, OsmNode, OsmWay};
use crate::tags::Tags;
use crate::viewport::Viewport;
use gpui::{px, size};
use std::collections::HashMap;
use std::sync::Arc;

fn empty_tags() -> Tags {
    Tags::new()
}

/// Build a viewport whose center projects a chosen (lat, lon) to the middle
/// of an 800x600 map area. Zoom 18 is high enough that a degree-scale offset
/// in node positions translates to many pixels.
fn viewport_centered_on(lat: f64, lon: f64) -> Viewport {
    Viewport::new(LatLon::new(lat, lon), 18.0, size(px(800.0), px(600.0)))
}

fn data_with(nodes: Vec<OsmNode>, ways: Vec<OsmWay>) -> Arc<OsmData> {
    let mut map = HashMap::new();
    for n in nodes {
        map.insert(n.id, n);
    }
    let mut way_map = HashMap::new();
    for w in ways {
        way_map.insert(w.id, w);
    }
    Arc::new(OsmData {
        nodes: map,
        ways: way_map,
        relations: Vec::new(),
        bounds: Vec::new(),
    })
}

fn tagged() -> Tags {
    let mut tags = Tags::new();
    tags.insert("amenity", "cafe");
    tags
}

/// One untagged way of `n` nodes 0.0001 degrees (about 8 m) apart along
/// latitude 40, plus a tagged node (id 1000) beside the middle one and an
/// untagged node on no way (id 2000) ten steps further along.
fn way_with_poi_layer(n: i64) -> OsmLayer {
    let mut nodes: Vec<OsmNode> = (1..=n)
        .map(|i| OsmNode {
            id: NodeId(i),
            lat: 40.0,
            lon: -74.0 + i as f64 * 0.0001,
            version: 1,
            tags: empty_tags(),
        })
        .collect();
    nodes.push(OsmNode {
        id: NodeId(1000),
        lat: 40.0003,
        lon: -74.0 + (n / 2) as f64 * 0.0001,
        version: 1,
        tags: tagged(),
    });
    nodes.push(OsmNode {
        id: NodeId(2000),
        lat: 40.0003,
        lon: -74.0 + (n / 2 + 10) as f64 * 0.0001,
        version: 1,
        tags: empty_tags(),
    });
    let way = OsmWay {
        id: WayId(100),
        nodes: (1..=n).map(NodeId).collect(),
        version: 1,
        tags: Tags::new(),
    };
    OsmLayer::new_with_data(LayerId(1), "L", data_with(nodes, vec![way]))
}

fn view_at(zoom: f64) -> Viewport {
    Viewport::new(
        LatLon::new(40.0, -74.0 + 30.0 * 0.0001),
        zoom,
        size(px(800.0), px(600.0)),
    )
}

fn node_point(layer: &OsmLayer, vp: &Viewport, id: i64) -> gpui::Point<gpui::Pixels> {
    let idx = layer.derived.node_cache.index_by_id[&NodeId(id)];
    let (_, mx, my) = layer.derived.node_cache.flat[idx];
    vp.mercator_to_screen(Mercator::new(mx, my))
}

/// rstar 0.13.0 panicked ("This is a bug in rstar") when entries were
/// removed from a bulk-loaded tree and others inserted, which is what moving
/// and deleting ways does to the way index: it crashed the whole app. 0.13.1
/// fixes it; this reproduces the churn so a downgrade is caught.
#[test]
fn the_way_index_survives_inserts_and_removals() {
    use rstar::primitives::{GeomWithData, Rectangle};
    use rstar::RTree;

    let mut state: u64 = 99;
    let mut next = move || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((state >> 33) as f64) / (1u64 << 31) as f64
    };
    let rect = |x: f64, y: f64, w: f64, h: f64| Rectangle::from_corners([x, y], [x + w, y + h]);
    for _ in 0..3000 {
        let n = (next() * 400.0) as usize + 2;
        let mut rects: Vec<Rectangle<[f64; 2]>> = (0..n)
            .map(|_| {
                let c = (next() * 5.0).floor() * 0.3;
                rect(
                    c + next() * 0.01,
                    c + next() * 0.01,
                    next() * 0.02,
                    next() * 0.02,
                )
            })
            .collect();
        let mut tree = RTree::bulk_load(
            rects
                .iter()
                .enumerate()
                .map(|(i, r)| GeomWithData::new(*r, i))
                .collect(),
        );
        let mut live = vec![true; n];
        for _ in 0..n * 4 {
            let i = (next() * n as f64) as usize % n;
            let op = next();
            if op < 0.4 {
                if live[i] {
                    tree.remove(&GeomWithData::new(rects[i], i));
                }
                let c = (next() * 5.0).floor() * 0.3;
                rects[i] = rect(
                    c + next() * 0.01,
                    c + next() * 0.01,
                    next() * 0.02,
                    next() * 0.02,
                );
                tree.insert(GeomWithData::new(rects[i], i));
                live[i] = true;
            } else if op < 0.7 {
                if live[i] {
                    tree.remove(&GeomWithData::new(rects[i], i));
                    live[i] = false;
                }
            } else if !live[i] {
                rects[i] = rect(next() * 1.5, next() * 1.5, next() * 0.02, next() * 0.02);
                tree.insert(GeomWithData::new(rects[i], i));
                live[i] = true;
            }
        }
    }
}
