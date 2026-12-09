//! The JOSM preset files the user added: where they are kept, which are
//! enabled, and the presets the editor is running with.
//!
//! Files live in `<data_local_dir>/osm-gpui/josm-presets/` as `<id>.xml`,
//! next to an `index.json` that records, for each file, where it came from
//! (a URL or a path), when it was fetched and whether it is enabled. Nothing
//! is bundled with the program: the files are the user's.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::http::HttpClient;
use crate::josm_presets::{self, Imported, Skipped};
use crate::persist::{self, WriteOpts};

/// One preset file the user added.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresetFile {
    /// Stable id; also the name of the stored copy and part of every id of
    /// the presets and fields read from it.
    pub id: String,
    /// A name to show, e.g. `survey.xml`; also the label beside its presets.
    pub name: String,
    /// The URL or path it was loaded from.
    pub source: String,
    #[serde(default)]
    pub fetched_at: Option<String>,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub presets: usize,
    #[serde(default)]
    pub fields: usize,
    /// Elements left out, as of the last load (at most
    /// [`josm_presets::MAX_SKIPPED`] are listed).
    #[serde(default)]
    pub skipped: Vec<Skipped>,
    #[serde(default)]
    pub skipped_unlisted: usize,
    /// Why the read stopped early, if a limit stopped it.
    #[serde(default)]
    pub truncated: Option<String>,
}

fn yes() -> bool {
    true
}

