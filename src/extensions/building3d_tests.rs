//! The host against the real 3D Buildings extension, built from
//! `extensions/building-3d` for wasm32-wasip2: it reads the map's data,
//! draws a canvas, and answers clicks on the canvas by selecting a way.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use super::runtime::{
    Bounds, CallContext, CanvasInput, CanvasSize, Effect, FeatureKind as K, FeatureRef as R,
    MemorySecrets, Modifiers, MouseButton, Pointer,
};
use super::*;
use crate::http::fake::FakeClient;
use crate::ids::{NodeId, WayId};
use crate::osm::{OsmData, OsmNode, OsmWay};
use crate::tags::Tags;

fn src() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("extensions/building-3d")
}

fn wasm() -> Vec<u8> {
    static WASM: OnceLock<Result<Vec<u8>, String>> = OnceLock::new();
    WASM.get_or_init(|| {
        let target = std::env::temp_dir().join("osm-gpui-extension-test-build-3d");
        let path = build_dev_extension_in(&src(), Some(&target))?;
        std::fs::read(path).map_err(|e| e.to_string())
    })
    .clone()
    .unwrap_or_else(|e| panic!("building the 3D Buildings extension failed: {e}"))
}

fn load() -> LoadedExtension {
    let manifest = Arc::new(read_manifest(&src()).unwrap());
    LoadedExtension::from_parts(
        manifest,
        src(),
        &wasm(),
        Arc::new(Locales::load(&src())),
        Services {
            http: Arc::new(FakeClient::new(Vec::new())),
            secrets: Arc::new(MemorySecrets::default()),
            storage: None,
        },
    )
    .unwrap()
}

fn square(d: &mut OsmData, id: i64, lat: f64, lon: f64, size: f64, tags: &[(&str, &str)]) {
    let pts = [
        (lat, lon),
        (lat, lon + size),
        (lat + size, lon + size),
        (lat + size, lon),
    ];
    let mut nodes: Vec<NodeId> = (0..4).map(|i| NodeId(id * 10 + i)).collect();
    for (n, (la, lo)) in nodes.iter().zip(pts) {
        d.nodes.insert(
            *n,
            OsmNode {
                id: *n,
                lat: la,
                lon: lo,
                version: 1,
                tags: Tags::new(),
            },
        );
    }
    nodes.push(nodes[0]);
    d.ways.insert(
        WayId(id),
        OsmWay {
            id: WayId(id),
            nodes,
            version: 1,
            tags: Tags::from_pairs(tags.iter().map(|(k, v)| (k.to_string(), v.to_string()))),
        },
    );
}

fn data() -> OsmData {
    let mut d = OsmData::default();
    square(&mut d, 10, 45.0, -93.0, 0.0004, &[("building", "yes")]);
    square(
        &mut d,
        11,
        45.00005,
        -92.99995,
        0.0003,
        &[("building:part", "yes"), ("height", "20")],
    );
    square(
        &mut d,
        12,
        45.0,
        -92.9992,
        0.0002,
        &[("building", "yes"), ("height", "9")],
    );
    d
}

fn context(selection: Vec<R>) -> CallContext {
    CallContext {
        viewport: Bounds {
            min_lat: 44.99,
            min_lon: -93.01,
            max_lat: 45.01,
            max_lon: -92.99,
        },
        zoom: 19.0,
        selection,
        locale: "en".into(),
        data: Some(Arc::new(data())),
    }
}

fn canvas_of(effects: &[Effect]) -> Option<runtime::Canvas> {
    effects.iter().rev().find_map(|e| match e {
        Effect::ShowCanvas { canvas, .. } => canvas.clone(),
        _ => None,
    })
}

fn pointer(x: f32, y: f32, button: Option<MouseButton>) -> Pointer {
    Pointer {
        x,
        y,
        button,
        modifiers: Modifiers {
            shift: false,
            alt: false,
            command: false,
        },
    }
}

fn selected(effects: &[Effect]) -> Option<Vec<R>> {
    effects.iter().rev().find_map(|e| match e {
        Effect::Select(refs) => Some(refs.clone()),
        _ => None,
    })
}

