//! The validator rule files the user added: where they are kept, which are
//! enabled, and the set the validator is running with.
//!
//! Files live in `<data_local_dir>/osm-gpui/validator-rules/` as
//! `<id>.mapcss`, next to an `index.json` that records, for each file, where
//! it came from (a URL or a path), when it was fetched and whether it is
//! enabled. Nothing is bundled with the program: the rules are the user's,
//! fetched or copied on request.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};

use super::rules::{self, RuleSet};
use crate::http::HttpClient;
use crate::persist::{self, WriteOpts};

/// Where "Get JOSM's rules" lists the rule files (the GitHub contents API of
/// JOSM's source mirror).
pub const JOSM_LISTING_URL: &str =
    "https://api.github.com/repos/JOSM/josm/contents/resources/data/validator?ref=master";

/// Where the rule files are downloaded from when the listing is unavailable.
pub const JOSM_RAW_BASE: &str =
    "https://raw.githubusercontent.com/JOSM/josm/master/resources/data/validator/";

/// The rule files to try when the listing cannot be read.
pub const JOSM_FALLBACK_FILES: &[&str] = &[
    "addresses.mapcss",
    "combinations.mapcss",
    "deprecated.mapcss",
    "geometry.mapcss",
    "highway.mapcss",
    "multiple.mapcss",
    "numeric.mapcss",
    "relation.mapcss",
    "religion.mapcss",
    "territories.mapcss",
    "unnecessary.mapcss",
    "wikipedia.mapcss",
];

/// One rule file the user added.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleFile {
    /// Stable id; also the name of the stored copy.
    pub id: String,
    /// A name to show, e.g. `deprecated.mapcss`.
    pub name: String,
    /// The URL or path it was loaded from.
    pub source: String,
    /// When it was fetched (RFC 3339), if it was.
    #[serde(default)]
    pub fetched_at: Option<String>,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Rules kept, rules or selectors left out, and the self-tests that ran
    /// and failed, as of the last load.
    #[serde(default)]
    pub rules: usize,
    #[serde(default)]
    pub skipped: usize,
    #[serde(default)]
    pub tests: usize,
    #[serde(default)]
    pub tests_failed: usize,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreIndex {
    #[serde(default)]
    pub files: Vec<RuleFile>,
    /// Whether an imported `throwError` blocks the upload like a built-in
    /// error does. Off by default: imported rules are advisory.
    #[serde(default)]
    pub imported_errors_block: bool,
}

// -------------------------------------------------- what the validator runs

static ACTIVE: RwLock<Vec<Arc<RuleSet>>> = RwLock::new(Vec::new());
static GENERATION: AtomicU64 = AtomicU64::new(0);
static ERRORS_BLOCK: AtomicBool = AtomicBool::new(false);

/// The rule sets the validator runs after its built-in checks.
pub fn active() -> Vec<Arc<RuleSet>> {
    ACTIVE.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Replace the running rule sets (and tell the Validation panel to re-run).
pub fn set_active(sets: Vec<Arc<RuleSet>>) {
    *ACTIVE.write().unwrap_or_else(|e| e.into_inner()) = sets;
    GENERATION.fetch_add(1, Ordering::SeqCst);
}

/// Counts changes of the running rules; part of what makes the Validation
/// panel re-run.
pub fn generation() -> u64 {
    GENERATION.load(Ordering::SeqCst)
}

/// Whether imported errors block the upload.
pub fn imported_errors_block() -> bool {
    ERRORS_BLOCK.load(Ordering::SeqCst)
}

pub fn set_imported_errors_block(block: bool) {
    ERRORS_BLOCK.store(block, Ordering::SeqCst);
    GENERATION.fetch_add(1, Ordering::SeqCst);
}

// ---------------------------------------------------------------- storage

/// The rule directory, or `None` when the persistence policy forbids
/// touching the user's real state (tests, scripted runs).
pub fn default_dir() -> Option<PathBuf> {
    if persist::policy() == persist::Policy::Disabled {
        return None;
    }
    Some(
        dirs::data_local_dir()?
            .join("osm-gpui")
            .join("validator-rules"),
    )
}

fn index_path(dir: &Path) -> PathBuf {
    dir.join("index.json")
}

fn file_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.mapcss"))
}

