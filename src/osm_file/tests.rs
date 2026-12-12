use super::pbf_test_writer::{encode, Options};
use super::*;
use crate::osm::OsmParser;
use crate::transfer::{TransferKind, TransferPhase};
use std::io::{Cursor, Write};

const XML: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/small.osm");
const PBF: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/small.osm.pbf");

fn xml_data() -> OsmData {
    OsmParser::parse_file(XML).unwrap()
}

fn load_bytes(bytes: Vec<u8>) -> Result<LoadedFile, OpenError> {
    load_counted(Cursor::new(bytes), usize::MAX)
}

fn assert_same_objects(a: &OsmData, b: &OsmData) {
    assert_eq!(a.nodes, b.nodes);
    assert_eq!(a.ways, b.ways);
    assert_eq!(a.relations, b.relations);
}

fn fixture_options() -> Options {
    Options {
        bbox: Some((6.12, 49.61, 6.14, 49.62)),
        ..Options::default()
    }
}

/// Rewrites `tests/fixtures/small.osm.pbf` from `small.osm`:
/// `cargo test regenerate_pbf_fixture -- --ignored`.
#[test]
#[ignore]
fn regenerate_pbf_fixture() {
    std::fs::write(PBF, encode(&xml_data(), fixture_options(), &[])).unwrap();
}

#[test]
fn checked_in_pbf_matches_the_xml() {
    let loaded = load(Path::new(PBF), None).unwrap();
    assert_eq!(loaded.report.format, Format::Pbf);
    assert_same_objects(&loaded.data, &xml_data());
    assert!(loaded.edits.is_empty());
    assert_eq!(loaded.report.nodes, 6);
    assert_eq!(loaded.report.ways, 2);
    assert_eq!(loaded.report.relations, 2);
    assert_eq!(loaded.report.unversioned, 0);
    // Header bounding box becomes the downloaded area.
    let want = xml_data().bounds[0];
    assert_eq!(loaded.data.bounds.len(), 1);
    let got = loaded.data.bounds[0];
    for (a, b) in [
        (got.min_lat, want.min_lat),
        (got.max_lat, want.max_lat),
        (got.min_lon, want.min_lon),
        (got.max_lon, want.max_lon),
    ] {
        assert!((a - b).abs() < 1e-9, "{a} vs {b}");
    }
}

#[test]
fn xml_loads_through_the_same_entry_point() {
    let loaded = load(Path::new(XML), None).unwrap();
    assert_eq!(loaded.report.format, Format::Xml);
    assert_eq!(loaded.report.compression, Compression::None);
    assert_eq!(loaded.data, xml_data());
}

#[test]
fn dense_and_plain_nodes_decode_identically() {
    let xml = xml_data();
    for dense in [true, false] {
        let bytes = encode(
            &xml,
            Options {
                dense,
                ..Options::default()
            },
            &[],
        );
        let loaded = load_bytes(bytes).unwrap();
        assert_same_objects(&loaded.data, &xml);
        assert!(loaded.data.bounds.is_empty());
    }
}

#[test]
fn coordinates_match_the_text_parser_bit_for_bit() {
    let loaded = load(Path::new(PBF), None).unwrap();
    let xml = xml_data();
    for (id, n) in &xml.nodes {
        let p = &loaded.data.nodes[id];
        assert_eq!(p.lat.to_bits(), n.lat.to_bits(), "lat of {id}");
        assert_eq!(p.lon.to_bits(), n.lon.to_bits(), "lon of {id}");
    }
}

#[test]
fn files_without_metadata_get_version_zero_and_are_counted() {
    let xml = xml_data();
    for dense in [true, false] {
        let loaded = load_bytes(encode(
            &xml,
            Options {
                metadata: false,
                dense,
                ..Options::default()
            },
            &[],
        ))
        .unwrap();
        assert_eq!(loaded.data.nodes.len(), 6);
        assert!(loaded.data.nodes.values().all(|n| n.version == 0));
        assert!(loaded.data.ways.values().all(|w| w.version == 0));
        assert!(loaded.data.relations.iter().all(|r| r.version == 0));
        assert_eq!(loaded.report.unversioned, 6 + 2 + 2);
        // Everything else survives.
        let id = NodeId(2);
        assert_eq!(loaded.data.nodes[&id].tags, xml.nodes[&id].tags);
    }
}

