//! Draw every lane-drawing test case without a window and write a gallery
//! page to look them over side by side. Run with:
//!   cargo run --example lane_gallery [-- [--ppm N] [--rotate DEG...] [--out DIR] [FILE.osm]]
//!
//! Defaults: `tests/fixtures/lane-cases.osm` (built by
//! `scripts/make-lane-cases.py`), 4 px per metre (about zoom 19.2 at 45°N),
//! no rotation, `target/lane-gallery/`. Give several `--rotate` angles to
//! draw each case at each one, side by side: a case should look the same,
//! only turned. The OSM centre lines and nodes are overlaid in magenta.
//! Cases whose geometry fails a sanity check are outlined in red, with the
//! reason, and listed on stdout.

use osm_gpui::lane_cases::{render_cases, CANVAS_PX};
use osm_gpui::osm::OsmParser;
use std::fmt::Write as _;
use std::path::PathBuf;

fn main() {
    let mut file = "tests/fixtures/lane-cases.osm".to_string();
    let mut ppm = 4.0f32;
    let mut rotations: Vec<f32> = Vec::new();
    let mut out = PathBuf::from("target/lane-gallery");
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--ppm" => ppm = args.next().and_then(|v| v.parse().ok()).expect("--ppm N"),
            "--rotate" => rotations.push(
                args.next()
                    .and_then(|v| v.parse().ok())
                    .expect("--rotate DEG"),
            ),
            "--out" => out = args.next().expect("--out DIR").into(),
            _ => file = a,
        }
    }
    if rotations.is_empty() {
        rotations.push(0.0);
    }
    let data = OsmParser::parse_file(&file).unwrap_or_else(|e| panic!("{file}: {e}"));
    std::fs::create_dir_all(&out).expect("create output dir");

    let renders: Vec<_> = rotations
        .iter()
        .map(|&r| render_cases(&data, ppm, r))
        .collect();
    let mut html = String::new();
    let _ = write!(
        html,
        "<!doctype html><meta charset=utf-8><title>Lane cases</title><style>\
         body{{font:13px system-ui;margin:16px;background:#f6f5f2;color:#222}}\
         h2{{margin:24px 0 8px}}\
         .case{{display:inline-block;vertical-align:top;margin:0 12px 16px 0}}\
         .row{{display:flex;gap:4px}}\
         .row img{{width:{w}px;height:{w}px;border:2px solid transparent;background:#E9E5DC}}\
         .bad img{{border-color:#d22}}.bad .why{{color:#d22}}\
         .t{{font-weight:600}}</style>\
         <h1>Lane cases</h1><p>{file}, {ppm} px/m, rotations {rotations:?}. \
         Magenta: OSM centre lines and nodes. Click a drawing for full size.</p>",
        w = 300 / rotations.len().max(1) + 100,
    );
    let mut group = None;
    let mut failing = Vec::new();
    for (i, case) in renders[0].iter().enumerate() {
        let letter = case.id.chars().next();
        if letter != group {
            group = letter;
            let _ = write!(html, "<h2>{}</h2>", letter.unwrap_or('?'));
        }
        let problems: Vec<String> = renders
            .iter()
            .zip(&rotations)
            .flat_map(|(r, rot)| r[i].problems.iter().map(move |p| format!("{rot}°: {p}")))
            .collect();
        let class = if problems.is_empty() {
            "case"
        } else {
            "case bad"
        };
        let _ = write!(
            html,
            "<div class=\"{class}\"><div class=t>{} {}</div><div class=row>",
            case.id,
            esc(&case.title)
        );
        for (r, rot) in renders.iter().zip(&rotations) {
            let name = format!("{}-r{}.svg", case.id, rot);
            std::fs::write(out.join(&name), &r[i].svg).expect("write svg");
            let _ = write!(
                html,
                "<a href=\"{name}\"><img src=\"{name}\" title=\"{rot}°\" \
                 width={CANVAS_PX} height={CANVAS_PX}></a>"
            );
        }
        html.push_str("</div>");
        for p in &problems {
            let _ = write!(html, "<div class=why>{}</div>", esc(p));
        }
        html.push_str("</div>");
        if !problems.is_empty() {
            failing.push(format!(
                "{} {}: {}",
                case.id,
                case.title,
                problems.join("; ")
            ));
        }
    }
    for (r, rot) in renders.iter().zip(&rotations) {
        write_sheets(&out, r, &format!("-r{rot}"));
    }
    let index = out.join("index.html");
    std::fs::write(&index, html).expect("write index");
    println!("{} cases -> {}", renders[0].len(), index.display());
    for f in &failing {
        println!("  {f}");
    }
}

/// Contact sheets of nine cases per category (`sheet-A1-r0.svg`, ...): each
/// case cropped to the middle of its canvas, where its junction is.
fn write_sheets(out: &std::path::Path, cases: &[osm_gpui::lane_cases::CaseRender], suffix: &str) {
    const TILE: f32 = 500.0;
    const CROP: f32 = 440.0;
    const COLS: usize = 3;
    let mut groups: std::collections::BTreeMap<char, Vec<_>> = Default::default();
    for c in cases {
        groups
            .entry(c.id.chars().next().unwrap_or('?'))
            .or_default()
            .push(c);
    }
    // Nine to a sheet, so every sheet is square.
    let pages = groups.into_iter().flat_map(|(letter, cases)| {
        let n = cases.len().div_ceil(9);
        cases
            .chunks(9)
            .enumerate()
            .map(|(i, c)| {
                let name = if n == 1 {
                    letter.to_string()
                } else {
                    format!("{letter}{}", i + 1)
                };
                (name, c.to_vec())
            })
            .collect::<Vec<_>>()
    });
    for (letter, cases) in pages {
        let rows = COLS;
        let (w, h) = (COLS as f32 * TILE, rows as f32 * (TILE + 24.0));
        let mut svg = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\">\
             <rect width=\"100%\" height=\"100%\" fill=\"#fff\"/>"
        );
        let c0 = (CANVAS_PX - CROP) / 2.0;
        for (i, c) in cases.iter().enumerate() {
            let (x, y) = ((i % COLS) as f32 * TILE, (i / COLS) as f32 * (TILE + 24.0));
            // The case's drawing, minus its own <svg> wrapper.
            let inner = c
                .svg
                .split_once('>')
                .map(|(_, rest)| rest.trim_end_matches("</svg>"))
                .unwrap_or("");
            let _ = write!(
                svg,
                "<text x=\"{tx}\" y=\"{ty}\" font-family=\"sans-serif\" font-size=\"15\">{} {}</text>\
                 <svg x=\"{x}\" y=\"{iy}\" width=\"{s}\" height=\"{s}\" viewBox=\"{c0} {c0} {CROP} {CROP}\">{inner}</svg>",
                c.id,
                esc(&c.title),
                tx = x + 6.0,
                ty = y + 17.0,
                iy = y + 24.0,
                s = TILE - 6.0,
            );
        }
        svg.push_str("</svg>");
        std::fs::write(out.join(format!("sheet-{letter}{suffix}.svg")), svg).expect("write sheet");
    }
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
