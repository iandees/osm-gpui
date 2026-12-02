//! Every lane-drawing case in `tests/fixtures/lane-cases.osm` (built by
//! `scripts/make-lane-cases.py`) draws, at two zooms and three rotations,
//! without non-finite points or geometry flung far from its roads. How the
//! cases look is for a person to judge: `cargo run --example lane_gallery`.

use osm_gpui::lane_cases::render_cases;
use osm_gpui::osm::OsmParser;

fn fixture() -> osm_gpui::osm::OsmData {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/lane-cases.osm");
    OsmParser::parse_file(path).expect("parse lane-cases.osm")
}

#[test]
fn every_case_has_a_title() {
    let cases = render_cases(&fixture(), 4.0, 0.0);
    assert!(cases.len() >= 70, "only {} cases", cases.len());
    for c in &cases {
        assert!(!c.title.is_empty(), "{} has no title", c.id);
    }
}

#[test]
fn every_case_draws_sane_geometry() {
    let data = fixture();
    let mut failures = Vec::new();
    for ppm in [2.0f32, 6.0] {
        for rot in [0.0f32, 37.0, 135.0] {
            for c in render_cases(&data, ppm, rot) {
                for p in &c.problems {
                    failures.push(format!("{} ({ppm} px/m, {rot}°): {p}", c.id));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
