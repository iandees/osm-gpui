//! Persistent storage for app-wide settings (see [`AppSettings`]).
//!
//! Stored as JSON in `<config_dir>/osm-gpui/settings.json`. Missing, unreadable, or
//! malformed files fall back to defaults (logged to stderr); a malformed file is
//! first copied to `settings.json.bak`.

use crate::persist::{self, JsonStore, WriteOpts};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub const PRIMARY_API_URL: &str = "https://api.openstreetmap.org";
pub const DEV_API_URL: &str = "https://master.apis.dev.openstreetmap.org";
/// OpenGeofiction, a shared fictional world mapped with the OSM software. Its
/// API and OAuth endpoints are both on this host. Its data is its own: never
/// OpenStreetMap's, and the two must not be copied into each other.
pub const OGF_API_URL: &str = "https://opengeofiction.net";
/// OpenHistoricalMap, a map of the world's history mapped with the OSM
/// software. Its API and OAuth endpoints are both on this host. Its data is
/// its own and its licence (CC0) differs: OpenStreetMap data must not be
/// copied into it.
pub const OHM_API_URL: &str = "https://www.openhistoricalmap.org";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ApiServerChoice {
    #[default]
    Primary,
    Dev,
    OpenGeofiction,
    OpenHistoricalMap,
    Custom,
}

/// App-wide text size preference. See `TextScale` in `ui/style.rs` for the
/// pixel values each preset maps to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum TextSizePreset {
    Small,
    #[default]
    Medium,
    Large,
}

impl TextSizePreset {
    pub const ALL: [TextSizePreset; 3] = [Self::Small, Self::Medium, Self::Large];

    pub fn label(self) -> gpui::SharedString {
        match self {
            Self::Small => crate::tr!("settings.appearance.size_small"),
            Self::Medium => crate::tr!("settings.appearance.size_medium"),
            Self::Large => crate::tr!("settings.appearance.size_large"),
        }
    }

    pub fn as_key(self) -> &'static str {
        match self {
            Self::Small => "small",
            Self::Medium => "medium",
            Self::Large => "large",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.as_key() == key)
    }
}

/// Colour appearance preference: follow the OS, or force light or dark.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default, schemars::JsonSchema,
)]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemePreference {
    pub const ALL: [ThemePreference; 3] = [Self::System, Self::Light, Self::Dark];

    pub fn label(self) -> gpui::SharedString {
        match self {
            Self::System => crate::tr!("settings.appearance.theme_system"),
            Self::Light => crate::tr!("settings.appearance.theme_light"),
            Self::Dark => crate::tr!("settings.appearance.theme_dark"),
        }
    }

    pub fn as_key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.as_key() == key)
    }
}

/// Every field falls back to its `Default` value when absent, so a file from
/// an older build (or one missing a field) keeps the rest of its settings.
/// Enum-valued fields also fall back when the file holds a variant this build
/// does not know.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    #[serde(deserialize_with = "persist::lenient")]
    pub api_server: ApiServerChoice,
    pub custom_api_url: String,
    /// OAuth client IDs, keyed by OAuth base URL (see `auth::oauth_base_for`). OSM's
    /// primary and dev instances have entirely separate app registrations, so a
    /// client_id registered on one is unknown to the other.
    pub client_ids: HashMap<String, String>,
    #[serde(deserialize_with = "persist::lenient")]
    pub text_size_preset: TextSizePreset,
    /// Tile cache size budget, in megabytes.
    pub cache_budget_mb: u64,
    /// User overrides for customizable keyboard shortcuts, keyed by the
    /// shortcut id (see `crate::keybindings::SHORTCUTS`), valued by a gpui
    /// keystroke spec (e.g. `"cmd-o"`). Sparse, so later default changes still
    /// reach users who never overrode a shortcut.
    pub keybindings: HashMap<String, String>,
    /// Width of the main window's side panel in pixels, if the user has
    /// resized it; `None` means the default width.
    pub side_panel_width: Option<f32>,
    /// UI language as a locale tag (e.g. `"en"`). `None` follows the system
    /// locale. Read once at startup, so a change applies after a restart.
    pub language: Option<String>,
    /// Ids of the presets most recently applied in the preset picker, most
    /// recent first (see `crate::preset_recents`).
    pub recent_presets: Vec<String>,
    /// How often each preset has been applied, with decay, so the picker can
    /// boost the frequent ones (see `crate::preset_recents::frequent_ids`).
    pub preset_usage: Vec<crate::preset_recents::PresetUsage>,
    /// Light, dark, or follow the OS.
    #[serde(deserialize_with = "persist::lenient")]
    pub theme: ThemePreference,
    /// Whether layers with unsaved edits are autosaved for crash recovery
    /// (see `crate::autosave`). On by default.
    pub autosave: bool,
    /// True once the user closed the welcome card.
    pub welcome_dismissed: bool,
    /// Reverse the direction in which scrolling zooms the map.
    pub invert_scroll_zoom: bool,
    /// Draw point label text. On by default.
    pub show_labels: bool,
    /// Draw POI icons. On by default.
    pub show_poi_icons: bool,
    /// Draw street names along lines. On by default.
    pub show_street_names: bool,
    /// Draw labels centred in areas. On by default.
    pub show_area_labels: bool,
    /// Draw road lanes on the map when zoomed in far enough, from the lane
    /// tags. Off by default: it adds work to the render path.
    pub show_lanes_on_map: bool,
    /// Draw LIDAR points among the buildings on the tilted map (see
    /// `map3d::lidar`). Off by default: it downloads point clouds.
    pub show_lidar_points: bool,
    /// How opaque the road surface is when lanes are drawn on the map, so the
    /// imagery shows through (see [`AppSettings::lanes_asphalt_opacity`]).
    pub lanes_asphalt_opacity: f32,
    /// Traffic drives on the left where the lanes are drawn and edited:
    /// two-way roads put the forward lanes on the way's left, and the sides
    /// that lane tags leave to the traffic's handedness (a contraflow bike
    /// lane, the direction of an untagged two-way cycle lane) flip. Off by
    /// default (right-hand traffic).
    pub left_hand_traffic: bool,
    /// The `source` text of the last upload, prefilled in the next upload
    /// dialog.
    pub last_source: String,
    /// The last distinct changeset comments, most recent first (see
    /// `crate::changeset_tags::push_recent_comment`).
    pub recent_comments: Vec<String>,
    /// Whether the tag key/value inputs ask taginfo.openstreetmap.org for
    /// suggestions (see `crate::taginfo`). On by default.
    pub suggest_from_taginfo: bool,
    /// The Nominatim-compatible search endpoint the command palette's
    /// "Search places" row sends the typed text to (see `crate::geocode`);
    /// nothing is sent unless the user picks that row.
    pub place_search_url: String,
    /// Download the visible area automatically once the map has been still
    /// for a moment at high zoom (see `crate::auto_fetch`). Off by default.
    pub auto_fetch_data: bool,
    /// Simplify Way's Douglas-Peucker tolerance in metres. Use
    /// [`AppSettings::simplify_tolerance`] to read it: a value outside
    /// [`SIMPLIFY_TOLERANCE_RANGE_M`] (hand-edited file) counts as the default.
    pub simplify_tolerance_m: f64,
    /// Locations (local file paths or http(s) URLs) of the custom MapCSS
    /// styles the user added.
    pub map_styles: Vec<String>,
    /// The location in `map_styles` that is in use; `None` is the built-in
    /// style.
    pub active_map_style: Option<String>,
    /// Where the map was when the app last quit, reopened there next time;
    /// `None` is the built-in starting view.
    pub last_map_view: Option<MapView>,
    /// The main window's position and size when the app last quit; `None` is
    /// the default placement.
    pub window_bounds: Option<WindowRect>,
    /// How downloaded GPS traces draw (colours, width, age filter).
    pub gps_trace_style: crate::trace_style::TraceStyle,
    /// The one-time notice that Mapillary, Fotoshi and Panoramax photos
    /// moved to extensions was shown.
    pub street_imagery_notice_shown: bool,
    /// Look for a newer release at startup (one request to GitHub) and say so
    /// in the status bar when there is one. On by default; Help > Check for
    /// Updates works either way.
    pub check_for_updates: bool,
    /// Listen on 127.0.0.1:8111 for JOSM Remote Control requests from the
    /// "Edit in JOSM" buttons of web sites (see `crate::remote_control`).
    /// Off by default: any web page can send requests to localhost.
    pub remote_control: bool,
    /// The kinds of Remote Control request that run without asking, by
    /// `remote_control::consent::Permission::key`. Anything else waits for
    /// the user's answer in a dialog. Revoked in Settings > Editing.
    pub remote_control_allowed: Vec<String>,
    /// Which feature filters hide features from the map, and the user's own
    /// and changed ones (see `crate::feature_filters`).
    pub feature_filters: crate::feature_filters::FilterSettings,
}

