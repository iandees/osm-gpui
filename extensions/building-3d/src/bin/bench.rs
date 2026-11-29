//! Times mesh building and software rendering of a synthetic dense scene.
//! `bench [neighbours] [width] [height] [supersample]`

use std::time::Instant;

use building_3d::camera::OrbitCamera;
use building_3d::mesh::{build_building_mesh, build_context_mesh, MeshStyle};
use building_3d::model::{Building, BuildingRoot, LocalProjection, Scene, Solid};
use building_3d::raster::{draw, Frame};
use building_3d::tags::{Heights, RoofShape};
use glam::Vec3;

fn boxed(id: i64, x: f64, y: f64, w: f64, d: f64, h: f64, roof: RoofShape, rh: f64) -> Solid {
    let ring = vec![(x, y), (x + w, y), (x + w, y + d), (x, y + d)];
    let mut node_ids: Vec<i64> = (0..4).map(|i| id * 10 + i).collect();
    node_ids.push(node_ids[0]);
    Solid {
        way_id: id,
        node_ids,
        movable: Vec::new(),
        ring,
        heights: Heights {
            min_height: 0.0,
            height: h,
            roof_height: rh,
        },
        roof,
        tags: Default::default(),
        wall_colour: None,
        roof_colour: None,
        is_outline: false,
    }
}

fn scene(n: usize) -> Scene {
    // Neighbours on a grid of 16 m blocks around the origin, skipping the middle.
    let side = (n as f64).sqrt().ceil() as i64 + 6;
    let mut context = Vec::new();
    let mut seed = 12345u64;
    let mut rnd = move || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((seed >> 33) as f64) / ((1u64 << 31) as f64)
    };
    'outer: for gx in 0..side {
        for gy in 0..side {
            let x = (gx - side / 2) as f64 * 16.0;
            let y = (gy - side / 2) as f64 * 16.0;
            if x.abs() < 40.0 && y.abs() < 40.0 {
                continue;
            }
            let h = 6.0 + rnd() * 24.0;
            let roof = if rnd() < 0.3 {
                RoofShape::Gabled { across: false }
            } else {
                RoofShape::Flat
            };
            let rh = if matches!(roof, RoofShape::Flat) {
                0.0
            } else {
                3.0
            };
            context.push(boxed(
                1000 + context.len() as i64,
                x,
                y,
                11.0,
                9.0,
                h,
                roof,
                rh,
            ));
            if context.len() >= n {
                break 'outer;
            }
        }
    }
    let parts = vec![
        boxed(1, -30.0, -20.0, 60.0, 40.0, 12.0, RoofShape::Flat, 0.0),
        boxed(2, -10.0, -10.0, 20.0, 20.0, 45.0, RoofShape::Pyramidal, 6.0),
    ];
    Scene {
        frame: LocalProjection::new((0.0, 0.0)),
        building: Building {
            root: BuildingRoot::Way(1),
            outline: None,
            parts,
        },
        context,
        ground_radius: 200.0,
        building_radius: 40.0,
        touching: Vec::new(),
        relation_members: None,
    }
}

fn main() {
    let args: Vec<usize> = std::env::args()
        .skip(1)
        .filter_map(|a| a.parse().ok())
        .collect();
    let n = *args.first().unwrap_or(&2000);
    let (w, h) = (*args.get(1).unwrap_or(&800), *args.get(2).unwrap_or(&600));
    let ss = *args.get(3).unwrap_or(&1);

    let scene = scene(n);
    let t = Instant::now();
    let context = build_context_mesh(&scene);
    let ctx_ms = t.elapsed().as_secs_f64() * 1000.0;
    let style = MeshStyle::default();

    let cam = OrbitCamera::framing(Vec3::new(0.0, 0.0, 15.0), 40.0, 45.0);
    let mut hi = Frame::new(w * ss, h * ss);
    let mut out = Frame::new(w, h);
    let frames = 30;
    let mut build_ms = 0.0;
    let mut draw_ms = 0.0;
    let mut down_ms = 0.0;
    for _ in 0..frames {
        let t = Instant::now();
        let building = build_building_mesh(&scene, &style, &[]);
        build_ms += t.elapsed().as_secs_f64() * 1000.0;

        let t = Instant::now();
        hi.clear([200, 220, 235, 255]);
        let vp = cam.view_proj(w as f32 / h as f32, 400.0);
        draw(&mut hi, &context, vp);
        draw(&mut hi, &building, vp);
        draw_ms += t.elapsed().as_secs_f64() * 1000.0;

        let t = Instant::now();
        if ss > 1 {
            hi.downsample(ss, &mut out);
        }
        down_ms += t.elapsed().as_secs_f64() * 1000.0;
    }
    let f = frames as f64;
    println!(
        "neighbours={} tris={} {}x{} ss={} | context mesh {:.1} ms (once) | per frame: building mesh {:.2} ms, raster {:.2} ms, downsample {:.2} ms",
        scene.context.len(),
        context.indices.len() / 3,
        w, h, ss, ctx_ms, build_ms / f, draw_ms / f, down_ms / f
    );
    let src = if ss > 1 { &out } else { &hi };
    let lit = src.rgba.chunks_exact(4).filter(|p| p[3] == 255).count();
    println!("covered pixels: {lit}");
    if let Ok(path) = std::env::var("BENCH_PPM") {
        let mut s = format!("P6\n{} {}\n255\n", w, h).into_bytes();
        for p in src.rgba.chunks_exact(4) {
            s.extend_from_slice(&p[..3]);
        }
        std::fs::write(path, s).unwrap();
    }
}
