//! Draw every lane-drawing test case without a window and write a gallery
//! page to look them over side by side. Run with:
//!   cargo run --example lane_gallery [-- [--ppm N] [--stages] [--only PREFIX...] [--out DIR] [FILE.osm]]
//!
//! Defaults: `tests/fixtures/lane-cases.osm` (built by
//! `scripts/make-lane-cases.py`), 4 px per metre (about zoom 19.2 at 45°N),
//! `target/lane-gallery/`. The OSM centre lines and nodes are overlaid in
//! magenta. `--stages` fills asphalt in a colour per paint stage (grey: the
//! way itself, blue: taper, orange: junction patch, green: fillet, purple:
//! turning circle). `--only J --only K02` draws just the cases whose ids
//! start with those. `--crop PX` sets how much of each case, centred on its
//! junction, the contact sheets show (default 440 of the 900 px canvas). Cases whose geometry fails a sanity check are outlined in red,
//! with the reason, and listed on stdout.

use osm_gpui::lane_cases::{render_cases, CaseRender, Options, CANVAS_PX};
use osm_gpui::osm::OsmParser;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

fn main() {
    let mut file = "tests/fixtures/lane-cases.osm".to_string();
    let mut opts = Options::default();
    let mut out = PathBuf::from("target/lane-gallery");
    let mut crop = 440.0f32;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--ppm" => opts.px_per_m = args.next().and_then(|v| v.parse().ok()).expect("--ppm N"),
            "--stages" => opts.tint_stages = true,
            "--only" => opts.only.push(args.next().expect("--only PREFIX")),
            "--out" => out = args.next().expect("--out DIR").into(),
            "--crop" => crop = args.next().and_then(|v| v.parse().ok()).expect("--crop PX"),
            _ => file = a,
        }
    }
    let ppm = opts.px_per_m;
    let data = OsmParser::parse_file(&file).unwrap_or_else(|e| panic!("{file}: {e}"));
    std::fs::create_dir_all(&out).expect("create output dir");
    let cases = render_cases(&data, &opts);

    let mut html = String::new();
    let _ = write!(
        html,
        "<!doctype html><meta charset=utf-8><title>Lane cases</title><style>\
         body{{font:13px system-ui;margin:16px;background:#f6f5f2;color:#222}}\
         h2{{margin:24px 0 8px}}\
         .case{{display:inline-block;vertical-align:top;width:404px;margin:0 12px 16px 0}}\
         .case img{{width:400px;height:400px;border:2px solid transparent;background:#E9E5DC}}\
         .bad img{{border-color:#d22}}.bad .why{{color:#d22}}\
         .t{{font-weight:600}}</style>\
         <h1>Lane cases</h1><p>{file}, {ppm} px/m. \
         Magenta: OSM centre lines and nodes. Click a drawing for full size.</p>",
    );
    let mut group = None;
    let mut failing = Vec::new();
    for case in &cases {
        let letter = case.id.chars().next();
        if letter != group {
            group = letter;
            let _ = write!(html, "<h2>{}</h2>", letter.unwrap_or('?'));
        }
        let class = if case.problems.is_empty() {
            "case"
        } else {
            "case bad"
        };
        let name = format!("{}.svg", case.id);
        std::fs::write(out.join(&name), &case.svg).expect("write svg");
        let _ = write!(
            html,
            "<div class=\"{class}\"><div class=t>{} {}</div>\
             <a href=\"{name}\"><img src=\"{name}\" width={CANVAS_PX} height={CANVAS_PX}></a>",
            case.id,
            esc(&case.title)
        );
        for p in &case.problems {
            let _ = write!(html, "<div class=why>{}</div>", esc(p));
        }
        html.push_str("</div>");
        if !case.problems.is_empty() {
            failing.push(format!(
                "{} {}: {}",
                case.id,
                case.title,
                case.problems.join("; ")
            ));
        }
    }
    write_sheets(&out, &cases, crop, !opts.only.is_empty());
    let index = out.join("index.html");
    std::fs::write(&index, html).expect("write index");
    println!("{} cases -> {}", cases.len(), index.display());
    for f in &failing {
        println!("  {f}");
    }
}

/// Contact sheets of nine cases per category (`sheet-A1.svg`, ...), or of
/// all the cases together (`sheet-selected.svg`, ...) when they were picked
/// with `--only`: each case cropped to the middle of its canvas, where its
/// junction is.
fn write_sheets(out: &Path, cases: &[CaseRender], crop: f32, together: bool) {
    const TILE: f32 = 500.0;
    const COLS: usize = 3;
    let mut groups: std::collections::BTreeMap<String, Vec<&CaseRender>> = Default::default();
    for c in cases {
        let group = if together {
            "selected".to_string()
        } else {
            c.id.chars().next().unwrap_or('?').to_string()
        };
        groups.entry(group).or_default().push(c);
    }
    for (letter, cases) in groups {
        // Nine to a sheet, so every sheet is square.
        let pages = cases.len().div_ceil(9);
        for (page, cases) in cases.chunks(9).enumerate() {
            let name = if pages == 1 {
                letter.to_string()
            } else {
                format!("{letter}{}", page + 1)
            };
            let (w, h) = (COLS as f32 * TILE, COLS as f32 * (TILE + 24.0));
            let mut svg = format!(
                "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\">\
                 <rect width=\"{w}\" height=\"{h}\" fill=\"#fff\"/>"
            );
            let c0 = (CANVAS_PX - crop) / 2.0;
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
                     <svg x=\"{x}\" y=\"{iy}\" width=\"{s}\" height=\"{s}\" viewBox=\"{c0} {c0} {crop} {crop}\">{inner}</svg>",
                    c.id,
                    esc(&c.title),
                    tx = x + 6.0,
                    ty = y + 17.0,
                    iy = y + 24.0,
                    s = TILE - 6.0,
                );
            }
            svg.push_str("</svg>");
            std::fs::write(out.join(format!("sheet-{name}.svg")), svg).expect("write sheet");
        }
    }
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
