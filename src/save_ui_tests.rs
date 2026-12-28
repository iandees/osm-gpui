//! File > Save: writing a layer back to the file it was opened from.

use super::*;
use crate::test_support::*;
use gpui::{point, TestAppContext};
use osm_gpui::layers::{osm_layer::OsmLayer, LayerId};
use osm_gpui::osm_file::{self, Compression};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

const FILE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6" upload="never">
  <node id="1" version="1" lat="40.0" lon="-74.0"/>
</osm>
"#;

/// A directory of this test's own, removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("osm-gpui-save-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Open `path` as File > Open does, with `compression` as the load report's.
fn open(view: &mut MapViewer, path: &Path, compression: Compression) -> LayerId {
    let mut loaded = osm_file::load(path, None).unwrap();
    loaded.report.compression = compression;
    let id = view.layer_manager.alloc_id();
    let layer = OsmLayer::new_with_edits(id, "area".to_string(), loaded.data.into(), &loaded.edits);
    view.layer_manager.add_layer(Box::new(layer));
    view.active_layer = Some(id);
    view.note_opened_file(id, path, &loaded.report);
    id
}

fn add_node(view: &mut MapViewer, x: f32) {
    view.enter_mode(EditMode::Add);
    view.handle_add_click(point(px(x), px(100.0)), false);
    view.set_add_progress(None);
}

/// Whether the Layers panel marks layer `id` as having changes to save.
fn marked(view: &MapViewer, id: LayerId) -> bool {
    view.layer_rows().iter().any(|row| row.1 == id && row.4)
}

fn unsaved(view: &MapViewer, id: LayerId) -> bool {
    let layer = view.layer_manager.find_layer(id).and_then(|l| l.as_osm());
    view.has_unsaved_work(layer.unwrap())
}

#[gpui::test]
fn save_writes_the_opened_file_and_keeps_the_original(cx: &mut TestAppContext) {
    let dir = TempDir::new();
    let path = dir.0.join("area.osm");
    let backup = dir.0.join("area.osm~");
    std::fs::write(&path, FILE).unwrap();
    let window = new_window(cx);

    let id = window
        .update(cx, |view, _w, cx| {
            let id = open(view, &path, Compression::None);
            assert!(!unsaved(view, id));
            add_node(view, 100.0);
            assert!(unsaved(view, id));
            assert!(marked(view, id));
            view.on_save_osm_file(&SaveOsmFile, _w, cx);
            id
        })
        .unwrap();
    cx.run_until_parked();

    let first = std::fs::read_to_string(&path).unwrap();
    assert!(first.contains("action=\"modify\""), "{first}");
    assert!(first.contains(" upload=\"never\">"), "{first}");
    window
        .update(cx, |view, _w, _cx| {
            let layer = view.layer_manager.find_layer(id).and_then(|l| l.as_osm());
            assert!(layer.unwrap().protection().no_upload);
        })
        .unwrap();
    assert_eq!(std::fs::read_to_string(&backup).unwrap(), FILE);

    window
        .update(cx, |view, w, cx| {
            // In the file, but still to be uploaded.
            assert!(!unsaved(view, id));
            assert!(!marked(view, id));
            assert!(view.has_uploadable_changes());
            add_node(view, 200.0);
            assert!(unsaved(view, id));
            view.on_save_osm_file(&SaveOsmFile, w, cx);
        })
        .unwrap();
    cx.run_until_parked();

    assert_ne!(std::fs::read_to_string(&path).unwrap(), first);
    assert_eq!(std::fs::read_to_string(&backup).unwrap(), FILE);
    assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 2);
}

#[gpui::test]
fn a_compressed_file_is_never_written_over(cx: &mut TestAppContext) {
    let dir = TempDir::new();
    let path = dir.0.join("area.osm.gz");
    std::fs::write(&path, FILE).unwrap();
    with_view(cx, move |view, _w, _cx| {
        let id = open(view, &path, Compression::Gzip);
        assert!(view.save_target(id).is_none());
    });
}

#[gpui::test]
fn a_failed_save_leaves_the_edits_unsaved(cx: &mut TestAppContext) {
    let dir = TempDir::new();
    let path = dir.0.join("area.osm");
    std::fs::write(&path, FILE).unwrap();
    let missing = dir.0.join("missing").join("area.osm");
    let window = new_window(cx);

    let id = window
        .update(cx, |view, _w, cx| {
            let id = open(view, &path, Compression::None);
            add_node(view, 100.0);
            view.write_layer(id, missing, cx);
            id
        })
        .unwrap();
    cx.run_until_parked();

    window
        .update(cx, |view, _w, _cx| {
            assert!(unsaved(view, id));
            assert_eq!(view.save_target(id), Some(path.as_path()));
        })
        .unwrap();
}

#[gpui::test]
fn save_writes_only_the_layer_being_edited(cx: &mut TestAppContext) {
    let dir = TempDir::new();
    let first = dir.0.join("first.osm");
    let second = dir.0.join("second.osm");
    std::fs::write(&first, FILE).unwrap();
    std::fs::write(&second, FILE).unwrap();
    let window = new_window(cx);
    let (a, b) = (first.clone(), second.clone());

    window
        .update(cx, move |view, w, cx| {
            let a_id = open(view, &a, Compression::None);
            add_node(view, 100.0);
            let b_id = open(view, &b, Compression::None);
            add_node(view, 200.0);
            // No layer being edited: nothing is written.
            view.active_layer = None;
            view.on_save_osm_file(&SaveOsmFile, w, cx);
            assert!(marked(view, a_id) && marked(view, b_id));
            view.active_layer = Some(b_id);
            view.on_save_osm_file(&SaveOsmFile, w, cx);
        })
        .unwrap();
    cx.run_until_parked();

    assert_eq!(std::fs::read_to_string(&first).unwrap(), FILE);
    assert_ne!(std::fs::read_to_string(&second).unwrap(), FILE);
}