pub fn load_index(dir: &Path) -> StoreIndex {
    persist::load_json(&index_path(dir), "validator_rules")
}

fn save_index(dir: &Path, index: &StoreIndex) -> Result<(), String> {
    persist::save_json(&index_path(dir), index, WriteOpts::default()).map_err(|e| e.to_string())
}

fn slug(name: &str) -> String {
    let s: String = name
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
        "rules".into()
    } else {
        s
    }
}

/// A display name for a source: the last path or URL segment.
pub fn name_for(source: &str) -> String {
    crate::style::custom::display_name(source)
}

/// Keep `text` as a rule file named `name` that came from `source`. A file
/// from the same source is replaced (and keeps its enabled state). The text
/// is parsed once to count what it holds; a file with no usable rule is
/// refused.
pub fn add(
    dir: &Path,
    name: &str,
    source: &str,
    text: &str,
    fetched_at: Option<String>,
) -> Result<RuleFile, String> {
    let set = rules::parse(name, text);
    if set.rule_count() == 0 {
        return Err(match set.skipped.first() {
            Some(s) => format!("no usable rule (line {}: {})", s.line, s.reason),
            None => "the file holds no rules".to_string(),
        });
    }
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
    persist::write_atomic(&file_path(dir, &id), text.as_bytes(), WriteOpts::default())
        .map_err(|e| e.to_string())?;
    let tests = set.self_test();
    let entry = RuleFile {
        id,
        name: name.to_string(),
        source: source.to_string(),
        fetched_at,
        enabled: existing.is_none_or(|i| index.files[i].enabled),
        rules: set.rule_count(),
        skipped: set.skipped.len(),
        tests: tests.len(),
        tests_failed: tests.iter().filter(|t| !t.passed).count(),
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

pub fn set_blocking(dir: &Path, block: bool) -> Result<(), String> {
    let mut index = load_index(dir);
    index.imported_errors_block = block;
    save_index(dir, &index)
}

pub fn remove(dir: &Path, id: &str) -> Result<(), String> {
    let mut index = load_index(dir);
    index.files.retain(|f| f.id != id);
    let _ = std::fs::remove_file(file_path(dir, id));
    save_index(dir, &index)
}

/// Parse every enabled file of the store.
pub fn load_enabled(dir: &Path) -> Vec<Arc<RuleSet>> {
    let index = load_index(dir);
    index
        .files
        .iter()
        .filter(|f| f.enabled)
        .filter_map(|f| {
            let text = std::fs::read_to_string(file_path(dir, &f.id)).ok()?;
            Some(Arc::new(rules::parse(&f.name, &text)))
        })
        .collect()
}

/// Make the validator run the store's enabled files and follow its blocking
/// policy.
pub fn activate(dir: &Path) {
    ERRORS_BLOCK.store(load_index(dir).imported_errors_block, Ordering::SeqCst);
    set_active(load_enabled(dir));
}

/// What a reload works out: the index and the parsed enabled files. Parsing
/// can take a moment, so [`prepare`] runs off the UI thread and [`apply`]
/// (cheap) on it.
pub struct Prepared {
    pub index: StoreIndex,
    pub sets: Vec<Arc<RuleSet>>,
}

pub fn prepare(dir: &Path) -> Prepared {
    Prepared {
        index: load_index(dir),
        sets: load_enabled(dir),
    }
}

/// Make the validator run `prepared`.
pub fn apply(prepared: &Prepared) {
    ERRORS_BLOCK.store(prepared.index.imported_errors_block, Ordering::SeqCst);
    set_active(prepared.sets.clone());
}

/// Load the user's rules at startup.
pub fn init() {
    if let Some(dir) = default_dir() {
        activate(&dir);
    }
}

// ----------------------------------------------------------------- fetching

/// Read rule text from a URL or a file. Blocking: call off the UI thread.
pub fn read_source(location: &str, client: &dyn HttpClient) -> Result<String, String> {
    crate::style::custom::read_source(location.trim(), client)
}

/// The `(name, url)` of each rule file to fetch for "Get JOSM's rules": the
/// repository listing when it can be read, else the fallback names.
pub fn josm_files(client: &dyn HttpClient) -> Vec<(String, String)> {
    let listed = read_source(JOSM_LISTING_URL, client)
        .ok()
        .and_then(|body| parse_listing(&body));
    match listed {
        Some(files) if !files.is_empty() => files,
        _ => JOSM_FALLBACK_FILES
            .iter()
            .map(|n| (n.to_string(), format!("{JOSM_RAW_BASE}{n}")))
            .collect(),
    }
}

/// The `*.mapcss` entries of a GitHub contents listing.
pub fn parse_listing(body: &str) -> Option<Vec<(String, String)>> {
    let json: serde_json::Value = serde_json::from_str(body).ok()?;
    let mut out = Vec::new();
    for item in json.as_array()? {
        let name = item.get("name")?.as_str()?;
        let url = item.get("download_url").and_then(|u| u.as_str());
        if let (true, Some(url)) = (name.ends_with(".mapcss"), url) {
            out.push((name.to_string(), url.to_string()));
        }
    }
    Some(out)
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
            .join("osm-gpui-rule-store-tests")
            .join(format!("{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const RULES: &str = r#"node[foo=bar] { throwWarning: "foo"; }"#;

    #[test]
    fn add_records_the_source_and_replaces_by_source() {
        let dir = tmp("add");
        let a = add(
            &dir,
            "a.mapcss",
            "https://x/a.mapcss",
            RULES,
            Some("t1".into()),
        )
        .unwrap();
        assert!(a.enabled);
        assert_eq!(a.rules, 1);
        set_enabled(&dir, &a.id, false).unwrap();
        let again = add(
            &dir,
            "a.mapcss",
            "https://x/a.mapcss",
            RULES,
            Some("t2".into()),
        )
        .unwrap();
        assert_eq!(again.id, a.id);
        assert!(!again.enabled, "a refresh keeps the user's choice");
        let index = load_index(&dir);
        assert_eq!(index.files.len(), 1);
        assert_eq!(index.files[0].fetched_at.as_deref(), Some("t2"));
        assert!(load_enabled(&dir).is_empty());
        set_enabled(&dir, &a.id, true).unwrap();
        assert_eq!(load_enabled(&dir).len(), 1);
        remove(&dir, &a.id).unwrap();
        assert!(load_index(&dir).files.is_empty());
    }

    #[test]
    fn a_file_without_rules_is_refused() {
        let dir = tmp("empty");
        assert!(add(&dir, "x", "x", "/* nothing */", None).is_err());
        assert!(add(&dir, "x", "x", "@import url(\"a.css\");", None)
            .unwrap_err()
            .contains("@-rules"));
    }

    #[test]
    fn same_names_from_different_sources_get_different_ids() {
        let dir = tmp("ids");
        let a = add(&dir, "r.mapcss", "one", RULES, None).unwrap();
        let b = add(&dir, "r.mapcss", "two", RULES, None).unwrap();
        assert_ne!(a.id, b.id);
    }

    #[test]
    fn listing_keeps_only_mapcss_files() {
        let body = r#"[{"name":"a.mapcss","download_url":"https://h/a.mapcss"},
                       {"name":"words.cfg","download_url":"https://h/words.cfg"},
                       {"name":"dir","download_url":null}]"#;
        assert_eq!(
            parse_listing(body).unwrap(),
            vec![("a.mapcss".to_string(), "https://h/a.mapcss".to_string())]
        );
        assert!(parse_listing("not json").is_none());
    }
}