/// A saved window placement in logical pixels (screen coordinates).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl WindowRect {
    pub const MIN_SIZE: (f32, f32) = (400.0, 300.0);
    pub const MAX_SIZE: (f32, f32) = (20000.0, 20000.0);
    /// How much of the window must overlap a display (width, height) for the
    /// user to be able to grab and move it.
    const MIN_VISIBLE: (f32, f32) = (100.0, 50.0);

    /// `self` if usable: finite, within the size limits, and visibly on at
    /// least one of `displays` (each `(x, y, width, height)`), so a window
    /// last seen on a disconnected monitor falls back to the default. With no
    /// displays known the screen check is skipped.
    pub fn validated(self, displays: &[(f32, f32, f32, f32)]) -> Option<Self> {
        let finite = [self.x, self.y, self.width, self.height]
            .iter()
            .all(|v| v.is_finite());
        let sized = (Self::MIN_SIZE.0..=Self::MAX_SIZE.0).contains(&self.width)
            && (Self::MIN_SIZE.1..=Self::MAX_SIZE.1).contains(&self.height);
        if !finite || !sized {
            return None;
        }
        let visible = displays.is_empty()
            || displays.iter().any(|&(dx, dy, dw, dh)| {
                let w = (self.x + self.width).min(dx + dw) - self.x.max(dx);
                let h = (self.y + self.height).min(dy + dh) - self.y.max(dy);
                w >= Self::MIN_VISIBLE.0 && h >= Self::MIN_VISIBLE.1
            });
        visible.then_some(self)
    }
}

/// A saved map position: the centre and zoom level of the viewport.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MapView {
    pub lat: f64,
    pub lon: f64,
    pub zoom: f64,
}

impl MapView {
    /// The view to start at: `self` if it is usable (finite, on the map, a
    /// sane zoom), so a hand-edited file can't leave the map unusable.
    pub fn validated(self) -> Option<Self> {
        let ok = self.lat.is_finite()
            && self.lon.is_finite()
            && self.zoom.is_finite()
            && (-85.0..=85.0).contains(&self.lat)
            && (-180.0..=180.0).contains(&self.lon)
            && (0.0..=24.0).contains(&self.zoom);
        ok.then_some(self)
    }
}

/// The allowed range of the Simplify Way tolerance, in metres (inclusive).
pub const SIMPLIFY_TOLERANCE_RANGE_M: (f64, f64) = (0.1, 100.0);

fn default_simplify_tolerance_m() -> f64 {
    crate::geometry::SIMPLIFY_TOLERANCE_M
}

/// `value` if it is a usable Simplify Way tolerance (finite, within
/// [`SIMPLIFY_TOLERANCE_RANGE_M`]).
pub fn valid_simplify_tolerance(value: f64) -> Option<f64> {
    let (lo, hi) = SIMPLIFY_TOLERANCE_RANGE_M;
    (value.is_finite() && (lo..=hi).contains(&value)).then_some(value)
}

/// Parse the text of the tolerance field (a decimal point or comma is fine).
pub fn parse_simplify_tolerance(text: &str) -> Option<f64> {
    valid_simplify_tolerance(text.trim().replace(',', ".").parse::<f64>().ok()?)
}

fn default_cache_budget_mb() -> u64 {
    500
}

fn default_suggest_from_taginfo() -> bool {
    true
}

fn default_autosave() -> bool {
    true
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            api_server: ApiServerChoice::Primary,
            custom_api_url: String::new(),
            client_ids: HashMap::new(),
            text_size_preset: TextSizePreset::default(),
            cache_budget_mb: default_cache_budget_mb(),
            keybindings: HashMap::new(),
            side_panel_width: None,
            language: None,
            recent_presets: Vec::new(),
            preset_usage: Vec::new(),
            theme: ThemePreference::default(),
            autosave: default_autosave(),
            welcome_dismissed: false,
            invert_scroll_zoom: false,
            show_labels: true,
            show_poi_icons: true,
            show_street_names: true,
            show_area_labels: true,
            show_lanes_on_map: false,
            show_lidar_points: false,
            lanes_asphalt_opacity: 1.0,
            left_hand_traffic: false,
            last_source: String::new(),
            recent_comments: Vec::new(),
            suggest_from_taginfo: default_suggest_from_taginfo(),
            place_search_url: crate::geocode::DEFAULT_URL.to_string(),
            auto_fetch_data: false,
            simplify_tolerance_m: default_simplify_tolerance_m(),
            map_styles: Vec::new(),
            active_map_style: None,
            last_map_view: None,
            window_bounds: None,
            gps_trace_style: Default::default(),
            street_imagery_notice_shown: false,
            check_for_updates: true,
            remote_control: false,
            remote_control_allowed: crate::remote_control::consent::default_allowed(),
            feature_filters: Default::default(),
        }
    }
}