#[test]
fn it_opens_a_selected_part_draws_it_and_selects_what_is_clicked() {
    let ext = load();
    let part = R {
        kind: K::Way,
        id: 11,
    };
    let ctx = context(vec![part]);

    let out = ext.run_command(ctx.clone(), "open");
    out.result.unwrap();
    assert!(
        canvas_of(&out.effects).is_some(),
        "opening shows a canvas: {:?}",
        out.effects.len()
    );

    // The pane reports its size (physical pixels, scale 2): the picture is
    // drawn at the logical size.
    let out = ext.canvas_event(
        ctx.clone(),
        "view",
        CanvasInput::Resized(CanvasSize {
            width: 800,
            height: 400,
            scale: 2.0,
        }),
    );
    out.result.unwrap();
    let canvas = canvas_of(&out.effects).expect("a picture after resizing");
    assert_eq!((canvas.width, canvas.height), (400, 200));
    assert_eq!(canvas.rgba.len(), 400 * 200 * 4);
    let sky = [196u8, 214, 232];
    let painted = canvas
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[..3] != sky)
        .count();
    assert!(painted > 5_000, "the scene is drawn: {painted}");

    // Click around the pane until a face is hit: the way is selected.
    let mut hit = None;
    'scan: for gy in 1..10 {
        for gx in 1..20 {
            let (x, y) = (gx as f32 * 40.0, gy as f32 * 40.0);
            ext.canvas_event(
                ctx.clone(),
                "view",
                CanvasInput::PointerDown(pointer(x, y, Some(MouseButton::Left))),
            )
            .result
            .unwrap();
            let out = ext.canvas_event(
                ctx.clone(),
                "view",
                CanvasInput::PointerUp(pointer(x, y, Some(MouseButton::Left))),
            );
            out.result.unwrap();
            if let Some(refs) = selected(&out.effects) {
                hit = Some(refs);
                break 'scan;
            }
        }
    }
    let refs = hit.expect("some click lands on a building");
    assert_eq!(refs.len(), 1);
    assert!(
        [10, 11, 12].contains(&refs[0].id) && refs[0].kind == K::Way,
        "{refs:?}"
    );

    // Orbiting redraws; closing forgets the view.
    ext.canvas_event(
        ctx.clone(),
        "view",
        CanvasInput::PointerDown(pointer(10.0, 10.0, Some(MouseButton::Left))),
    )
    .result
    .unwrap();
    let out = ext.canvas_event(
        ctx.clone(),
        "view",
        CanvasInput::PointerMove(pointer(200.0, 60.0, Some(MouseButton::Left))),
    );
    out.result.unwrap();
    assert!(canvas_of(&out.effects).is_some(), "a drag draws again");
    let out = ext.canvas_event(ctx.clone(), "view", CanvasInput::Closed);
    out.result.unwrap();
    let out = ext.canvas_event(
        ctx,
        "view",
        CanvasInput::PointerMove(pointer(5.0, 5.0, None)),
    );
    assert!(canvas_of(&out.effects).is_none(), "nothing once closed");
}

#[test]
fn dragging_a_roof_up_is_one_tag_edit_with_a_taller_height() {
    let ext = load();
    let ctx = context(vec![R {
        kind: K::Way,
        id: 11,
    }]);
    let reopen = || {
        ext.run_command(ctx.clone(), "open").result.unwrap();
        ext.canvas_event(
            ctx.clone(),
            "view",
            CanvasInput::Resized(CanvasSize {
                width: 800,
                height: 400,
                scale: 2.0,
            }),
        )
        .result
        .unwrap();
    };

    // Press at grid points and pull up: where a roof is grabbed the drag
    // ends as an edit of that way's height.
    let left = Some(MouseButton::Left);
    let mut edit = None;
    'scan: for gy in 2..10 {
        for gx in 1..20 {
            let (x, y) = (gx as f32 * 40.0, gy as f32 * 40.0);
            // Each try starts from the same view: a press on the ground
            // orbits the camera.
            reopen();
            ext.canvas_event(
                ctx.clone(),
                "view",
                CanvasInput::PointerDown(pointer(x, y, left)),
            )
            .result
            .unwrap();
            for step in 1..=5 {
                ext.canvas_event(
                    ctx.clone(),
                    "view",
                    CanvasInput::PointerMove(pointer(x, y - 24.0 * step as f32, left)),
                )
                .result
                .unwrap();
            }
            let out = ext.canvas_event(
                ctx.clone(),
                "view",
                CanvasInput::PointerUp(pointer(x, y - 120.0, left)),
            );
            out.result.unwrap();
            if let Some(found) = out.effects.iter().find_map(|e| match e {
                Effect::Edit { label, ops } => Some((label.clone(), ops.clone())),
                _ => None,
            }) {
                edit = Some(found);
                break 'scan;
            }
        }
    }
    let (label, ops) = edit.expect("some roof can be grabbed");
    assert_eq!(label, "Set building height");
    let [runtime::EditOp::SetTags(change)] = ops.as_slice() else {
        panic!("one tag edit, got {ops:?}");
    };
    assert_eq!(change.target.kind, K::Way);
    assert!([10, 11, 12].contains(&change.target.id));
    assert!(change
        .tags
        .iter()
        .any(|(k, _)| k == "height" || k == "building:levels"));
}