impl PresetFile {
    pub fn skipped_count(&self) -> usize {
        self.skipped.len() + self.skipped_unlisted
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreIndex {
    #[serde(default)]
    pub files: Vec<PresetFile>,
}

/// The store directory, or `None` when the persistence policy forbids
/// touching the user's real state (tests, scripted runs).
pub fn default_dir() -> Option<PathBuf> {
    if persist::policy() == persist::Policy::Disabled {
        return None;
    }
    Some(
        dirs::data_local_dir()?
            .join("osm-gpui")
            .join("josm-presets"),
    )
}

fn index_path(dir: &Path) -> PathBuf {
    dir.join("index.json")
}

fn file_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.xml"))
}

pub fn load_index(dir: &Path) -> StoreIndex {
    persist::load_json(&index_path(dir), "josm_presets")
}

fn save_index(dir: &Path, index: &StoreIndex) -> Result<(), String> {
    persist::save_json(&index_path(dir), index, WriteOpts::default()).map_err(|e| e.to_string())
}

fn slug(name: &str) -> String {
    let s: String = name
        .trim_end_matches(".xml")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let s = s.trim_matches('-').to_string();
    if s.is_empty() {
        "presets".into()
    } else {
        s
    }
}

/// A display name for a source: the last path or URL segment.
pub fn name_for(source: &str) -> String {
    crate::style::custom::display_name(source)
}

/// Keep `text` as a preset file named `name` that came from `source`. A file
/// from the same source is replaced (and keeps its enabled state). The text
/// is read once to count what it holds; a file that is not a preset file, or
/// holds no usable preset, is refused.
pub fn add(
    dir: &Path,
    name: &str,
    source: &str,
    text: &str,
    fetched_at: Option<String>,
) -> Result<PresetFile, String> {
    let mut index = load_index(dir);
    let existing = index.files.iter().position(|f| f.source == source);
    let id = match existing {
        Some(i) => index.files[i].id.clone(),
        None => {
            let base = slug(name);
            let mut id = base.clone();
            let mut n = 2;
            while index.files.iter().any(|f| f.id == id) {
                id = format!("{base}-{n}");
                n += 1;
            }
            id
        }
    };
    let imported = josm_presets::parse(&id, name, text)?;
    persist::write_atomic(&file_path(dir, &id), text.as_bytes(), WriteOpts::default())
        .map_err(|e| e.to_string())?;
    let entry = PresetFile {
        id,
        name: name.to_string(),
        source: source.to_string(),
        fetched_at,
        enabled: existing.is_none_or(|i| index.files[i].enabled),
        presets: imported.presets.len(),
        fields: imported.fields.len(),
        skipped_unlisted: imported.skipped_unlisted,
        skipped: imported.skipped,
        truncated: imported.truncated,
    };
    match existing {
        Some(i) => index.files[i] = entry.clone(),
        None => index.files.push(entry.clone()),
    }
    save_index(dir, &index)?;
    Ok(entry)
}

pub fn set_enabled(dir: &Path, id: &str, enabled: bool) -> Result<(), String> {
    let mut index = load_index(dir);
    if let Some(f) = index.files.iter_mut().find(|f| f.id == id) {
        f.enabled = enabled;
    }
    save_index(dir, &index)
}

pub fn remove(dir: &Path, id: &str) -> Result<(), String> {
    let mut index = load_index(dir);
    index.files.retain(|f| f.id != id);
    let _ = std::fs::remove_file(file_path(dir, id));
    save_index(dir, &index)
}

/// Read every enabled file of the store, combined. A file that no longer
/// reads is left out.
pub fn load_enabled(dir: &Path) -> Imported {
    let index = load_index(dir);
    let mut all = Imported::default();
    for f in index.files.iter().filter(|f| f.enabled) {
        let Ok(text) = std::fs::read_to_string(file_path(dir, &f.id)) else {
            continue;
        };
        if let Ok(one) = josm_presets::parse(&f.id, &f.name, &text) {
            all.presets.extend(one.presets);
            all.fields.extend(one.fields);
        }
    }
    all
}

/// What a reload works out: the index and the combined enabled files.
/// Reading can take a moment, so [`prepare`] runs off the UI thread and
/// [`apply`] on it.
pub struct Prepared {
    pub index: StoreIndex,
    pub imported: Imported,
}

pub fn prepare(dir: &Path) -> Prepared {
    Prepared {
        index: load_index(dir),
        imported: load_enabled(dir),
    }
}

/// Make the editor use `prepared`'s presets and fields.
pub fn apply(prepared: &Prepared) {
    crate::fields::set_imported(prepared.imported.fields.clone());
    crate::presets::set_imported(prepared.imported.presets.clone());
}

/// Load the user's presets at startup.
pub fn init() {
    if let Some(dir) = default_dir() {
        apply(&prepare(&dir));
    }
}

/// Read preset text from a URL or a file. Blocking: call off the UI thread.
pub fn read_source(location: &str, client: &dyn HttpClient) -> Result<String, String> {
    crate::style::custom::read_source(location.trim(), client)
}

/// The current time as the store records it.
pub fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join("osm-gpui-josm-preset-store-tests")
            .join(format!("{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const PRESETS: &str = r#"<presets><item name="Bench" type="node">
        <key key="amenity" value="bench"/><roles/></item></presets>"#;

    #[test]
    fn add_records_the_source_and_replaces_by_source() {
        let dir = tmp("add");
        let a = add(&dir, "a.xml", "https://x/a.xml", PRESETS, Some("t1".into())).unwrap();
        assert_eq!(a.id, "a");
        assert_eq!((a.presets, a.skipped_count()), (1, 1));
        set_enabled(&dir, &a.id, false).unwrap();
        let again = add(&dir, "a.xml", "https://x/a.xml", PRESETS, Some("t2".into())).unwrap();
        assert_eq!(again.id, a.id);
        assert!(!again.enabled, "a refresh keeps the user's choice");
        let index = load_index(&dir);
        assert_eq!(index.files.len(), 1);
        assert_eq!(index.files[0].fetched_at.as_deref(), Some("t2"));
        assert!(load_enabled(&dir).presets.is_empty());
        set_enabled(&dir, &a.id, true).unwrap();
        assert_eq!(load_enabled(&dir).presets.len(), 1);
        remove(&dir, &a.id).unwrap();
        assert!(load_index(&dir).files.is_empty());
    }

    #[test]
    fn a_bad_file_is_refused_and_not_stored() {
        let dir = tmp("bad");
        assert!(add(&dir, "x.xml", "x", "<osm/>", None).is_err());
        assert!(add(&dir, "x.xml", "x", "<presets/>", None).is_err());
        assert!(load_index(&dir).files.is_empty());
    }

    #[test]
    fn same_names_from_different_sources_get_different_ids() {
        let dir = tmp("ids");
        let a = add(&dir, "p.xml", "one", PRESETS, None).unwrap();
        let b = add(&dir, "p.xml", "two", PRESETS, None).unwrap();
        assert_ne!(a.id, b.id);
    }
}