/// The least opaque the road surface can be set to: below this the lanes
/// would be hard to find at all.
pub const MIN_LANES_ASPHALT_OPACITY: f32 = 0.1;

impl AppSettings {
    /// The label toggles, as the map layers take them.
    pub fn label_visibility(&self) -> crate::layers::labels::LabelVisibility {
        crate::layers::labels::LabelVisibility {
            labels: self.show_labels,
            poi_icons: self.show_poi_icons,
            street_names: self.show_street_names,
            area_labels: self.show_area_labels,
        }
    }

    /// The road surface opacity for lanes on the map, kept within
    /// [`MIN_LANES_ASPHALT_OPACITY`]..=1 (a hand-edited or missing value
    /// can't make the roads vanish or draw as NaN).
    pub fn lanes_asphalt_opacity(&self) -> f32 {
        if self.lanes_asphalt_opacity.is_finite() {
            self.lanes_asphalt_opacity
                .clamp(MIN_LANES_ASPHALT_OPACITY, 1.0)
        } else {
            1.0
        }
    }

    /// The Simplify Way tolerance in metres, the default if the stored value
    /// is out of range.
    pub fn simplify_tolerance(&self) -> f64 {
        valid_simplify_tolerance(self.simplify_tolerance_m)
            .unwrap_or_else(default_simplify_tolerance_m)
    }

    /// The OSM API base URL implied by the current selection (no trailing slash).
    pub fn api_base_url(&self) -> String {
        match self.api_server {
            ApiServerChoice::Primary => PRIMARY_API_URL.to_string(),
            ApiServerChoice::Dev => DEV_API_URL.to_string(),
            ApiServerChoice::OpenGeofiction => OGF_API_URL.to_string(),
            ApiServerChoice::OpenHistoricalMap => OHM_API_URL.to_string(),
            ApiServerChoice::Custom => self.custom_api_url.trim_end_matches('/').to_string(),
        }
    }
}

/// Global in-memory cache of app settings shared between the app and settings window.
static APP_SETTINGS: JsonStore<AppSettings> = JsonStore::new();

/// Initialize the global store with the loaded settings. Call this once at startup.
pub fn init_store(settings: AppSettings) {
    APP_SETTINGS.init(settings);
}

/// Apply `f` to the store's current settings, so only the fields `f` touches
/// change and a value written elsewhere in the meantime is never reverted.
/// Written to disk when `persist` is true.
pub fn update(persist: bool, f: impl FnOnce(&mut AppSettings)) {
    let Some(updated) = update_in(&APP_SETTINGS, default_path().as_deref(), persist, f) else {
        return;
    };
    // The server may have changed: learn its capabilities in the background
    // (a no-op when already known). Never from unit tests: no network there.
    #[cfg(not(test))]
    if persist {
        let base = updated.api_base_url();
        if base.starts_with("http://") || base.starts_with("https://") {
            crate::capabilities::ensure_fetched(crate::http::default_client(), &base);
        }
    }
    #[cfg(test)]
    let _ = updated;
}

/// [`update`] against an explicit store and file. `None` when the store is
/// not initialized.
fn update_in(
    store: &JsonStore<AppSettings>,
    path: Option<&Path>,
    persist: bool,
    f: impl FnOnce(&mut AppSettings),
) -> Option<AppSettings> {
    if !persist {
        return store.update("settings_store", f);
    }
    store.update_and_save("settings_store", f, |updated| {
        persist::save_reporting("settings_store", path, |p| save_to(p, updated));
    })
}

pub fn set_welcome_dismissed(dismissed: bool, persist: bool) {
    update(persist, |s| s.welcome_dismissed = dismissed);
}

pub fn set_invert_scroll_zoom(invert: bool, persist: bool) {
    update(persist, |s| s.invert_scroll_zoom = invert);
}

pub fn set_show_labels(on: bool, persist: bool) {
    update(persist, |s| s.show_labels = on);
}

pub fn set_show_poi_icons(on: bool, persist: bool) {
    update(persist, |s| s.show_poi_icons = on);
}

pub fn set_show_street_names(on: bool, persist: bool) {
    update(persist, |s| s.show_street_names = on);
}

pub fn set_show_area_labels(on: bool, persist: bool) {
    update(persist, |s| s.show_area_labels = on);
}

pub fn set_auto_fetch_data(on: bool, persist: bool) {
    update(persist, |s| s.auto_fetch_data = on);
}

/// Whether Remote Control requests of kind `permission` run without asking.
pub fn remote_permission_allowed(permission: crate::remote_control::consent::Permission) -> bool {
    crate::remote_control::consent::is_allowed(&snapshot().remote_control_allowed, permission)
}

/// Allow (or stop allowing) every kind of request in `permissions` without
/// asking.
pub fn set_remote_permissions(
    permissions: &[crate::remote_control::consent::Permission],
    allowed: bool,
    persist: bool,
) {
    update(persist, |s| {
        for &p in permissions {
            crate::remote_control::consent::set_allowed(&mut s.remote_control_allowed, p, allowed);
        }
    });
}

pub fn set_suggest_from_taginfo(on: bool, persist: bool) {
    update(persist, |s| s.suggest_from_taginfo = on);
}

/// Values outside the allowed range are ignored (`false`).
pub fn set_simplify_tolerance(metres: f64, persist: bool) -> bool {
    let Some(metres) = valid_simplify_tolerance(metres) else {
        return false;
    };
    update(persist, |s| s.simplify_tolerance_m = metres);
    true
}

pub fn set_last_map_view(view: MapView, persist: bool) {
    update(persist, |s| s.last_map_view = Some(view));
}

pub fn set_window_bounds(rect: WindowRect, persist: bool) {
    update(persist, |s| s.window_bounds = Some(rect));
}

pub fn set_gps_trace_style(style: crate::trace_style::TraceStyle, persist: bool) {
    update(persist, |s| s.gps_trace_style = style);
}

/// Remember the source text and the comment of an upload that went through:
/// the source is prefilled next time and the comment joins the recent list.
pub fn remember_upload_text(source: &str, comment: &str, persist: bool) {
    update(persist, |s| {
        s.last_source = source.trim().to_string();
        crate::changeset_tags::push_recent_comment(&mut s.recent_comments, comment);
    });
}

pub fn snapshot() -> AppSettings {
    APP_SETTINGS.snapshot("settings_store")
}

/// API server chosen on the command line (`--api-server`) for this run only. Kept
/// apart from `APP_SETTINGS` on purpose: the store is what gets saved to
/// `settings.json`, so an override living there could leak to disk.
static RUN_OVERRIDE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Override the API server base URL for this run only. Never written to
/// `settings.json`.
pub fn set_run_override(base_url: Option<String>) {
    *RUN_OVERRIDE.lock().unwrap() = base_url;
}

/// The command-line API server override for this run, if any.
pub fn run_override() -> Option<String> {
    RUN_OVERRIDE.lock().unwrap().clone()
}