#[test]
fn opening_asks_for_imagery_and_the_answer_is_drawn_on_the_ground() {
    let ext = load();
    let ctx = context(vec![R {
        kind: K::Way,
        id: 11,
    }]);
    let out = ext.run_command(ctx.clone(), "open");
    out.result.unwrap();
    let (area, max_size) = out
        .effects
        .iter()
        .find_map(|e| match e {
            Effect::GroundImagery { area, max_size } => Some((*area, *max_size)),
            _ => None,
        })
        .expect("imagery is asked for");
    assert!(area.min_lat < 45.0 && area.max_lat > 45.0004, "{area:?}");
    assert!((256..=4096).contains(&max_size));

    ext.canvas_event(
        ctx.clone(),
        "view",
        CanvasInput::Resized(CanvasSize {
            width: 640,
            height: 400,
            scale: 1.0,
        }),
    )
    .result
    .unwrap();
    let plain = |canvas: &runtime::Canvas| {
        canvas
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[..3] == [255, 0, 0])
            .count()
    };
    // The picture the app would give: all red, covering the area.
    let image = runtime::GroundImage {
        bounds: area,
        width: 2,
        height: 2,
        rgba: [255u8, 0, 0, 255].repeat(4),
        source: "Test imagery".into(),
    };
    let out = ext.ground_imagery(ctx.clone(), Some(image));
    out.result.unwrap();
    let canvas = canvas_of(&out.effects).expect("redrawn with the imagery");
    assert!(plain(&canvas) > 2_000, "red ground: {}", plain(&canvas));
    // No imagery (no tile layer showing) leaves the scene as it is.
    let out = ext.ground_imagery(ctx, None);
    out.result.unwrap();
    assert!(canvas_of(&out.effects).is_none());
}

#[test]
fn selecting_another_building_moves_the_view_to_it() {
    let ext = load();
    let way = |id| R { kind: K::Way, id };
    let wants_imagery = |effects: &[Effect]| {
        effects
            .iter()
            .any(|e| matches!(e, Effect::GroundImagery { .. }))
    };
    ext.run_command(context(vec![way(11)]), "open")
        .result
        .unwrap();

    // The neighbouring building: the view opens on it.
    let out = ext.selection_changed(context(vec![way(12)]));
    out.result.unwrap();
    assert!(canvas_of(&out.effects).is_some(), "a new picture");
    assert!(wants_imagery(&out.effects), "a new building, new imagery");

    // Selecting what is already shown only highlights it.
    let out = ext.selection_changed(context(vec![way(12)]));
    out.result.unwrap();
    assert!(!wants_imagery(&out.effects));

    // A feature that is not there (or not a building) leaves the view.
    let out = ext.selection_changed(context(vec![way(999)]));
    out.result.unwrap();
    assert!(!wants_imagery(&out.effects));

    // Back to the first building through its part, then through its outline
    // (which is part of the same view).
    let out = ext.selection_changed(context(vec![way(11)]));
    out.result.unwrap();
    assert!(wants_imagery(&out.effects));
    let out = ext.selection_changed(context(vec![way(10)]));
    out.result.unwrap();
    assert!(!wants_imagery(&out.effects));
}

#[test]
fn with_nothing_selected_it_says_what_to_do() {
    let ext = load();
    let out = ext.run_command(context(Vec::new()), "open");
    let err = out.result.unwrap_err();
    assert!(err.contains("Select a building"), "{err}");
    assert!(canvas_of(&out.effects).is_none());
}
