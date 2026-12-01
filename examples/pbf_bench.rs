//! Real-extract benchmark for comparing build profiles. Run with:
//!   cargo run --profile dist --example pbf_bench -- path/to/extract.osm.pbf
//!
//! Times, without a window: reading the file, building the layer's derived
//! tables, the per-frame way scene (cull, project, batch) at several zooms
//! over the middle of the data, and validating a city-sized change set (every
//! 4th way plus its nodes). Each timing is the best of several repeats, in
//! milliseconds, printed as `name  ms`.

use gpui::{point, px, size, Bounds};
use osm_gpui::coordinates::LatLon;
use osm_gpui::ids::{NodeId, WayId};
use osm_gpui::layers::osm_layer::OsmLayer;
use osm_gpui::layers::LayerId;
use osm_gpui::validator::{validate_with, Changes};
use osm_gpui::viewport::Viewport;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

fn best_ms(repeats: usize, mut f: impl FnMut()) -> f64 {
    (0..repeats)
        .map(|_| {
            let t = Instant::now();
            f();
            t.elapsed().as_secs_f64() * 1000.0
        })
        .fold(f64::INFINITY, f64::min)
}

fn main() {
    let path = std::env::args()
        .nth(1)
        .expect("usage: pbf_bench <file.pbf>");
    let path = std::path::Path::new(&path);

    let t = Instant::now();
    let loaded = osm_gpui::osm_file::load(path, None).expect("load");
    let load_ms = t.elapsed().as_secs_f64() * 1000.0;
    let data = Arc::new(loaded.data);
    println!(
        "# {} nodes, {} ways, {} relations",
        data.nodes.len(),
        data.ways.len(),
        data.relations.len()
    );
    println!("load                {load_ms:9.1}");

    // Centre of the data's node bounding box.
    let (mut lat_sum, mut lon_sum) = (0.0, 0.0);
    for n in data.nodes.values() {
        lat_sum += n.lat;
        lon_sum += n.lon;
    }
    let n = data.nodes.len().max(1) as f64;
    let center = LatLon::new(lat_sum / n, lon_sum / n);

    let data2 = data.clone();
    let mut layer = None;
    let build_ms = best_ms(3, || {
        layer = Some(OsmLayer::new_with_data(LayerId(1), "bench", data2.clone()));
    });
    println!("layer_build         {build_ms:9.1}");
    let layer = layer.unwrap();

    let bounds = Bounds {
        origin: point(px(0.0), px(0.0)),
        size: size(px(1600.0), px(1000.0)),
    };
    for zoom in [10.0, 13.0, 15.0, 17.0] {
        let vp = Viewport::new(center, zoom, size(px(1600.0), px(1000.0)));
        let ms = best_ms(7, || {
            std::hint::black_box(layer.build_way_scene(&vp, bounds));
        });
        println!("way_scene_z{zoom:<8}{ms:9.2}");
    }

    let mut changes = Changes::default();
    let mut ways: Vec<WayId> = data.ways.keys().copied().collect();
    ways.sort();
    for (i, w) in ways.iter().enumerate() {
        if i % 4 == 0 {
            changes.ways.insert(*w);
            let nodes: HashSet<NodeId> = data.ways[w].nodes.iter().copied().collect();
            changes.nodes.extend(nodes);
        }
    }
    let mut findings = 0;
    let val_ms = best_ms(3, || {
        findings = validate_with(&data, &changes, &[]).len();
    });
    println!(
        "# validate: {} ways / {} nodes changed, {} findings",
        changes.ways.len(),
        changes.nodes.len(),
        findings
    );
    println!("validate            {val_ms:9.1}");
}