#[test]
fn pbf_metadata_is_kept_for_the_selection_panel() {
    let xml = xml_data();
    for dense in [true, false] {
        load_bytes(encode(
            &xml,
            Options {
                dense,
                ..Options::default()
            },
            &[],
        ))
        .unwrap();
        let server = crate::settings_store::api_base_url();
        for (kind, id, version) in [
            (crate::selection::FeatureKind::Node, 1, 3),
            (
                crate::selection::FeatureKind::Way,
                xml.ways.keys().next().unwrap().get(),
                { xml.ways.values().next().unwrap().version as u32 },
            ),
        ] {
            let edit = crate::edit_meta::get(&server, kind, id, version)
                .unwrap_or_else(|| panic!("{kind:?} {id} v{version} has no edit info"));
            assert_eq!(edit.user.as_deref(), Some("tester"));
            assert_eq!(edit.changeset, Some(12345));
            assert_eq!(edit.timestamp, Some(1_700_000_000));
        }
    }
}

#[test]
fn invisible_objects_are_skipped() {
    let xml = xml_data();
    let loaded = load_bytes(encode(&xml, Options::default(), &[(99, 49.0, 6.0)])).unwrap();
    assert_eq!(loaded.report.skipped_invisible, 1);
    assert!(!loaded.data.nodes.contains_key(&NodeId(99)));
    assert_same_objects(&loaded.data, &xml);
}

#[test]
fn history_files_are_refused() {
    let bytes = encode(
        &xml_data(),
        Options {
            history: true,
            ..Options::default()
        },
        &[],
    );
    assert!(matches!(load_bytes(bytes), Err(OpenError::Unsupported(_))));
}

#[test]
fn too_many_nodes_are_refused() {
    let bytes = encode(&xml_data(), Options::default(), &[]);
    match load_counted(Cursor::new(bytes), 5) {
        Err(OpenError::TooLarge { nodes: 6, max: 5 }) => {}
        other => panic!("{:?}", other.err()),
    }
    let xml = std::fs::read(XML).unwrap();
    assert!(matches!(
        load_counted(Cursor::new(xml), 5),
        Err(OpenError::TooLarge { .. })
    ));
}

fn bz2(bytes: &[u8]) -> Vec<u8> {
    let mut e = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
    e.write_all(bytes).unwrap();
    e.finish().unwrap()
}

fn gz(bytes: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    e.write_all(bytes).unwrap();
    e.finish().unwrap()
}

#[test]
fn compressed_xml_and_pbf_open() {
    let xml_bytes = std::fs::read(XML).unwrap();
    let pbf_bytes = std::fs::read(PBF).unwrap();
    let want = xml_data();

    let l = load_bytes(bz2(&xml_bytes)).unwrap();
    assert_eq!(
        (l.report.format, l.report.compression),
        (Format::Xml, Compression::Bzip2)
    );
    assert_eq!(l.data, want);

    let l = load_bytes(gz(&xml_bytes)).unwrap();
    assert_eq!(
        (l.report.format, l.report.compression),
        (Format::Xml, Compression::Gzip)
    );
    assert_eq!(l.data, want);

    let l = load_bytes(bz2(&pbf_bytes)).unwrap();
    assert_eq!(
        (l.report.format, l.report.compression),
        (Format::Pbf, Compression::Bzip2)
    );
    assert_same_objects(&l.data, &want);

    let l = load_bytes(gz(&pbf_bytes)).unwrap();
    assert_eq!(
        (l.report.format, l.report.compression),
        (Format::Pbf, Compression::Gzip)
    );
    assert_same_objects(&l.data, &want);
}