/// The base URL for `settings` with an optional per-run override applied.
pub fn effective_base_url(settings: &AppSettings, over: Option<&str>) -> String {
    match over {
        Some(url) => url.trim_end_matches('/').to_string(),
        None => settings.api_base_url(),
    }
}

/// Parse the value of `--api-server`: `primary`, `dev`, `ogf` (OpenGeofiction),
/// `ohm` (OpenHistoricalMap), or an `http(s)://` base URL. `None` for anything else.
pub fn parse_api_server_arg(value: &str) -> Option<String> {
    match value {
        "primary" => Some(PRIMARY_API_URL.to_string()),
        "dev" => Some(DEV_API_URL.to_string()),
        "ogf" => Some(OGF_API_URL.to_string()),
        "ohm" => Some(OHM_API_URL.to_string()),
        url if url.starts_with("https://") || url.starts_with("http://") => {
            Some(url.trim_end_matches('/').to_string())
        }
        _ => None,
    }
}

/// The OSM API base URL in effect: the saved settings, unless `--api-server`
/// overrides them for this run.
pub fn api_base_url() -> String {
    effective_base_url(&snapshot(), run_override().as_deref())
}

/// The host part of an API base URL, lowercased, without port or path.
fn url_host(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or("");
    authority
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// Whether `url` is the OSM development server (exact host match, so look-alikes
/// such as `master.apis.dev.openstreetmap.org.evil.example` do not count).
pub fn is_dev_server(url: &str) -> bool {
    url_host(url) == url_host(DEV_API_URL)
}

/// Whether `url` is the production OSM API.
pub fn is_primary_server(url: &str) -> bool {
    url_host(url) == url_host(PRIMARY_API_URL)
}

/// Whether `url` is OpenGeofiction's API (exact host match, `www.` too, which
/// the site also answers on).
pub fn is_ogf_server(url: &str) -> bool {
    let host = url_host(url);
    host == url_host(OGF_API_URL) || host.strip_prefix("www.") == Some(&url_host(OGF_API_URL))
}

/// Whether `url` is OpenHistoricalMap's API (exact host match, with or
/// without the `www.` it is served on).
pub fn is_ohm_server(url: &str) -> bool {
    let host = url_host(url);
    host == url_host(OHM_API_URL)
        || Some(host.as_str()) == url_host(OHM_API_URL).strip_prefix("www.")
}

/// The name for a layer of data downloaded from the API at `url`: says whose
/// data it is, so OpenHistoricalMap or OpenGeofiction data is not taken for
/// OpenStreetMap's.
pub fn download_layer_name(url: &str) -> &'static str {
    if is_ohm_server(url) {
        "OHM data"
    } else if is_ogf_server(url) {
        "OGF data"
    } else {
        "OSM data"
    }
}

/// The host to show in the status bar and window title when the active server is
/// not the production one; `None` for the production server.
pub fn non_primary_host_label(url: &str) -> Option<String> {
    (!is_primary_server(url)).then(|| url_host(url))
}

pub fn load_from(path: &Path) -> AppSettings {
    persist::load_json(path, "settings_store")
}

/// Owner-only: the file holds API tokens in plain text.
pub fn save_to(path: &Path, settings: &AppSettings) -> std::io::Result<()> {
    persist::save_json(path, settings, WriteOpts::new().restrict_permissions())
}

/// Default on-disk location: `<config_dir>/osm-gpui/settings.json`. `None`
/// where the persistence policy forbids touching real state (see
/// `persist::Policy`; the default, so tests never reach the real file).
pub fn default_path() -> Option<PathBuf> {
    persist::config_file("settings.json")
}