#[test]
fn multi_stream_bzip2_is_read_to_the_end() {
    // pbzip2 and the planet dumps are several bzip2 streams back to back.
    let xml = std::fs::read_to_string(XML).unwrap();
    let (head, tail) = xml.split_at(xml.find("<way id=\"10\"").unwrap());
    let mut bytes = bz2(head.as_bytes());
    bytes.extend(bz2(tail.as_bytes()));
    assert_eq!(load_bytes(bytes).unwrap().data, xml_data());
}

#[test]
fn format_comes_from_content_not_the_name() {
    // Written to a name that says nothing about it.
    let dir = std::env::temp_dir().join(format!("osm-file-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("data.bin");
    std::fs::write(&path, bz2(&std::fs::read(PBF).unwrap())).unwrap();
    let loaded = load(&path, None).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(loaded.report.format, Format::Pbf);
    assert_eq!(loaded.data.nodes.len(), 6);
}

#[test]
fn truncated_pbf_is_an_error_not_a_panic() {
    let bytes = std::fs::read(PBF).unwrap();
    assert!(load_bytes(bytes[..bytes.len() - 20].to_vec()).is_err());
}

#[test]
fn garbage_is_an_error() {
    assert!(load_bytes(vec![0xff; 64]).is_err());
}

#[test]
fn cancelling_stops_the_read() {
    let handle = TransferHandle::new(TransferKind::Open, TransferPhase::OpeningFile);
    handle.cancel();
    let bytes = std::fs::read(PBF).unwrap();
    assert!(matches!(
        load_reader(Cursor::new(bytes), None, Some(&handle)),
        Err(OpenError::Cancelled)
    ));
}

#[test]
fn progress_reports_the_bytes_consumed() {
    let handle = TransferHandle::new(TransferKind::Open, TransferPhase::OpeningFile);
    let bytes = std::fs::read(PBF).unwrap();
    let len = bytes.len() as u64;
    load_reader(Cursor::new(bytes), Some(len), Some(&handle)).unwrap();
    let p = handle.snapshot();
    assert_eq!(p.total, Some(len));
    assert!(p.bytes > 0 && p.bytes <= len);
}

/// Timing and a cross-check on a real extract:
/// `OSM_GPUI_PBF_PATH=x.osm.pbf cargo test --release --lib measure_extract -- --ignored --nocapture`.
/// Counts the elements with the library's own sequential reader and compares.
#[test]
#[ignore]
fn measure_extract() {
    let path = std::env::var("OSM_GPUI_PBF_PATH").expect("set OSM_GPUI_PBF_PATH");
    let start = std::time::Instant::now();
    let loaded = load_counted(std::fs::File::open(&path).unwrap(), usize::MAX).unwrap();
    println!("load: {:?} {:?}", start.elapsed(), loaded.report);

    let (mut n, mut w, mut r) = (0usize, 0usize, 0usize);
    osmpbf::ElementReader::from_path(&path)
        .unwrap()
        .for_each(|e| match e {
            Element::Node(_) | Element::DenseNode(_) => n += 1,
            Element::Way(_) => w += 1,
            Element::Relation(_) => r += 1,
        })
        .unwrap();
    assert_eq!(
        (n, w, r),
        (
            loaded.report.nodes,
            loaded.report.ways,
            loaded.report.relations
        )
    );
    let missing = loaded
        .data
        .ways
        .values()
        .flat_map(|w| &w.nodes)
        .filter(|id| !loaded.data.nodes.contains_key(id))
        .count();
    println!("way refs to nodes outside the file: {missing}");
}

#[test]
fn container_names() {
    for name in ["a.osm.pbf", "a.PBF", "a.osm.bz2", "a.osm.gz"] {
        assert!(is_osm_container_name(Path::new(name)), "{name}");
    }
    for name in ["a.osm", "a.gpx", "a.geojson", "a.xml"] {
        assert!(!is_osm_container_name(Path::new(name)), "{name}");
    }
}