/// Load from the default path. Defaults if unavailable.
pub fn load() -> AppSettings {
    match default_path() {
        Some(p) => load_from(&p),
        None => AppSettings::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join("osm-gpui-settings-tests")
            .join(format!("{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn default_save_entry_points_never_reach_the_real_file() {
        // The precondition is checked before anything is saved.
        assert_eq!(default_path(), None);
        let real = dirs::config_dir().map(|d| d.join("osm-gpui").join("settings.json"));
        if let Some(real) = &real {
            assert!(!persist::write_permitted(real));
        }
        let before = real
            .as_ref()
            .and_then(|p| fs::metadata(p).ok()?.modified().ok());
        init_store(AppSettings::default());
        // Every setter is a wrapper over `update`, so this covers them all.
        update(true, |s| s.welcome_dismissed = true);
        let after = real
            .as_ref()
            .and_then(|p| fs::metadata(p).ok()?.modified().ok());
        assert_eq!(before, after);
    }

    fn local_store() -> JsonStore<AppSettings> {
        let store = JsonStore::new();
        store.init(AppSettings::default());
        store
    }

    #[test]
    fn update_persists_only_when_asked() {
        let dir = tmp_dir("update-persist");
        let path = dir.join("settings.json");
        let store = local_store();

        update_in(&store, Some(&path), false, |s| s.last_source = "a".into()).unwrap();
        assert!(!path.exists());
        assert_eq!(store.snapshot("t").last_source, "a");

        update_in(&store, Some(&path), true, |s| {
            s.street_imagery_notice_shown = true
        })
        .unwrap();
        let on_disk = load_from(&path);
        assert!(on_disk.street_imagery_notice_shown);
        // The earlier in-memory-only change rode along with the next write.
        assert_eq!(on_disk.last_source, "a");
    }

    #[test]
    fn concurrent_persisting_updates_leave_the_latest_state_on_disk() {
        let dir = tmp_dir("update-concurrent");
        let path = dir.join("settings.json");
        let store = local_store();
        let threads = 16;
        std::thread::scope(|scope| {
            for t in 0..threads {
                let (store, path) = (&store, &path);
                scope.spawn(move || {
                    for i in 0..25 {
                        update_in(store, Some(path), true, |s| match t % 4 {
                            0 => s.last_source = format!("source {t}-{i}"),
                            1 => s.cache_budget_mb = (t * 1000 + i) as u64,
                            2 => s.recent_comments.push(format!("comment {t}-{i}")),
                            _ => s.custom_api_url = format!("https://x.example/{t}/{i}"),
                        })
                        .unwrap();
                    }
                });
            }
        });
        assert_eq!(load_from(&path), store.snapshot("t"));
    }

    #[test]
    fn update_before_init_does_nothing() {
        let dir = tmp_dir("update-uninit");
        let path = dir.join("settings.json");
        let store = JsonStore::new();
        assert!(update_in(&store, Some(&path), true, |s| s.autosave = false).is_none());
        assert!(!path.exists());
    }

    #[test]
    fn update_keeps_fields_written_elsewhere_after_a_stale_snapshot() {
        let dir = tmp_dir("update-stale");
        let path = dir.join("settings.json");
        let store = local_store();

        // A window opened earlier and holds this copy.
        let stale = store.snapshot("t");
        assert_eq!(stale.side_panel_width, None);

        update_in(&store, Some(&path), true, |s| {
            s.side_panel_width = Some(321.0);
            s.recent_presets = vec!["building".into()];
        })
        .unwrap();

        // The window now changes just the theme.
        let after = update_in(&store, Some(&path), true, |s| {
            s.theme = ThemePreference::Dark;
        })
        .unwrap();
        assert_eq!(after.theme, ThemePreference::Dark);
        assert_eq!(after.side_panel_width, Some(321.0));
        assert_eq!(after.recent_presets, vec!["building".to_string()]);
        let on_disk = load_from(&path);
        assert_eq!(on_disk, after);
    }

    #[cfg(unix)]
    #[test]
    fn settings_file_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tmp_dir("owner-only");
        let path = dir.join("settings.json");
        save_to(&path, &AppSettings::default()).unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn file_missing_a_field_keeps_the_others() {
        let dir = tmp_dir("missing-field");
        let path = dir.join("settings.json");
        fs::write(
            &path,
            br#"{"custom_api_url":"https://x.example","side_panel_width":300.0,"theme":"Dark","cache_budget_mb":42,"autosave":false}"#,
        )
        .unwrap();
        let loaded = load_from(&path);
        assert_eq!(loaded.api_server, ApiServerChoice::Primary);
        assert_eq!(loaded.custom_api_url, "https://x.example");
        assert_eq!(loaded.side_panel_width, Some(300.0));
        assert_eq!(loaded.theme, ThemePreference::Dark);
        assert_eq!(loaded.cache_budget_mb, 42);
        assert!(!loaded.autosave);
        assert!(!dir.join("settings.json.bak").exists());
    }

    #[test]
    fn unknown_enum_value_falls_back_for_that_field_only() {
        let dir = tmp_dir("unknown-enum");
        let path = dir.join("settings.json");
        fs::write(
            &path,
            br#"{"api_server":"Staging","custom_api_url":"https://x.example","theme":"Sepia","text_size_preset":"Huge","side_panel_width":300.0,"gps_trace_style":{"color_by":"Rainbow","width":"Medium","show_private":false}}"#,
        )
        .unwrap();
        let loaded = load_from(&path);
        assert_eq!(loaded.api_server, ApiServerChoice::Primary);
        assert_eq!(loaded.theme, ThemePreference::System);
        assert_eq!(loaded.text_size_preset, TextSizePreset::Medium);
        assert_eq!(loaded.custom_api_url, "https://x.example");
        assert_eq!(loaded.side_panel_width, Some(300.0));
        assert_eq!(
            loaded.gps_trace_style.color_by,
            crate::trace_style::ColorBy::default()
        );
        assert!(!loaded.gps_trace_style.show_private);
        assert_eq!(
            loaded.gps_trace_style.width,
            crate::trace_style::LineWidth::Medium
        );
        assert!(!dir.join("settings.json.bak").exists());
    }

    #[test]
    fn unparseable_file_is_kept_as_bak() {
        let dir = tmp_dir("unparseable-bak");
        let path = dir.join("settings.json");
        fs::write(&path, br#"{"side_panel_width": "wide"}"#).unwrap();
        assert_eq!(load_from(&path), AppSettings::default());
        assert_eq!(
            fs::read(dir.join("settings.json.bak")).unwrap(),
            br#"{"side_panel_width": "wide"}"#
        );
    }

    #[test]
    fn run_override_wins_over_the_saved_choice_the_window_edits() {
        let dev_saved = AppSettings {
            api_server: ApiServerChoice::Dev,
            ..AppSettings::default()
        };
        let primary_saved = AppSettings::default();
        // Switching the saved picker never moves a session that has an override.
        for saved in [&dev_saved, &primary_saved] {
            assert_eq!(
                effective_base_url(saved, Some(DEV_API_URL)),
                DEV_API_URL.to_string()
            );
        }
        assert_eq!(effective_base_url(&dev_saved, None), DEV_API_URL);
        assert_eq!(effective_base_url(&primary_saved, None), PRIMARY_API_URL);
    }

    #[test]
    fn round_trip() {
        let dir = tmp_dir("round-trip");
        let path = dir.join("settings.json");
        let settings = AppSettings {
            api_server: ApiServerChoice::Custom,
            custom_api_url: "https://example.com".into(),
            client_ids: HashMap::new(),
            text_size_preset: TextSizePreset::Large,
            cache_budget_mb: 500,
            keybindings: HashMap::new(),
            side_panel_width: Some(340.0),
            language: Some("en".into()),
            recent_presets: vec!["building".into(), "natural/tree".into()],
            preset_usage: vec![crate::preset_recents::PresetUsage {
                id: "building".into(),
                count: 6.5,
                last_used: 1_800_000_000,
            }],
            theme: ThemePreference::Dark,
            autosave: false,
            welcome_dismissed: true,
            invert_scroll_zoom: true,
            show_labels: false,
            show_poi_icons: false,
            show_street_names: false,
            show_area_labels: false,
            show_lanes_on_map: true,
            show_lidar_points: true,
            lanes_asphalt_opacity: 0.4,
            left_hand_traffic: true,
            last_source: "survey; GPS".into(),
            recent_comments: vec!["Add a cafe".into(), "Fix \"quotes\" #tag".into()],
            suggest_from_taginfo: false,
            place_search_url: "https://example.org/search".into(),
            auto_fetch_data: true,
            simplify_tolerance_m: 7.5,
            map_styles: vec!["/s/a.mapcss".into()],
            active_map_style: Some("/s/a.mapcss".into()),
            last_map_view: Some(MapView {
                lat: 51.5,
                lon: -0.12,
                zoom: 14.25,
            }),
            window_bounds: Some(WindowRect {
                x: 10.0,
                y: 20.0,
                width: 900.0,
                height: 700.0,
            }),
            gps_trace_style: crate::trace_style::TraceStyle {
                color_by: crate::trace_style::ColorBy::Speed,
                ..Default::default()
            },
            street_imagery_notice_shown: true,
            check_for_updates: false,
            remote_control: true,
            remote_control_allowed: vec!["load_api".to_string(), "import_url".to_string()],
            feature_filters: crate::feature_filters::FilterSettings {
                hidden: vec!["buildings".into()],
                custom: vec![crate::feature_filters::CustomFilterDef {
                    name: "Aisles".into(),
                    selector: "way[service=parking_aisle]".into(),
                }],
                removed: vec!["indoor".into()],
                overrides: [("rail".to_string(), "way[railway=rail]".to_string())]
                    .into_iter()
                    .collect(),
                dates_enabled: true,
                date_from: "1850".into(),
                date_to: "1900-06".into(),
            },
        };
        save_to(&path, &settings).unwrap();
        let loaded = load_from(&path);
        assert_eq!(loaded, settings);
        assert_eq!(loaded.simplify_tolerance(), 7.5);
    }

    #[test]
    fn simplify_tolerance_defaults_when_missing_and_validates() {
        // A file written before the field existed.
        let old: AppSettings =
            serde_json::from_str(r#"{"api_server":"Primary","custom_api_url":""}"#).unwrap();
        assert_eq!(old.simplify_tolerance(), 3.0);
        assert_eq!(AppSettings::default().simplify_tolerance(), 3.0);
        for bad in [0.0, 0.05, -2.0, 100.5, 1e9, f64::NAN, f64::INFINITY] {
            let s = AppSettings {
                simplify_tolerance_m: bad,
                ..AppSettings::default()
            };
            assert_eq!(s.simplify_tolerance(), 3.0, "{bad} falls back");
            assert_eq!(valid_simplify_tolerance(bad), None);
        }
        for good in [0.1, 3.0, 100.0] {
            assert_eq!(valid_simplify_tolerance(good), Some(good));
        }
        assert_eq!(parse_simplify_tolerance(" 2,5 "), Some(2.5));
        assert_eq!(parse_simplify_tolerance("12"), Some(12.0));
        for bad in ["", "abc", "0", "0.01", "101", "-1", "NaN", "inf"] {
            assert_eq!(parse_simplify_tolerance(bad), None, "{bad:?}");
        }
        // An out-of-range value in the file is read back as the default.
        let bad_file: AppSettings = serde_json::from_str(
            r#"{"api_server":"Primary","custom_api_url":"","simplify_tolerance_m":5000}"#,
        )
        .unwrap();
        assert_eq!(bad_file.simplify_tolerance(), 3.0);
    }

    #[test]
    fn run_override_changes_the_url_but_not_the_settings() {
        let saved = AppSettings::default();
        assert_eq!(effective_base_url(&saved, None), PRIMARY_API_URL);
        assert_eq!(effective_base_url(&saved, Some(DEV_API_URL)), DEV_API_URL);
        assert_eq!(
            effective_base_url(&saved, Some("http://127.0.0.1:9/")),
            "http://127.0.0.1:9"
        );
        // The settings value itself (what gets written to disk) is untouched.
        assert_eq!(saved.api_server, ApiServerChoice::Primary);
        let json = serde_json::to_string(&saved).unwrap();
        assert!(json.contains("\"Primary\"") && !json.contains("Dev"));
    }

    #[test]
    fn api_server_argument_values() {
        assert_eq!(parse_api_server_arg("dev").as_deref(), Some(DEV_API_URL));
        assert_eq!(
            parse_api_server_arg("primary").as_deref(),
            Some(PRIMARY_API_URL)
        );
        assert_eq!(
            parse_api_server_arg("https://example.com/").as_deref(),
            Some("https://example.com")
        );
        assert_eq!(parse_api_server_arg("ogf").as_deref(), Some(OGF_API_URL));
        assert_eq!(parse_api_server_arg("ohm").as_deref(), Some(OHM_API_URL));
        assert_eq!(parse_api_server_arg("prod"), None);
        assert_eq!(parse_api_server_arg(""), None);
        assert_eq!(parse_api_server_arg("ftp://x"), None);
    }

    #[test]
    fn dev_server_match_is_exact_on_the_host() {
        assert!(is_dev_server("https://master.apis.dev.openstreetmap.org"));
        assert!(is_dev_server("https://master.apis.dev.openstreetmap.org/"));
        assert!(is_dev_server(
            "https://MASTER.apis.dev.openstreetmap.org:443/api"
        ));
        assert!(!is_dev_server("https://api.openstreetmap.org"));
        assert!(!is_dev_server(
            "https://master.apis.dev.openstreetmap.org.evil.example"
        ));
        assert!(!is_dev_server(
            "https://evil.example/master.apis.dev.openstreetmap.org"
        ));
        assert!(!is_dev_server(
            "https://master.apis.dev.openstreetmap.org@evil.example"
        ));
        assert!(!is_dev_server("https://xmaster.apis.dev.openstreetmap.org"));
    }

    #[test]
    fn ogf_server_match_is_exact_on_the_host() {
        assert!(is_ogf_server(OGF_API_URL));
        assert!(is_ogf_server("https://opengeofiction.net/api/0.6"));
        assert!(is_ogf_server("https://www.opengeofiction.net/"));
        assert!(!is_ogf_server(PRIMARY_API_URL));
        assert!(!is_ogf_server("https://wiki.opengeofiction.net"));
        assert!(!is_ogf_server("https://opengeofiction.net.evil.example"));
        assert!(!is_ogf_server("https://evil.example/opengeofiction.net"));
        assert!(!is_ogf_server("https://opengeofiction.net@evil.example"));
        let ogf = AppSettings {
            api_server: ApiServerChoice::OpenGeofiction,
            ..AppSettings::default()
        };
        assert_eq!(ogf.api_base_url(), OGF_API_URL);
    }

    #[test]
    fn ohm_server_match_is_exact_on_the_host() {
        assert!(is_ohm_server(OHM_API_URL));
        assert!(is_ohm_server("https://www.openhistoricalmap.org/api/0.6"));
        assert!(is_ohm_server("https://openhistoricalmap.org/"));
        assert!(!is_ohm_server(PRIMARY_API_URL));
        assert!(!is_ohm_server(OGF_API_URL));
        assert!(!is_ohm_server("https://wiki.openhistoricalmap.org"));
        assert!(!is_ohm_server(
            "https://www.openhistoricalmap.org.evil.example"
        ));
        assert!(!is_ohm_server(
            "https://evil.example/www.openhistoricalmap.org"
        ));
        assert!(!is_ohm_server(
            "https://www.openhistoricalmap.org@evil.example"
        ));
        let ohm = AppSettings {
            api_server: ApiServerChoice::OpenHistoricalMap,
            ..AppSettings::default()
        };
        assert_eq!(ohm.api_base_url(), OHM_API_URL);
    }

    #[test]
    fn host_label_only_for_non_primary_servers() {
        assert_eq!(non_primary_host_label(PRIMARY_API_URL), None);
        assert_eq!(
            non_primary_host_label(DEV_API_URL).as_deref(),
            Some("master.apis.dev.openstreetmap.org")
        );
    }

    #[test]
    fn missing_file_is_default() {
        let dir = tmp_dir("missing");
        let path = dir.join("settings.json");
        let loaded = load_from(&path);
        assert_eq!(loaded, AppSettings::default());
    }

    #[test]
    fn missing_text_size_preset_defaults_to_medium() {
        let dir = tmp_dir("legacy-no-text-size");
        let path = dir.join("settings.json");
        fs::write(&path, br#"{"api_server":"Primary","custom_api_url":""}"#).unwrap();
        let loaded = load_from(&path);
        assert_eq!(loaded.text_size_preset, TextSizePreset::Medium);
    }

    #[test]
    fn missing_language_defaults_to_system() {
        let dir = tmp_dir("legacy-no-language");
        let path = dir.join("settings.json");
        fs::write(&path, br#"{"api_server":"Primary","custom_api_url":""}"#).unwrap();
        assert_eq!(load_from(&path).language, None);
    }

    #[test]
    fn corrupt_file_is_default() {
        let dir = tmp_dir("corrupt");
        let path = dir.join("settings.json");
        fs::write(&path, b"not valid json {{").unwrap();
        let loaded = load_from(&path);
        assert_eq!(loaded, AppSettings::default());
    }

    #[test]
    fn base_url_matches_choice() {
        assert_eq!(
            AppSettings {
                api_server: ApiServerChoice::Primary,
                ..Default::default()
            }
            .api_base_url(),
            PRIMARY_API_URL
        );
        assert_eq!(
            AppSettings {
                api_server: ApiServerChoice::Dev,
                ..Default::default()
            }
            .api_base_url(),
            DEV_API_URL
        );
        assert_eq!(
            AppSettings {
                api_server: ApiServerChoice::Custom,
                custom_api_url: "https://custom.example.com/".into(),
                ..Default::default()
            }
            .api_base_url(),
            "https://custom.example.com"
        );
    }

    #[test]
    fn missing_cache_budget_field_defaults_to_500() {
        let dir = tmp_dir("missing-budget");
        let path = dir.join("settings.json");
        // Simulate a settings.json written before cache_budget_mb existed.
        fs::write(
            &path,
            br#"{"api_server":"Primary","custom_api_url":"","client_ids":{}}"#,
        )
        .unwrap();
        let loaded = load_from(&path);
        assert_eq!(loaded.cache_budget_mb, 500);
    }

    #[test]
    fn cache_budget_round_trips() {
        let dir = tmp_dir("cache-budget-round-trip");
        let path = dir.join("settings.json");
        let settings = AppSettings {
            cache_budget_mb: 250,
            ..Default::default()
        };
        save_to(&path, &settings).unwrap();
        let loaded = load_from(&path);
        assert_eq!(loaded.cache_budget_mb, 250);
    }

    #[test]
    fn round_trip_with_keybindings() {
        let dir = tmp_dir("round-trip-keybindings");
        let path = dir.join("settings.json");
        let mut keybindings = HashMap::new();
        keybindings.insert("undo".to_string(), "cmd-alt-z".to_string());
        let settings = AppSettings {
            api_server: ApiServerChoice::Primary,
            custom_api_url: String::new(),
            client_ids: HashMap::new(),
            text_size_preset: TextSizePreset::default(),
            cache_budget_mb: default_cache_budget_mb(),
            keybindings,
            side_panel_width: None,
            language: None,
            recent_presets: Vec::new(),
            preset_usage: Vec::new(),
            theme: ThemePreference::default(),
            autosave: true,
            welcome_dismissed: false,
            invert_scroll_zoom: false,
            show_labels: true,
            show_poi_icons: true,
            show_street_names: true,
            show_area_labels: true,
            show_lanes_on_map: false,
            show_lidar_points: false,
            lanes_asphalt_opacity: 1.0,
            left_hand_traffic: false,
            last_source: String::new(),
            recent_comments: Vec::new(),
            suggest_from_taginfo: true,
            place_search_url: crate::geocode::DEFAULT_URL.to_string(),
            auto_fetch_data: false,
            simplify_tolerance_m: 3.0,
            map_styles: Vec::new(),
            active_map_style: None,
            last_map_view: None,
            window_bounds: None,
            gps_trace_style: Default::default(),
            street_imagery_notice_shown: false,
            check_for_updates: true,
            remote_control: false,
            remote_control_allowed: Vec::new(),
            feature_filters: Default::default(),
        };
        save_to(&path, &settings).unwrap();
        let loaded = load_from(&path);
        assert_eq!(loaded, settings);
    }

    #[test]
    fn map_view_is_absent_in_older_files_and_validated() {
        let old: AppSettings =
            serde_json::from_str(r#"{"api_server":"Primary","custom_api_url":""}"#).unwrap();
        assert_eq!(old.last_map_view, None);
        let good = MapView {
            lat: 10.0,
            lon: 20.0,
            zoom: 12.5,
        };
        assert_eq!(good.validated(), Some(good));
        for bad in [
            MapView {
                lat: f64::NAN,
                ..good
            },
            MapView { lat: 90.0, ..good },
            MapView { lon: 181.0, ..good },
            MapView { zoom: -1.0, ..good },
            MapView {
                zoom: f64::INFINITY,
                ..good
            },
        ] {
            assert_eq!(bad.validated(), None);
        }
    }

    #[test]
    fn window_rect_validation() {
        let screen = [(0.0, 0.0, 1920.0, 1080.0)];
        let good = WindowRect {
            x: 100.0,
            y: 100.0,
            width: 1200.0,
            height: 800.0,
        };
        assert_eq!(good.validated(&screen), Some(good));
        assert_eq!(good.validated(&[]), Some(good));
        for bad in [
            WindowRect {
                x: f32::NAN,
                ..good
            },
            WindowRect {
                width: f32::INFINITY,
                ..good
            },
            WindowRect {
                width: 100.0,
                ..good
            },
            WindowRect {
                height: 50.0,
                ..good
            },
            WindowRect {
                width: 1.0e6,
                ..good
            },
            // Last seen on a monitor that is no longer connected.
            WindowRect { x: 3000.0, ..good },
            WindowRect { y: -2000.0, ..good },
            // Only a sliver still on screen.
            WindowRect { x: 1900.0, ..good },
        ] {
            assert_eq!(bad.validated(&screen), None, "{bad:?}");
        }
        // Partly off-screen but still grabbable.
        let partly = WindowRect { x: -600.0, ..good };
        assert_eq!(partly.validated(&screen), Some(partly));
        // On a second display.
        let two = [(0.0, 0.0, 1920.0, 1080.0), (1920.0, 0.0, 1920.0, 1080.0)];
        let right = WindowRect { x: 2200.0, ..good };
        assert_eq!(right.validated(&two), Some(right));
    }

    #[test]
    fn window_rect_round_trips_and_is_absent_in_older_files() {
        let old: AppSettings =
            serde_json::from_str(r#"{"api_server":"Primary","custom_api_url":""}"#).unwrap();
        assert_eq!(old.window_bounds, None);
        let dir = tmp_dir("window-rect");
        let path = dir.join("settings.json");
        let settings = AppSettings {
            window_bounds: Some(WindowRect {
                x: -5.5,
                y: 30.0,
                width: 1000.0,
                height: 640.0,
            }),
            ..Default::default()
        };
        save_to(&path, &settings).unwrap();
        assert_eq!(load_from(&path).window_bounds, settings.window_bounds);
    }

    #[test]
    fn map_view_round_trips_through_the_file() {
        let dir = tmp_dir("map-view");
        let path = dir.join("settings.json");
        let settings = AppSettings {
            last_map_view: Some(MapView {
                lat: -33.86,
                lon: 151.2,
                zoom: 9.0,
            }),
            ..Default::default()
        };
        save_to(&path, &settings).unwrap();
        assert_eq!(load_from(&path).last_map_view, settings.last_map_view);
    }

    #[test]
    fn taginfo_suggestions_are_on_by_default_and_for_older_settings_files() {
        assert!(AppSettings::default().suggest_from_taginfo);
        let dir = tmp_dir("legacy-no-taginfo");
        let path = dir.join("settings.json");
        fs::write(&path, br#"{"api_server":"Primary","custom_api_url":""}"#).unwrap();
        assert!(load_from(&path).suggest_from_taginfo);
    }

    #[test]
    fn a_file_with_the_retired_place_search_switch_still_loads() {
        let dir = tmp_dir("legacy-place-search-switch");
        let path = dir.join("settings.json");
        fs::write(
            &path,
            br#"{"api_server":"Primary","place_search":false,"place_search_url":"https://geo.example.org/search","cache_budget_mb":250}"#,
        )
        .unwrap();
        let loaded = load_from(&path);
        assert_eq!(loaded.place_search_url, "https://geo.example.org/search");
        assert_eq!(loaded.cache_budget_mb, 250);
    }

    #[test]
    fn missing_changeset_memory_means_no_source_and_no_recent_comments() {
        let dir = tmp_dir("legacy-no-changeset-memory");
        let path = dir.join("settings.json");
        fs::write(&path, br#"{"api_server":"Primary","custom_api_url":""}"#).unwrap();
        let loaded = load_from(&path);
        assert_eq!(loaded.last_source, "");
        assert!(loaded.recent_comments.is_empty());
        assert_eq!(AppSettings::default().last_source, "");
    }

    #[test]
    fn missing_invert_scroll_zoom_means_not_inverted() {
        let dir = tmp_dir("legacy-no-invert-scroll");
        let path = dir.join("settings.json");
        fs::write(&path, br#"{"api_server":"Primary","custom_api_url":""}"#).unwrap();
        assert!(!load_from(&path).invert_scroll_zoom);
    }

    #[test]
    fn the_asphalt_opacity_is_opaque_when_missing_and_always_in_range() {
        let dir = tmp_dir("legacy-no-asphalt-opacity");
        let path = dir.join("settings.json");
        fs::write(&path, br#"{"api_server":"Primary","custom_api_url":""}"#).unwrap();
        assert_eq!(load_from(&path).lanes_asphalt_opacity(), 1.0);
        let with = |v: f32| AppSettings {
            lanes_asphalt_opacity: v,
            ..AppSettings::default()
        };
        assert_eq!(with(0.5).lanes_asphalt_opacity(), 0.5);
        assert_eq!(with(0.0).lanes_asphalt_opacity(), MIN_LANES_ASPHALT_OPACITY);
        assert_eq!(with(7.0).lanes_asphalt_opacity(), 1.0);
        assert_eq!(with(f32::NAN).lanes_asphalt_opacity(), 1.0);
    }

    #[test]
    fn missing_label_toggles_mean_everything_shows() {
        let dir = tmp_dir("legacy-no-label-toggles");
        let path = dir.join("settings.json");
        fs::write(&path, br#"{"api_server":"Primary","custom_api_url":""}"#).unwrap();
        let loaded = load_from(&path);
        assert!(loaded.show_labels && loaded.show_poi_icons);
        assert!(loaded.show_street_names && loaded.show_area_labels);
        assert_eq!(
            loaded.label_visibility(),
            crate::layers::labels::LabelVisibility::default()
        );
    }

    #[test]
    fn missing_welcome_dismissed_means_show_the_card() {
        let dir = tmp_dir("legacy-no-welcome");
        let path = dir.join("settings.json");
        fs::write(&path, br#"{"api_server":"Primary","custom_api_url":""}"#).unwrap();
        assert!(!load_from(&path).welcome_dismissed);
    }

    #[test]
    fn missing_theme_defaults_to_system() {
        let dir = tmp_dir("legacy-no-theme");
        let path = dir.join("settings.json");
        fs::write(&path, br#"{"api_server":"Primary","custom_api_url":""}"#).unwrap();
        assert_eq!(load_from(&path).theme, ThemePreference::System);
    }

    #[test]
    fn older_settings_files_use_the_built_in_map_style() {
        let dir = tmp_dir("legacy-no-map-style");
        let path = dir.join("settings.json");
        fs::write(&path, br#"{"api_server":"Primary","custom_api_url":""}"#).unwrap();
        let loaded = load_from(&path);
        assert!(loaded.map_styles.is_empty());
        assert_eq!(loaded.active_map_style, None);
    }

    #[test]
    fn map_style_choice_round_trips() {
        let dir = tmp_dir("map-style-round-trip");
        let path = dir.join("settings.json");
        let settings = AppSettings {
            map_styles: vec!["/a/b.mapcss".into(), "https://x.example/c.mapcss".into()],
            active_map_style: Some("/a/b.mapcss".into()),
            ..AppSettings::default()
        };
        save_to(&path, &settings).unwrap();
        assert_eq!(load_from(&path), settings);
    }

    #[test]
    fn built_in_map_style_choice_round_trips_beside_user_styles() {
        let dir = tmp_dir("built-in-map-style");
        let path = dir.join("settings.json");
        let settings = AppSettings {
            map_styles: vec!["/a/b.mapcss".into()],
            active_map_style: crate::style::custom::built_in_location("wireframe"),
            ..AppSettings::default()
        };
        save_to(&path, &settings).unwrap();
        let loaded = load_from(&path);
        assert_eq!(loaded, settings);
        assert_eq!(
            loaded.active_map_style.as_deref(),
            Some("builtin:wireframe")
        );
        assert_eq!(loaded.map_styles, vec!["/a/b.mapcss".to_string()]);
        assert!(crate::style::custom::built_in_for("builtin:wireframe").is_some());
    }

    #[test]
    fn autosave_is_on_by_default_and_for_older_settings_files() {
        assert!(AppSettings::default().autosave);
        let dir = tmp_dir("legacy-no-autosave");
        let path = dir.join("settings.json");
        fs::write(&path, br#"{"api_server":"Primary","custom_api_url":""}"#).unwrap();
        assert!(load_from(&path).autosave);
    }

    #[test]
    fn turning_autosave_off_is_saved() {
        let dir = tmp_dir("autosave-off");
        let path = dir.join("settings.json");
        let settings = AppSettings {
            autosave: false,
            ..Default::default()
        };
        save_to(&path, &settings).unwrap();
        assert!(!load_from(&path).autosave);
    }

    #[test]
    fn theme_preference_keys_round_trip() {
        for p in ThemePreference::ALL {
            assert_eq!(ThemePreference::from_key(p.as_key()), Some(p));
        }
        assert_eq!(ThemePreference::from_key("sepia"), None);
    }
}
