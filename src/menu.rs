//! Menu bar construction and the free-function menu action handlers.

use gpui::{actions, px, App, Menu, MenuItem, SystemMenuType};

use gpui_component::menu::AppMenuBar;
use gpui_component::{GlobalState, ThemeMode};
use osm_gpui::coordinates::LatLon;
use osm_gpui::custom_imagery_store::{self, CustomImageryEntry};
use osm_gpui::imagery;
use osm_gpui::tr;
use osm_gpui::ui::settings_window::SettingsPage;

use crate::camera_controls as camera;
use crate::gps_traces_ui::DownloadGpsTraces;
use crate::history_actions::ShowObjectHistory;
use crate::notes_ui::{NewNote, RefreshNotes, ToggleNotes};
use crate::pmtiles_ui::AddPmtilesLayer;
use crate::selection_actions;
use crate::{
    with_map_viewer, with_map_viewer_in, AddCustomImagery, AddEsriImagery, AddImageryLayer,
    AddOsmCarto, AddSavedCustomImagery, AddTag, ApplyNsiPreset, ChangeFeatureType, DeleteSelection,
    DeselectAll, DownloadFromOsm, EditMode, Find, GoToPlace, HideApp, HideOtherApps,
    ImageryLoadState, LayerRequest, MinimizeWindow, NewOsmLayer, NextView, OpenOsmFile,
    OpenSettings, PreviousView, Quit, Redo, RevertChangeset, RunSelectionAction, SaveOsmFile,
    SaveOsmFileAs, ScriptSeedCustomImagery, SelectAll, SetMode, ShowAllApps, ShowCommandPalette,
    ToggleDebugOverlay, ToggleDownloadedArea, Undo, UploadSelection, UploadToOsm, Validate, ZoomIn,
    ZoomOut, ZoomToActiveLayer, ZoomToData, ZoomToSelection, ZoomWindow, IMAGERY_INDEX,
};

pub(crate) fn custom_imagery_snapshot() -> Vec<CustomImageryEntry> {
    custom_imagery_store::snapshot()
}

// Handle the File > Open OSM File menu action. Picks a file (async, on the
// foreground executor so it can await the OS file-picker dialog), parses it
// on the background executor, then applies the result directly to the live
// `MapViewer` via `MAP_VIEWER_HANDLE` — mirrors the download flow in
// `MapViewer::request_download`.
pub(crate) fn open_osm_file(_: &OpenOsmFile, cx: &mut App) {
    cx.spawn(async move |cx| {
        let Some(file_path) = rfd::AsyncFileDialog::new()
            .add_filter(
                tr!("menu.open_dialog.map_files").as_ref(),
                &["osm", "xml", "pbf", "bz2", "gz", "gpx", "geojson", "json"],
            )
            .add_filter(
                tr!("menu.open_dialog.osm_files").as_ref(),
                &["osm", "xml", "pbf", "bz2", "gz"],
            )
            .add_filter(tr!("menu.open_dialog.all_files").as_ref(), &["*"])
            .set_title(tr!("menu.open_dialog.title").as_ref())
            .pick_file()
            .await
        else {
            return;
        };

        load_osm_path(file_path.path().to_path_buf(), cx).await;
    })
    .detach();
}

/// Open an `.osm` file given by path (command line, Finder, ...) as a new
/// layer, exactly as File > Open does after the picker; a file that cannot be
/// read or parsed shows a status message instead.
pub(crate) fn open_osm_path(path: std::path::PathBuf, cx: &mut App) {
    cx.spawn(async move |cx| load_osm_path(path, cx).await)
        .detach();
}

/// What a background load of a file produced.
enum Loaded {
    Reference(Result<osm_gpui::reference::ReferenceData, String>),
}

/// Open a file by type: `.gpx` and `.geojson`/`.json` (and `.xml`/other
/// files that start like one) become read-only reference layers, everything
/// else is OSM XML. Parsed on the background executor.
async fn load_osm_path(path: std::path::PathBuf, cx: &mut gpui::AsyncApp) {
    let path_str = path.to_string_lossy().to_string();
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("OSM")
        .to_string();
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(&path_str)
        .to_string();
    cx.update(|cx| {
        with_map_viewer(cx, |v, cx| {
            v.set_status(tr!("status.opening", name = file_name));
            cx.notify();
        });
    });

    // GPX/GeoJSON are recognised by name or first bytes; the OSM containers
    // (`.pbf`, `.bz2`, `.gz`) never are.
    let bg_path = path.clone();
    let reference_format = cx
        .background_executor()
        .spawn(async move {
            if osm_gpui::osm_file::is_osm_container_name(&bg_path) {
                None
            } else {
                osm_gpui::reference::sniff_path(&bg_path)
            }
        })
        .await;

    let Some(format) = reference_format else {
        // OSM data: tracked in the status bar, cancellable, built off the
        // UI thread (see `open_file_ui`).
        crate::open_file_ui::open_osm_data(path, file_name, cx).await;
        return;
    };

    let bg_path = path.clone();
    let result = cx
        .background_executor()
        .spawn(async move {
            Loaded::Reference(
                osm_gpui::reference::load_file(&bg_path, format).map_err(|e| e.to_string()),
            )
        })
        .await;

    cx.update(|cx| {
        with_map_viewer(cx, |v, cx| {
            let failure = match result {
                Loaded::Reference(Ok(data)) => {
                    v.add_reference_dataset(stem, data, cx);
                    return;
                }
                Loaded::Reference(Err(e)) => e,
            };
            v.set_status(tr!(
                "status.open_failed",
                path = path.display(),
                error = failure
            ));
            cx.notify();
        });
    });
}

pub(crate) fn open_settings(_: &OpenSettings, cx: &mut App) {
    open_settings_page(None, cx);
}

/// Open Settings (inside the main window) on `page`, the first when `None`.
/// Deferred, like Upload, so the map window is not checked out by the
/// dispatch that called this.
pub(crate) fn open_settings_page(page: Option<SettingsPage>, cx: &mut App) {
    cx.defer(move |cx| with_map_viewer_in(cx, |v, window, cx| v.open_settings(page, window, cx)));
}

pub(crate) fn download_from_osm(_: &DownloadFromOsm, cx: &mut App) {
    with_map_viewer(cx, |v, cx| v.request_download(cx));
}

pub(crate) fn revert_changeset(action: &RevertChangeset, cx: &mut App) {
    let answer = action.id.clone();
    with_map_viewer(cx, |v, cx| v.request_revert_dialog(answer, cx));
}

// Global fallback for the File > Upload to OSM menu action; the normal path
// is `MapViewer::on_upload_to_osm`, a window-scoped listener. A global
// handler runs while the map window is still checked out for the dispatch, so
// looking it up via `with_map_viewer_in` right here would silently do nothing.
// Deferred like `quit` so the lookup succeeds when no window-scoped listener
// was in the dispatch path (e.g. nothing focused).
pub(crate) fn upload_to_osm(_: &UploadToOsm, cx: &mut App) {
    cx.defer(|cx| with_map_viewer_in(cx, |v, window, cx| v.open_upload_dialog(window, cx)));
}

// Global fallback, deferred; see `upload_to_osm`.
pub(crate) fn upload_selection(_: &UploadSelection, cx: &mut App) {
    cx.defer(|cx| {
        with_map_viewer_in(cx, |v, window, cx| {
            v.open_upload_selection_dialog(window, cx)
        })
    });
}

// Global fallback for Tools > Validate, for the same reason as
// `upload_to_osm`; the normal path is `MapViewer::on_validate`.
pub(crate) fn validate(_: &Validate, cx: &mut App) {
    cx.defer(|cx| with_map_viewer_in(cx, |v, _window, cx| v.show_validation(cx)));
}

// Global fallback for the `Quit` action, registered at app startup.
// `MapViewer::on_quit` is a window-scoped listener installed during the first render, so before
// that GPUI's `App::is_action_available` (queried by macOS menu validation) would grey out Quit
// and Cmd+Q. After the first render `on_quit` handles the dispatch first and this never runs.
// Deferred because global listeners fire while the map window is still checked out (see
// `with_map_viewer_in`).
pub(crate) fn quit(_: &Quit, cx: &mut App) {
    cx.defer(|cx| {
        if crate::has_unsaved_changes(cx) {
            with_map_viewer_in(cx, |v, window, cx| v.show_quit_confirm_dialog(window, cx));
        } else {
            cx.quit();
        }
    });
}

pub(crate) fn add_osm_carto(_: &AddOsmCarto, cx: &mut App) {
    with_map_viewer(cx, |v, cx| {
        v.apply_layer_request(LayerRequest::OsmCarto, cx)
    });
}

/// OpenGeofiction's own maps for the Imagery menu, while it is the server
/// (`api_base_url`); none otherwise. Built in, so they are there offline too
/// and never cut by the index's entry cap. The menu follows a server change
/// through `MapViewer::sync_server_menu`.
fn ogf_imagery_items(api_base_url: &str) -> Vec<MenuItem> {
    if !osm_gpui::settings_store::is_ogf_server(api_base_url) {
        return Vec::new();
    }
    imagery::ogf_entries()
        .into_iter()
        .map(|entry| {
            MenuItem::action(
                entry.name,
                AddImageryLayer {
                    id: entry.id.into(),
                },
            )
        })
        .collect()
}

pub(crate) fn add_imagery_layer(action: &AddImageryLayer, cx: &mut App) {
    let id = action.id.to_string();
    // The index is only ever replaced whole, so poison is recovered.
    let entry = IMAGERY_INDEX
        .get()
        .and_then(|index| {
            index
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .find(|e| e.id == id)
                .cloned()
        })
        // OpenGeofiction's maps are built in, not in the index.
        .or_else(|| imagery::ogf_entries().into_iter().find(|e| e.id == id));
    let Some(entry) = entry else { return };
    with_map_viewer(cx, |v, cx| {
        v.apply_layer_request(
            LayerRequest::Imagery {
                name: entry.name,
                url_template: entry.url_template,
                min_zoom: entry.min_zoom,
                max_zoom: entry.max_zoom,
                attribution: entry.attribution,
                imagery_id: Some(entry.id),
                tile_size: osm_gpui::layers::tile_layer::STANDARD_TILE_SIZE,
            },
            cx,
        );
    });
}

pub(crate) fn toggle_debug_overlay(_: &ToggleDebugOverlay, cx: &mut App) {
    with_map_viewer(cx, |v, cx| v.toggle_debug_overlay(cx));
}

// Global fallback, deferred; see `upload_to_osm`.
pub(crate) fn open_custom_imagery_dialog(_: &AddCustomImagery, cx: &mut App) {
    cx.defer(|cx| with_map_viewer_in(cx, |v, window, cx| v.open_custom_imagery_dialog(window, cx)));
}

// Global fallback, deferred; see `upload_to_osm`.
pub(crate) fn open_pmtiles_dialog(_: &AddPmtilesLayer, cx: &mut App) {
    cx.defer(|cx| with_map_viewer_in(cx, |v, window, cx| v.open_pmtiles_dialog(window, cx)));
}

// Global fallback, deferred; see `upload_to_osm`.
pub(crate) fn add_photo_overlay(_: &crate::photo_overlay_ui::AddPhotoOverlay, cx: &mut App) {
    cx.defer(|cx| with_map_viewer_in(cx, |v, window, cx| v.start_add_photo_overlay(window, cx)));
}

// Global fallback, deferred; see `upload_to_osm`.
pub(crate) fn open_esri_layer_dialog(_: &AddEsriImagery, cx: &mut App) {
    cx.defer(|cx| with_map_viewer_in(cx, |v, window, cx| v.open_esri_layer_dialog(window, cx)));
}

pub(crate) fn add_saved_custom_imagery(action: &AddSavedCustomImagery, cx: &mut App) {
    let entries = custom_imagery_snapshot();
    let Some(entry) = entries.get(action.index).cloned() else {
        eprintln!("add_saved_custom_imagery: stale index {}", action.index);
        return;
    };
    with_map_viewer(cx, |v, cx| {
        v.apply_layer_request(
            LayerRequest::Imagery {
                attribution: entry.attribution_info(),
                name: entry.name,
                url_template: entry.url_template,
                min_zoom: Some(entry.min_zoom),
                max_zoom: Some(entry.max_zoom),
                imagery_id: None,
                tile_size: entry.tile_size,
            },
            cx,
        );
    });
}

/// Re-apply the live `gpui` keymap from current settings and refresh the
/// native menu's shortcut labels, in response to a
/// `SettingsEvent::KeybindingsChanged` from Settings. Menu shortcut labels
/// are baked in at `cx.set_menus` time (they don't update on their own), so
/// this always re-triggers a full `rebuild_menus` too.
pub(crate) fn apply_keybindings_change(cx: &mut App) {
    replace_app_keybindings(&osm_gpui::settings_store::snapshot(), cx);
}

/// `apply_keybindings_change` for `settings`.
fn replace_app_keybindings(settings: &osm_gpui::settings_store::AppSettings, cx: &mut App) {
    let app_bindings = crate::key_bindings_from_settings(settings, cfg!(target_os = "macos"));
    // GPUI's keymap also holds component bindings (input editing, menus,
    // focus traversal, ...). Replace only our actions, keeping the others
    // in their original order. Appending alone would leave old shortcuts live.
    let component_bindings: Vec<_> = cx
        .key_bindings()
        .borrow()
        .bindings()
        .filter(|binding| {
            !app_bindings
                .iter()
                .any(|app| app.action().partial_eq(binding.action()))
        })
        .cloned()
        .collect();
    cx.clear_key_bindings();
    cx.bind_keys(component_bindings.into_iter().chain(app_bindings));
    rebuild_menus_for_live_viewer(cx);
}

/// Scripted runs only (a no-op otherwise): add two sample entries to the
/// custom imagery list (which starts empty in a scripted run) in memory, never
/// to the user's file, and rebuild the menus so Imagery > Custom has something
/// in it.
fn script_seed_custom_imagery(_: &ScriptSeedCustomImagery, cx: &mut App) {
    if !crate::script_harness::script_mode() {
        return;
    }
    for name in ["Sample Imagery A", "Sample Imagery B"] {
        custom_imagery_store::append_in_memory(CustomImageryEntry {
            name: name.into(),
            url_template: "https://tile.example.invalid/{z}/{x}/{y}.png".into(),
            min_zoom: 0,
            max_zoom: 19,
            attribution: None,
            tile_size: osm_gpui::layers::tile_layer::STANDARD_TILE_SIZE,
        });
    }
    rebuild_menus_for_live_viewer(cx);
}

/// The Edit menu entries for the selection actions listed in `slot`.
fn edit_action_items(slot: selection_actions::MenuSlot) -> impl Iterator<Item = MenuItem> {
    selection_actions::in_menu(slot)
        .map(|a| MenuItem::action(a.label(), RunSelectionAction { id: a.id.into() }))
}

/// The Tools menu's selection actions: one named submenu per purpose, then
/// the few actions that stay at the top level.
fn tools_action_items() -> Vec<MenuItem> {
    use selection_actions::{tools_group, ToolsGroup};
    let mut items: Vec<MenuItem> = ToolsGroup::ALL
        .into_iter()
        .map(|group| {
            MenuItem::submenu(Menu {
                name: tr!(group.title_key()),
                items: selection_actions::in_menu(selection_actions::MenuSlot::Tools)
                    .filter(|a| tools_group(a.id) == Some(group))
                    .map(|a| MenuItem::action(a.label(), RunSelectionAction { id: a.id.into() }))
                    .collect(),
                disabled: false,
            })
        })
        .collect();
    items.extend(
        selection_actions::in_menu(selection_actions::MenuSlot::Tools)
            .filter(|a| tools_group(a.id).is_none())
            .map(|a| MenuItem::action(a.label(), RunSelectionAction { id: a.id.into() })),
    );
    items
}

pub(crate) fn rebuild_menus_for_live_viewer(cx: &mut App) {
    // rebuild_menus needs a map center and imagery-load state; pull the
    // live map viewer's if it exists yet, else fall back to the same
    // placeholder used before the map viewer/imagery index are ready (see
    // the startup call to `rebuild_menus` in `main.rs`).
    let (center, state, toggles) = crate::MAP_VIEWER_HANDLE
        .get()
        .and_then(|h| h.upgrade())
        .map(|view| {
            let view = view.read(cx);
            let (center, state) = view.imagery_menu_context();
            (center, state, view.menu_toggles())
        })
        .unwrap_or((
            LatLon::new(40.7128, -74.0060),
            crate::ImageryLoadState::Loading,
            MenuToggles::default(),
        ));
    rebuild_menus(cx, center, state, toggles);
}

/// What the viewer's state decides about the menus: the View menu's
/// checkmarks and whether Upload is enabled. Built by
/// `MapViewer::menu_toggles` and passed down to every rebuild, so the menus
/// never keep a copy of window state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MenuToggles {
    pub(crate) show_downloaded_area: bool,
    pub(crate) show_notes: bool,
    /// View > To-do List.
    pub(crate) show_todo: bool,
    /// The View > Overlay entry that is checked, as an index into
    /// `map_overlay::all()` (`None`: None).
    pub(crate) overlay: Option<usize>,
    /// The View > Show Labels / POI Icons / Street Names / Area Labels checks.
    pub(crate) labels: osm_gpui::layers::labels::LabelVisibility,
    /// The View > Show Lanes on Map check.
    pub(crate) lanes: bool,
    pub(crate) can_upload: bool,
    /// A live session is open (File > Live Session).
    pub(crate) live: bool,
}

impl Default for MenuToggles {
    /// Before any viewer exists: the downloaded-area wash is on by default.
    fn default() -> Self {
        Self {
            show_downloaded_area: true,
            show_notes: false,
            show_todo: false,
            overlay: None,
            labels: Default::default(),
            lanes: false,
            can_upload: false,
            live: false,
        }
    }
}

/// Build and install the menu bar, using the current viewport center to filter
/// the Imagery menu to relevant ELI entries.
///
/// The one definition of the app's menus is [`build_menus`]. On macOS it
/// becomes the native menu bar (`cx.set_menus`); where the in-window bar is
/// shown (see [`in_window_menu_enabled`]) the same menus are also handed to
/// it, so every rebuild (language change, shortcut change, imagery update,
/// checkmark toggle) is reflected there too.
pub(crate) fn rebuild_menus(
    cx: &mut App,
    center: LatLon,
    state: ImageryLoadState,
    toggles: MenuToggles,
) {
    cx.set_menus(build_menus(
        cfg!(target_os = "macos"),
        center,
        state,
        toggles,
    ));
    if in_window_menu_enabled() {
        // `Menu` is not `Clone`, so build the (cheap) list a second time for
        // the bar's owned copy.
        let owned = build_menus(in_window_menu_is_macos_layout(), center, state, toggles)
            .into_iter()
            .map(|menu| fit_owned_menu(menu.owned()))
            .collect();
        sync_in_window_menu(cx, owned);
    }
}

/// Every command of the menus as a command-palette entry, in menu order.
///
/// Walks the same [`build_menus`] tree the menu bar is built from (in its
/// non-macOS layout, which has no app menu of Hide/Services items), so a new
/// menu item shows up in the palette without any second list. Each entry's
/// path is its menu trail ("Edit › Find…"); separators, the palette's own item
/// and the Imagery menu's informational rows are left out.
pub(crate) fn palette_entries(
    cx: &App,
    center: LatLon,
    state: ImageryLoadState,
    toggles: MenuToggles,
) -> Vec<osm_gpui::ui::command_palette::PaletteEntry> {
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    let mut out = Vec::new();
    for menu in build_menus(false, center, state, toggles) {
        let menu = menu.owned();
        collect_palette_entries(&menu.name, menu.items, &keymap, &mut out);
    }
    if !cfg!(debug_assertions) {
        // Not in the release menu bar, but still a palette command.
        use gpui::AsKeystroke as _;
        let action: Box<dyn gpui::Action> = Box::new(ToggleDebugOverlay);
        let shortcut = keymap
            .bindings_for_action(action.as_ref())
            .find_map(|b| b.keystrokes().first().map(|k| k.as_keystroke().clone()))
            .map(|k| gpui::SharedString::from(gpui_component::kbd::Kbd::format(&k)));
        out.push(osm_gpui::ui::command_palette::PaletteEntry {
            path: format!(
                "{} › {}",
                tr!("menu.view.title"),
                tr!("menu.view.toggle_debug_overlay")
            )
            .into(),
            shortcut,
            checked: false,
            disabled: false,
            action,
        });
    }
    out.extend(setting_palette_entries(
        &osm_gpui::settings_store::snapshot(),
    ));
    out
}

/// "Settings › <label>" for each of [`BOOL_SETTINGS`], checked while it is on.
fn setting_palette_entries(
    settings: &osm_gpui::settings_store::AppSettings,
) -> Vec<osm_gpui::ui::command_palette::PaletteEntry> {
    BOOL_SETTINGS
        .iter()
        .map(|s| osm_gpui::ui::command_palette::PaletteEntry {
            path: format!("{} › {}", tr!("settings.window_title"), (s.label)()).into(),
            shortcut: None,
            checked: (s.get)(settings),
            disabled: false,
            action: Box::new(ToggleSetting {
                key: s.key.to_string(),
            }),
        })
        .collect()
}

fn collect_palette_entries(
    trail: &str,
    items: Vec<gpui::OwnedMenuItem>,
    keymap: &gpui::Keymap,
    out: &mut Vec<osm_gpui::ui::command_palette::PaletteEntry>,
) {
    use gpui::AsKeystroke as _;
    for item in items {
        match item {
            gpui::OwnedMenuItem::Action {
                name,
                action,
                checked,
                disabled,
                ..
            } => {
                if action.as_any().is::<ShowCommandPalette>()
                    || action.as_any().is::<NoOpImageryInfo>()
                {
                    continue;
                }
                let shortcut = keymap
                    .bindings_for_action(action.as_ref())
                    .find_map(|b| b.keystrokes().first().map(|k| k.as_keystroke().clone()))
                    .map(|k| gpui::SharedString::from(gpui_component::kbd::Kbd::format(&k)));
                out.push(osm_gpui::ui::command_palette::PaletteEntry {
                    path: format!("{trail} › {name}").into(),
                    shortcut,
                    checked,
                    disabled,
                    action,
                });
            }
            gpui::OwnedMenuItem::Submenu(sub) => {
                collect_palette_entries(&format!("{trail} › {}", sub.name), sub.items, keymap, out);
            }
            _ => {}
        }
    }
}

/// Most entries (separators and submenu rows included) a menu of the
/// in-window bar may have for its submenus to work.
///
/// gpui-component's popup menu makes a parent scrollable once it has more than 20 entries
/// (`PopupMenu::with_menu_items`), and a scrollable parent clips its submenus away (see
/// `PopupMenuItem::Submenu`). A long menu is therefore kept under the limit by moving its
/// longest run of plain items into a submenu, which becomes the scrollable leaf.
pub(crate) const IN_WINDOW_MENU_MAX_ITEMS: usize = 20;

/// [`fit_owned_items`] for a top-level menu. The Imagery menu's long list gets
/// a name of its own; anything else that overflows goes under "More".
fn fit_owned_menu(mut menu: gpui::OwnedMenu) -> gpui::OwnedMenu {
    let label = if menu.name.as_str() == tr!("menu.imagery.title").as_str() {
        tr!("menu.imagery.available").to_string()
    } else {
        tr!("menu.more").to_string()
    };
    menu.items = fit_owned_items(menu.items, IN_WINDOW_MENU_MAX_ITEMS, &label);
    menu
}

/// Make `items` work as a menu of the in-window bar: at most `limit` entries,
/// by moving the longest run of consecutive action items into a submenu named
/// `label` (further groups are named "More") until it fits. Submenus are fitted the same way.
/// A menu that still scrolls has its submenus flattened, since a scrolling menu cannot open
/// them.
fn fit_owned_items(
    items: Vec<gpui::OwnedMenuItem>,
    limit: usize,
    label: &str,
) -> Vec<gpui::OwnedMenuItem> {
    let mut items: Vec<gpui::OwnedMenuItem> = items
        .into_iter()
        .map(|item| match item {
            gpui::OwnedMenuItem::Submenu(mut sub) => {
                sub.items = fit_owned_items(sub.items, limit, &tr!("menu.more"));
                if sub.items.len() > limit {
                    sub.items = flatten_owned_items(sub.items);
                }
                gpui::OwnedMenuItem::Submenu(sub)
            }
            other => other,
        })
        .collect();
    let mut name = label.to_string();
    while items.len() > limit {
        let Some((start, len)) = longest_action_run(&items) else {
            return flatten_owned_items(items);
        };
        let run: Vec<_> = items.drain(start..start + len).collect();
        items.insert(
            start,
            gpui::OwnedMenuItem::Submenu(gpui::OwnedMenu {
                name: name.clone().into(),
                items: run,
                disabled: false,
            }),
        );
        name = tr!("menu.more").to_string();
    }
    items
}

/// Start and length of the longest run of two or more consecutive action
/// items (the first such run when there is a tie).
fn longest_action_run(items: &[gpui::OwnedMenuItem]) -> Option<(usize, usize)> {
    let mut best: Option<(usize, usize)> = None;
    let mut start = 0;
    while start < items.len() {
        let len = items[start..]
            .iter()
            .take_while(|i| matches!(i, gpui::OwnedMenuItem::Action { .. }))
            .count();
        if len >= 2 && best.is_none_or(|(_, b)| len > b) {
            best = Some((start, len));
        }
        start += len.max(1);
    }
    best
}

/// Replace every submenu in `items` by a disabled header line followed by its
/// own (recursively flattened) items. Order is kept, no action is dropped, and
/// a submenu with nothing in it is omitted altogether.
fn flatten_owned_items(items: Vec<gpui::OwnedMenuItem>) -> Vec<gpui::OwnedMenuItem> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        match item {
            gpui::OwnedMenuItem::Submenu(sub) => {
                let inner = flatten_owned_items(sub.items);
                if inner.is_empty() {
                    continue;
                }
                out.push(gpui::OwnedMenuItem::Action {
                    name: sub.name.to_string(),
                    action: Box::new(NoOpImageryInfo),
                    os_action: None,
                    checked: false,
                    disabled: true,
                });
                out.extend(inner);
            }
            other => out.push(other),
        }
    }
    out
}

/// Name of the environment variable that forces the in-window menu bar on
/// macOS, where the native menu bar is normally the only one. Set it to `1`
/// to draw the in-window bar in addition to the native menu (for testing the
/// Windows/Linux bar without a Windows/Linux machine).
pub(crate) const IN_WINDOW_MENU_ENV: &str = "OSM_GPUI_IN_WINDOW_MENU";

/// Height of the in-window menu bar row, in pixels.
pub(crate) const IN_WINDOW_MENU_BAR_HEIGHT: f32 = 30.0;

/// Whether the in-window menu bar is wanted: always off macOS (GPUI draws no
/// native menu bar on Windows, Linux or FreeBSD), and on macOS only when the
/// test override is exactly `1`.
pub(crate) fn in_window_menu_wanted(is_macos: bool, override_value: Option<&str>) -> bool {
    !is_macos || matches!(override_value, Some("1" | IN_WINDOW_MENU_OTHER))
}

/// Override value (`OSM_GPUI_IN_WINDOW_MENU=other`) that forces the in-window
/// bar on macOS like `1` does, but fills it with the Windows/Linux menu
/// contents instead of the macOS ones. The native menu stays the macOS one.
/// A developer aid for seeing the non-macOS layout without that platform.
pub(crate) const IN_WINDOW_MENU_OTHER: &str = "other";

/// Whether the in-window bar shows the macOS menu layout: only on macOS, and
/// not when the override asks for the `other` platform's contents.
pub(crate) fn in_window_menu_uses_macos_layout(
    is_macos: bool,
    override_value: Option<&str>,
) -> bool {
    is_macos && override_value != Some(IN_WINDOW_MENU_OTHER)
}

fn in_window_menu_is_macos_layout() -> bool {
    in_window_menu_uses_macos_layout(
        cfg!(target_os = "macos"),
        std::env::var(IN_WINDOW_MENU_ENV).ok().as_deref(),
    )
}

/// [`in_window_menu_wanted`] for this process. Decided once. Always false in
/// unit tests, so the layout tests see the same window on every platform.
pub(crate) fn in_window_menu_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        !cfg!(test)
            && in_window_menu_wanted(
                cfg!(target_os = "macos"),
                std::env::var(IN_WINDOW_MENU_ENV).ok().as_deref(),
            )
    })
}

/// Height the in-window menu bar takes from the top of the window content
/// (zero when it is not shown).
pub(crate) fn top_chrome_height() -> gpui::Pixels {
    if in_window_menu_enabled() {
        px(IN_WINDOW_MENU_BAR_HEIGHT)
    } else {
        px(0.0)
    }
}

/// Whether a dropdown of the in-window bar is open: the popup holds the focus
/// then, and the bar's key context is above it.
pub(crate) fn in_window_menu_open(window: &gpui::Window) -> bool {
    in_window_menu_enabled()
        && window
            .context_stack()
            .iter()
            .any(|c| c.contains("AppMenuBar"))
}

/// Close whatever dropdown of the in-window bar is open (reloading the bar
/// drops its selection and popups).
pub(crate) fn close_in_window_menu(cx: &mut App) {
    if let Some(bar) = in_window_menu_bar(cx) {
        bar.update(cx, |bar, cx| bar.reload(cx));
    }
}

struct InWindowMenuBar(gpui::Entity<AppMenuBar>);

impl gpui::Global for InWindowMenuBar {}

/// Give the in-window bar the latest menus, creating it on first use.
fn sync_in_window_menu(cx: &mut App, menus: Vec<gpui::OwnedMenu>) {
    GlobalState::global_mut(cx).set_app_menus(menus);
    if let Some(bar) = cx.try_global::<InWindowMenuBar>().map(|g| g.0.clone()) {
        bar.update(cx, |bar, cx| bar.reload(cx));
    } else {
        let bar = AppMenuBar::new(cx);
        cx.set_global(InWindowMenuBar(bar));
        // Escape closes the whole menu. The popup's own Escape does nothing
        // while a submenu row of it is selected (it keeps the submenu), so
        // the bar is closed here, before the keystroke reaches any action.
        cx.intercept_keystrokes(|event, window, cx| {
            if event.keystroke.key == "escape" && in_window_menu_open(window) {
                close_in_window_menu(cx);
                if let Some(view) = crate::MAP_VIEWER_HANDLE.get().and_then(|h| h.upgrade()) {
                    let focus = view.read(cx).focus_handle.clone();
                    window.focus(&focus, cx);
                }
                cx.stop_propagation();
            }
        })
        .detach();
    }
}

/// The in-window menu bar entity, if it is enabled and the menus have been
/// built.
pub(crate) fn in_window_menu_bar(cx: &App) -> Option<gpui::Entity<AppMenuBar>> {
    if !in_window_menu_enabled() {
        return None;
    }
    cx.try_global::<InWindowMenuBar>().map(|g| g.0.clone())
}

/// The running extensions' commands for menu location `location` (see
/// `osm_gpui::extensions::manifest::MENU_LOCATIONS`), with a separator
/// before them when there are any.
fn extension_commands(location: &str) -> Vec<MenuItem> {
    use crate::extensions_ui::RunExtensionCommand;
    let locale = osm_gpui::i18n::current_locale();
    let mut items = Vec::new();
    for ext in crate::extensions_ui::menu_snapshot() {
        for c in ext.commands.iter().filter(|c| c.location() == location) {
            let item = MenuItem::action(
                ext.command_label(c, &locale),
                RunExtensionCommand {
                    extension: ext.id.clone(),
                    command: c.id.clone(),
                },
            );
            items.push(if c.toggle {
                item.checked(ext.checked.contains(&c.id))
            } else {
                item
            });
        }
    }
    if !items.is_empty() {
        items.insert(0, MenuItem::separator());
    }
    items
}

/// The Imagery menu's items: custom sources, the built-in layers, offset
/// controls, and the imagery-index entries that cover `center`.
fn imagery_menu_items(center: LatLon, state: ImageryLoadState) -> Vec<MenuItem> {
    let custom = custom_imagery_snapshot();
    let mut custom_items: Vec<MenuItem> = vec![
        MenuItem::action(tr!("menu.imagery.custom_add"), AddCustomImagery),
        MenuItem::action(tr!("menu.imagery.esri_add"), AddEsriImagery),
        MenuItem::action(tr!("menu.imagery.pmtiles_add"), AddPmtilesLayer),
    ];
    custom_items.extend(extension_commands("imagery"));
    if !custom.is_empty() {
        custom_items.push(MenuItem::separator());
        for (idx, entry) in custom.iter().enumerate() {
            custom_items.push(MenuItem::action(
                entry.name.clone(),
                AddSavedCustomImagery { index: idx },
            ));
        }
    }

    let mut imagery_items: Vec<MenuItem> = vec![
        MenuItem::submenu(Menu {
            name: tr!("menu.imagery.custom"),
            items: custom_items,
            disabled: false,
        }),
        MenuItem::separator(),
        MenuItem::action(tr!("menu.imagery.osm_carto"), AddOsmCarto),
    ];
    imagery_items.extend(ogf_imagery_items(&osm_gpui::settings_store::api_base_url()));
    imagery_items.extend([
        MenuItem::action(
            tr!("menu.imagery.photo_add"),
            crate::photo_overlay_ui::AddPhotoOverlay,
        ),
        MenuItem::separator(),
        MenuItem::action(
            tr!("menu.imagery.adjust_offset"),
            crate::imagery_offset_ui::AdjustImageryOffset,
        ),
        MenuItem::action(
            tr!("menu.imagery.reset_offset"),
            crate::imagery_offset_ui::ResetImageryOffset,
        ),
    ]);

    match state {
        ImageryLoadState::Loading => {
            imagery_items.push(MenuItem::separator());
            imagery_items.push(MenuItem::action(
                tr!("menu.imagery.loading"),
                NoOpImageryInfo,
            ));
        }
        ImageryLoadState::Failed => {
            imagery_items.push(MenuItem::separator());
            imagery_items.push(MenuItem::action(
                tr!("menu.imagery.unavailable"),
                NoOpImageryInfo,
            ));
        }
        ImageryLoadState::Ready => {
            let entries = IMAGERY_INDEX
                .get()
                .map(|i| i.lock().unwrap_or_else(|e| e.into_inner()).clone())
                .unwrap_or_default();
            let shown = imagery::entries_for_viewport(&entries, center);
            if !shown.is_empty() {
                imagery_items.push(MenuItem::separator());
                for entry in shown {
                    let label = if entry.best {
                        tr!("menu.imagery.best_entry", name = entry.name)
                    } else {
                        entry.name.clone().into()
                    };
                    imagery_items.push(MenuItem::action(
                        label,
                        AddImageryLayer {
                            id: entry.id.clone().into(),
                        },
                    ));
                }
            }
        }
    }
    imagery_items
}

/// The app's menus: the single definition behind both the native macOS menu
/// bar and the in-window bar.
///
/// `is_macos` selects the platform's layout. macOS gets the app-name menu (About, Settings,
/// Services, Hide..., Quit). Elsewhere that menu is dropped, since Hide/Services do nothing
/// off macOS: Quit goes at the end of File, Settings at the end of Edit, About at the end of
/// Help.
fn build_menus(
    is_macos: bool,
    center: LatLon,
    state: ImageryLoadState,
    toggles: MenuToggles,
) -> Vec<Menu> {
    let imagery_items = imagery_menu_items(center, state);

    // Off macOS there is no app-name menu (see `build_menus`): Quit goes at
    // the end of File, Settings at the end of Edit, About at the end of Help.
    let mut file_items = vec![
        MenuItem::action(tr!("menu.file.new_osm_layer"), NewOsmLayer),
        MenuItem::action(tr!("menu.file.open"), OpenOsmFile),
        MenuItem::action(tr!("menu.file.save"), SaveOsmFile),
        MenuItem::action(tr!("menu.file.save_as"), SaveOsmFileAs),
        MenuItem::separator(),
        MenuItem::action(tr!("menu.file.download"), DownloadFromOsm),
        MenuItem::action(
            tr!("menu.file.download_object"),
            crate::download_object::DownloadObject::default(),
        ),
        MenuItem::action(tr!("gps_traces.menu.download"), DownloadGpsTraces),
    ];
    file_items.extend(extension_commands("data"));
    file_items.extend([
        MenuItem::separator(),
        MenuItem::action(
            tr!("menu.file.revert_changeset"),
            RevertChangeset::default(),
        ),
        MenuItem::action(tr!("menu.file.upload"), UploadToOsm).disabled(!toggles.can_upload),
        MenuItem::action(tr!("menu.file.upload_selection"), UploadSelection)
            .disabled(!toggles.can_upload),
        MenuItem::separator(),
        MenuItem::submenu(Menu {
            name: tr!("live.menu.title"),
            items: vec![
                MenuItem::action(
                    tr!("live.menu.start"),
                    crate::live_session_ui::StartLiveSession,
                )
                .disabled(toggles.live),
                MenuItem::action(
                    tr!("live.menu.join"),
                    crate::live_session_ui::OpenJoinLiveSession,
                ),
                MenuItem::separator(),
                MenuItem::action(
                    tr!("live.menu.copy_link"),
                    crate::live_session_ui::CopyLiveSessionLink,
                )
                .disabled(!toggles.live),
                MenuItem::action(
                    tr!("live.menu.leave"),
                    crate::live_session_ui::LeaveLiveSession,
                )
                .disabled(!toggles.live),
            ],
            disabled: false,
        }),
    ]);
    let mut edit_tail = vec![];
    let mut help_items = vec![
        MenuItem::action(tr!("menu.help.map_features_wiki"), OpenMapFeaturesWiki),
        MenuItem::action(
            tr!("menu.help.project_page", app = APP_NAME),
            OpenProjectPage,
        ),
    ];
    help_items.extend(extension_commands("help"));
    // Minimize and Zoom work on every platform (GPUI implements both for
    // macOS, Windows and Linux/X11/Wayland), so the Window menu stays.
    let window_items = vec![
        MenuItem::action(tr!("menu.window.minimize"), MinimizeWindow),
        MenuItem::action(tr!("menu.window.zoom"), ZoomWindow),
    ];

    let mut menus = vec![];
    if is_macos {
        menus.push(Menu {
            name: APP_NAME.into(),
            items: vec![
                MenuItem::action(tr!("menu.app.about", app = APP_NAME), ShowAbout),
                MenuItem::action(tr!("menu.app.check_for_updates"), CheckForUpdates),
                MenuItem::separator(),
                MenuItem::action(tr!("menu.app.settings"), OpenSettings),
                MenuItem::separator(),
                MenuItem::os_submenu(tr!("menu.app.services"), SystemMenuType::Services),
                MenuItem::separator(),
                MenuItem::action(tr!("menu.app.hide", app = APP_NAME), HideApp),
                MenuItem::action(tr!("menu.app.hide_others"), HideOtherApps),
                MenuItem::action(tr!("menu.app.show_all"), ShowAllApps),
                MenuItem::separator(),
                MenuItem::action(tr!("menu.app.quit", app = APP_NAME), Quit),
            ],
            disabled: false,
        });
    } else {
        file_items.push(MenuItem::separator());
        file_items.push(MenuItem::action(tr!("menu.app.quit", app = APP_NAME), Quit));
        edit_tail.push(MenuItem::separator());
        edit_tail.push(MenuItem::action(tr!("menu.app.settings"), OpenSettings));
        help_items.push(MenuItem::separator());
        help_items.push(MenuItem::action(
            tr!("menu.app.check_for_updates"),
            CheckForUpdates,
        ));
        help_items.push(MenuItem::action(
            tr!("menu.app.about", app = APP_NAME),
            ShowAbout,
        ));
    }

    menus.extend([
        Menu {
            name: tr!("menu.file.title"),
            items: file_items,
            disabled: false,
        },
        Menu {
            name: tr!("menu.edit.title"),
            items: std::iter::empty()
                .chain(vec![
                    MenuItem::action(tr!("menu.edit.undo"), Undo),
                    MenuItem::action(tr!("menu.edit.redo"), Redo),
                    MenuItem::separator(),
                ])
                .chain(edit_action_items(
                    selection_actions::MenuSlot::EditClipboard,
                ))
                .chain([MenuItem::separator()])
                .chain(vec![
                    MenuItem::action(tr!("menu.edit.delete"), DeleteSelection),
                    MenuItem::separator(),
                    MenuItem::action(tr!("menu.edit.select_all"), SelectAll),
                    MenuItem::action(tr!("menu.edit.deselect_all"), DeselectAll),
                    MenuItem::action(tr!("menu.edit.find"), Find),
                    MenuItem::action(tr!("menu.edit.show_history"), ShowObjectHistory),
                    MenuItem::separator(),
                    MenuItem::submenu(Menu {
                        name: tr!("menu.edit.tags"),
                        items: edit_action_items(selection_actions::MenuSlot::EditTags)
                            .chain([
                                MenuItem::separator(),
                                MenuItem::action(tr!("menu.edit.add_tag"), AddTag),
                                MenuItem::action(
                                    tr!("menu.edit.change_feature_type"),
                                    ChangeFeatureType,
                                ),
                                MenuItem::action(tr!("menu.edit.apply_nsi_preset"), ApplyNsiPreset),
                            ])
                            .collect(),
                        disabled: false,
                    }),
                ])
                .chain(edit_tail)
                .collect(),
            disabled: false,
        },
        Menu {
            name: tr!("menu.tools.title"),
            // Every selection action, applicable or not: running one that
            // doesn't fit the selection explains why in the status bar.
            items: std::iter::once(MenuItem::action(tr!("validator.menu"), Validate))
                .chain(std::iter::once(MenuItem::separator()))
                .chain(tools_action_items())
                .chain([
                    MenuItem::separator(),
                    MenuItem::action(tr!("notes.menu.new"), NewNote),
                ])
                .chain(extension_commands("tools"))
                .collect(),
            disabled: false,
        },
        Menu {
            name: tr!("menu.mode.title"),
            items: EditMode::ALL
                .into_iter()
                .map(|mode| MenuItem::action(mode.name(), SetMode { mode }))
                .collect(),
            disabled: false,
        },
        Menu {
            name: tr!("menu.imagery.title"),
            items: imagery_items,
            disabled: false,
        },
        Menu {
            name: tr!("menu.view.title"),
            items: [
                MenuItem::action(tr!("menu.view.zoom_in"), ZoomIn),
                MenuItem::action(tr!("menu.view.zoom_out"), ZoomOut),
                MenuItem::separator(),
                MenuItem::action(tr!("menu.view.zoom_to_data"), ZoomToData),
                MenuItem::action(tr!("menu.view.zoom_to_selection"), ZoomToSelection),
                MenuItem::action(tr!("menu.view.zoom_to_active_layer"), ZoomToActiveLayer),
                MenuItem::action(tr!("menu.view.previous_view"), PreviousView),
                MenuItem::action(tr!("menu.view.next_view"), NextView),
                MenuItem::action(tr!("menu.view.go_to_place"), GoToPlace),
                MenuItem::separator(),
                MenuItem::action(tr!("menu.view.reset_north"), camera::ResetNorth),
                MenuItem::action(tr!("menu.view.reset_tilt"), camera::ResetTilt),
                MenuItem::action(tr!("menu.view.rotate_left"), camera::RotateLeft),
                MenuItem::action(tr!("menu.view.rotate_right"), camera::RotateRight),
                MenuItem::action(tr!("menu.view.tilt_up"), camera::TiltUp),
                MenuItem::action(tr!("menu.view.tilt_down"), camera::TiltDown),
                MenuItem::separator(),
                MenuItem::action(tr!("menu.view.show_downloaded_area"), ToggleDownloadedArea)
                    .checked(toggles.show_downloaded_area),
                MenuItem::action(tr!("notes.menu.show"), ToggleNotes).checked(toggles.show_notes),
                MenuItem::action(tr!("todo.menu.show"), crate::todo_ui::ToggleTodoList)
                    .checked(toggles.show_todo),
                MenuItem::action(tr!("notes.menu.refresh"), RefreshNotes),
            ]
            .into_iter()
            // Overlays extensions draw over the map, with the app's own.
            .chain(extension_commands("overlays"))
            .chain([
                MenuItem::separator(),
                overlay_submenu(toggles.overlay),
                MenuItem::action(tr!("menu.view.show_lanes"), ToggleLanes).checked(toggles.lanes),
                MenuItem::separator(),
                MenuItem::submenu(Menu {
                    name: tr!("menu.view.labels"),
                    items: vec![
                        MenuItem::action(tr!("menu.view.show_labels"), ToggleLabels)
                            .checked(toggles.labels.labels),
                        MenuItem::action(tr!("menu.view.show_poi_icons"), TogglePoiIcons)
                            .checked(toggles.labels.poi_icons),
                        MenuItem::action(tr!("menu.view.show_street_names"), ToggleStreetNames)
                            .checked(toggles.labels.street_names),
                        MenuItem::action(tr!("menu.view.show_area_labels"), ToggleAreaLabels)
                            .checked(toggles.labels.area_labels),
                    ],
                    disabled: false,
                }),
                MenuItem::separator(),
                MenuItem::action(tr!("menu.view.command_palette"), ShowCommandPalette),
            ])
            // A developer tool: in the menu only in debug builds. Release
            // builds still reach it from the command palette.
            .chain(cfg!(debug_assertions).then(|| {
                MenuItem::action(tr!("menu.view.toggle_debug_overlay"), ToggleDebugOverlay)
            }))
            .collect(),
            disabled: false,
        },
        Menu {
            name: tr!("menu.window.title"),
            items: window_items,
            disabled: false,
        },
        Menu {
            name: tr!("menu.help.title"),
            items: help_items,
            disabled: false,
        },
    ]);
    menus
}

/// The app's user-visible name: the app menu title, its Hide/Quit items,
/// and the main window's title.
pub(crate) const APP_NAME: &str = "osm-gpui";

actions!(
    osm_gpui,
    [
        OpenMapFeaturesWiki,
        OpenProjectPage,
        ShowAbout,
        CheckForUpdates
    ]
);

/// Register the app-level (window-independent) handlers for the standard
/// macOS app-menu items and the Help menu links.
pub(crate) fn register_app_actions(cx: &mut App) {
    cx.on_action(|_: &HideApp, cx: &mut App| cx.hide());
    cx.on_action(|_: &HideOtherApps, cx: &mut App| cx.hide_other_apps());
    cx.on_action(|_: &ShowAllApps, cx: &mut App| cx.unhide_other_apps());
    cx.on_action(|_: &OpenMapFeaturesWiki, _: &mut App| {
        let _ = open::that("https://wiki.openstreetmap.org/wiki/Map_features");
    });
    cx.on_action(|_: &OpenProjectPage, _: &mut App| {
        let _ = open::that(env!("CARGO_PKG_REPOSITORY"));
    });
    cx.on_action(crate::welcome::dismiss_welcome_action);
    cx.on_action(script_seed_custom_imagery);
    cx.on_action(|_: &SetThemeLight, cx: &mut App| {
        osm_gpui::appearance::apply_run_override(ThemeMode::Light, cx)
    });
    cx.on_action(|_: &SetThemeDark, cx: &mut App| {
        osm_gpui::appearance::apply_run_override(ThemeMode::Dark, cx)
    });
    cx.on_action(|action: &SetAppearance, cx: &mut App| {
        // A scripted run is read-only (`persist::Policy`): this updates the
        // in-memory setting and the file write is skipped.
        osm_gpui::appearance::set_preference(action.mode, true, cx);
    });
    // The menus follow the settings on the next frame (`sync_label_menu`).
    cx.on_action(|_: &ToggleLabels, cx: &mut App| {
        let on = !osm_gpui::settings_store::snapshot().show_labels;
        osm_gpui::settings_store::set_show_labels(on, true);
        cx.refresh_windows();
    });
    cx.on_action(|_: &TogglePoiIcons, cx: &mut App| {
        let on = !osm_gpui::settings_store::snapshot().show_poi_icons;
        osm_gpui::settings_store::set_show_poi_icons(on, true);
        cx.refresh_windows();
    });
    cx.on_action(|_: &ToggleStreetNames, cx: &mut App| {
        let on = !osm_gpui::settings_store::snapshot().show_street_names;
        osm_gpui::settings_store::set_show_street_names(on, true);
        cx.refresh_windows();
    });
    cx.on_action(|_: &ToggleAreaLabels, cx: &mut App| {
        let on = !osm_gpui::settings_store::snapshot().show_area_labels;
        osm_gpui::settings_store::set_show_area_labels(on, true);
        cx.refresh_windows();
    });
    // View > Show Lanes on Map: a quick peek at the imagery under the lanes.
    cx.on_action(|_: &ToggleLanes, cx: &mut App| {
        let on = !osm_gpui::settings_store::snapshot().show_lanes_on_map;
        osm_gpui::settings_store::update(true, |s| s.show_lanes_on_map = on);
        cx.refresh_windows();
    });
    cx.on_action(|action: &SetInvertScrollZoom, _cx: &mut App| {
        osm_gpui::settings_store::set_invert_scroll_zoom(action.on, true);
    });
    cx.on_action(|action: &SetLanesAsphaltOpacity, cx: &mut App| {
        let opacity = action.percent / 100.0;
        osm_gpui::settings_store::update(true, |s| s.lanes_asphalt_opacity = opacity);
        cx.refresh_windows();
    });
    cx.on_action(toggle_setting);
    cx.on_action(|action: &SetLanesOnMap, cx: &mut App| {
        osm_gpui::settings_store::update(true, |s| s.show_lanes_on_map = action.on);
        cx.refresh_windows();
    });
}

// View > Show Labels / POI Icons / Street Names / Area Labels: flip the
// matching setting (also in Settings > Appearance).
actions!(
    osm_gpui,
    [
        ToggleLabels,
        TogglePoiIcons,
        ToggleStreetNames,
        ToggleAreaLabels,
        ToggleLanes
    ]
);

// Run-only theme switches with no menu item: reachable from the script
// harness (`action SetThemeDark`) and mirrored by the `--theme` flag. They
// override the saved Appearance setting for this run and are never saved.
actions!(osm_gpui, [SetThemeLight, SetThemeDark]);

/// Script/harness action (`action SetAppearance {"mode":"Dark"}`; `mode` is
/// `System`, `Light` or `Dark`), shown in no menu. The user-facing control is
/// Settings > Appearance.
#[derive(Clone, Debug, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action)]
#[action(namespace = osm_gpui)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetAppearance {
    pub mode: osm_gpui::settings_store::ThemePreference,
}

/// Script/harness action (`action SetInvertScrollZoom {"on":true}`), shown in
/// no menu. The user-facing control is Settings > Appearance. In script mode
/// it changes the in-memory setting only, never the settings file.
#[derive(Clone, Debug, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action)]
#[action(namespace = osm_gpui)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetInvertScrollZoom {
    pub on: bool,
}

/// View > Overlay: None, every built-in overlay, then those from the
/// overlays folder, the one on checked; then the folder's commands.
fn overlay_submenu(active: Option<usize>) -> MenuItem {
    use crate::overlay_ui::{ManageOverlays, SetOverlay};
    let all = osm_gpui::map_overlay::all();
    let mut items = vec![
        MenuItem::action(tr!("overlay.menu.none"), SetOverlay { overlay: None })
            .checked(active.is_none()),
    ];
    let mut in_files = false;
    for (i, o) in all.iter().enumerate() {
        if o.source.is_some() && !in_files {
            in_files = true;
            items.push(MenuItem::separator());
        }
        items.push(
            MenuItem::action(
                o.name.get(),
                SetOverlay {
                    overlay: Some(o.id.clone()),
                },
            )
            .checked(active == Some(i)),
        );
    }
    items.extend([
        MenuItem::separator(),
        MenuItem::action(tr!("overlay.menu.manage"), ManageOverlays),
    ]);
    MenuItem::submenu(Menu {
        name: tr!("overlay.menu.title"),
        items,
        disabled: false,
    })
}

/// Script/harness action (`action SetLanesOnMap {"on":true}`), shown in no
/// menu. The user-facing control is Settings > Appearance. In script mode it
/// changes the in-memory setting only, never the settings file.
#[derive(Clone, Debug, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action)]
#[action(namespace = osm_gpui)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetLanesOnMap {
    pub on: bool,
}

/// Script/harness action (`action SetLanesAsphaltOpacity {"percent":40}`),
/// shown in no menu: the road surface opacity of the lanes on the map. In
/// script mode it changes the in-memory setting only.
#[derive(Clone, Debug, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action)]
#[action(namespace = osm_gpui)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetLanesAsphaltOpacity {
    pub percent: f32,
}

/// A yes/no setting the command palette can flip ("Settings › Show road lanes
/// and sidewalks"), without opening the Settings window. Only settings whose
/// effect is just the stored flag are listed here (the main window reads them
/// as it renders): the ones that start or stop something, like Remote
/// Control, stay in Settings.
pub(crate) struct BoolSetting {
    /// Names the setting in [`ToggleSetting`] (`action ToggleSetting
    /// {"key":"show_lanes_on_map"}` in scripts).
    pub key: &'static str,
    /// The label Settings shows for it.
    pub label: fn() -> gpui::SharedString,
    pub get: fn(&osm_gpui::settings_store::AppSettings) -> bool,
    pub set: fn(&mut osm_gpui::settings_store::AppSettings, bool),
}

pub(crate) const BOOL_SETTINGS: &[BoolSetting] = &[
    BoolSetting {
        key: "show_lanes_on_map",
        label: || tr!("settings.appearance.show_lanes_on_map"),
        get: |s| s.show_lanes_on_map,
        set: |s, on| s.show_lanes_on_map = on,
    },
    BoolSetting {
        key: "left_hand_traffic",
        label: || tr!("settings.appearance.left_hand_traffic"),
        get: |s| s.left_hand_traffic,
        set: |s, on| s.left_hand_traffic = on,
    },
    BoolSetting {
        key: "invert_scroll_zoom",
        label: || tr!("settings.appearance.invert_scroll_zoom"),
        get: |s| s.invert_scroll_zoom,
        set: |s, on| s.invert_scroll_zoom = on,
    },
    BoolSetting {
        key: "autosave",
        label: || tr!("settings.editing.autosave"),
        get: |s| s.autosave,
        set: |s, on| s.autosave = on,
    },
    BoolSetting {
        key: "auto_fetch_data",
        label: || tr!("settings.editing.auto_fetch"),
        get: |s| s.auto_fetch_data,
        set: |s, on| s.auto_fetch_data = on,
    },
    BoolSetting {
        key: "check_for_updates",
        label: || tr!("settings.appearance.check_for_updates"),
        get: |s| s.check_for_updates,
        set: |s, on| s.check_for_updates = on,
    },
];

/// Command palette: flip the yes/no setting named `key` (one of
/// [`BOOL_SETTINGS`]). Listed in no menu. In script mode it changes the
/// in-memory setting only, never the settings file.
#[derive(Clone, Debug, PartialEq, serde::Deserialize, schemars::JsonSchema, gpui::Action)]
#[action(namespace = osm_gpui)]
#[serde(deny_unknown_fields)]
pub(crate) struct ToggleSetting {
    pub key: String,
}

fn toggle_setting(action: &ToggleSetting, cx: &mut App) {
    let Some(setting) = BOOL_SETTINGS.iter().find(|s| s.key == action.key) else {
        return;
    };
    osm_gpui::settings_store::update(true, |s| {
        let on = !(setting.get)(s);
        (setting.set)(s, on);
    });
    cx.refresh_windows();
}

// Dummy action used for disabled-style "info" entries in the Imagery menu.
// (GPUI does not support disabled menu items directly, so we use a no-op.)
actions!(osm_gpui, [NoOpImageryInfo]);

pub(crate) fn no_op_imagery_info(_: &NoOpImageryInfo, _cx: &mut App) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_palette_lists_each_yes_no_setting_checked_while_on() {
        let settings = osm_gpui::settings_store::AppSettings {
            show_lanes_on_map: true,
            autosave: false,
            ..Default::default()
        };
        let entries = setting_palette_entries(&settings);
        assert_eq!(entries.len(), BOOL_SETTINGS.len());
        let lanes = entries
            .iter()
            .find(|e| {
                e.path
                    .contains(tr!("settings.appearance.show_lanes_on_map").as_str())
            })
            .expect("lane drawing is listed");
        assert!(lanes
            .path
            .starts_with(tr!("settings.window_title").as_str()));
        assert!(lanes.checked);
        let toggle = lanes.action.as_any().downcast_ref::<ToggleSetting>();
        assert_eq!(toggle.map(|t| t.key.as_str()), Some("show_lanes_on_map"));
        let autosave = entries
            .iter()
            .find(|e| e.path.contains(tr!("settings.editing.autosave").as_str()))
            .unwrap();
        assert!(!autosave.checked);
    }

    #[test]
    fn toggling_a_setting_flips_only_that_flag() {
        let setting = BOOL_SETTINGS
            .iter()
            .find(|s| s.key == "show_lanes_on_map")
            .unwrap();
        let mut s = osm_gpui::settings_store::AppSettings::default();
        let before = s.clone();
        let on = !(setting.get)(&s);
        (setting.set)(&mut s, on);
        assert_ne!(s.show_lanes_on_map, before.show_lanes_on_map);
        assert_eq!(s.autosave, before.autosave);
    }

    #[gpui::test]
    fn shortcut_changes_preserve_find_input_editing(cx: &mut gpui::TestAppContext) {
        use gpui::{point, size, AppContext as _, AvailableSpace, VisualTestContext};
        use osm_gpui::ui::find_dialog::FindDialog;

        cx.update(gpui_component::init);
        let window = cx.add_window(|window, cx| {
            let dialog = cx.new(|cx| FindDialog::new(Default::default(), Vec::new(), window, cx));
            gpui_component::Root::new(dialog, window, cx)
        });
        let vcx = &mut VisualTestContext::from_window(window.into(), cx);
        let root = window.root(vcx).unwrap();
        let dialog = root
            .read_with(vcx, |root, _| root.view().clone())
            .downcast::<FindDialog>()
            .unwrap();
        vcx.draw(
            point(px(0.0), px(0.0)),
            size(
                AvailableSpace::Definite(px(1200.0)),
                AvailableSpace::Definite(px(800.0)),
            ),
            |_, _| gpui::AnyView::from(root.clone()),
        );

        let defaults = osm_gpui::settings_store::AppSettings::default();
        let mut custom = defaults.clone();
        custom
            .keybindings
            .insert("download_osm".into(), "cmd-shift-down".into());
        custom
            .keybindings
            .insert("upload_osm".into(), "cmd-shift-up".into());
        let select_all = if cfg!(target_os = "macos") {
            "cmd-a"
        } else {
            "ctrl-a"
        };

        // Customizing, customizing again, and resetting must all keep input
        // bindings. These are app-wide, including the Settings URL input.
        for settings in [&custom, &custom, &defaults] {
            vcx.update(|_, cx| replace_app_keybindings(settings, cx));
            vcx.simulate_keystrokes("a b backspace");
            assert_eq!(dialog.read_with(vcx, |d, cx| d.query_text(cx)), "a");
            vcx.simulate_keystrokes(select_all);
            vcx.simulate_keystrokes("x y z");
            assert_eq!(dialog.read_with(vcx, |d, cx| d.query_text(cx)), "xyz");
            vcx.simulate_keystrokes("shift-left backspace");
            assert_eq!(dialog.read_with(vcx, |d, cx| d.query_text(cx)), "xy");
            vcx.simulate_keystrokes(select_all);
            vcx.simulate_keystrokes("backspace");
            assert_eq!(dialog.read_with(vcx, |d, cx| d.query_text(cx)), "");
        }
    }

    #[gpui::test]
    fn shortcut_changes_replace_old_app_bindings(cx: &mut gpui::TestAppContext) {
        use std::{cell::Cell, rc::Rc};

        let downloads = Rc::new(Cell::new(0));
        let uploads = Rc::new(Cell::new(0));
        cx.update(|cx| {
            let downloads = downloads.clone();
            let uploads = uploads.clone();
            cx.on_action(move |_: &DownloadFromOsm, _| downloads.set(downloads.get() + 1));
            cx.on_action(move |_: &UploadToOsm, _| uploads.set(uploads.get() + 1));
        });
        let vcx = cx.add_empty_window();
        let defaults = osm_gpui::settings_store::AppSettings::default();
        let mut custom = defaults.clone();
        custom
            .keybindings
            .insert("download_osm".into(), "cmd-shift-down".into());
        custom
            .keybindings
            .insert("upload_osm".into(), "cmd-shift-up".into());
        vcx.update(|_, cx| replace_app_keybindings(&defaults, cx));
        vcx.update(|_, cx| replace_app_keybindings(&custom, cx));
        let default_download = if cfg!(target_os = "macos") {
            "cmd-shift-d"
        } else {
            "ctrl-shift-d"
        };
        let default_upload = if cfg!(target_os = "macos") {
            "cmd-shift-u"
        } else {
            "ctrl-shift-u"
        };
        vcx.simulate_keystrokes(default_download);
        vcx.simulate_keystrokes(default_upload);
        assert_eq!((downloads.get(), uploads.get()), (0, 0));
        vcx.simulate_keystrokes("cmd-shift-down cmd-shift-up");
        assert_eq!((downloads.get(), uploads.get()), (1, 1));
        vcx.update(|_, cx| replace_app_keybindings(&defaults, cx));
        vcx.simulate_keystrokes("cmd-shift-down cmd-shift-up");
        assert_eq!((downloads.get(), uploads.get()), (1, 1));
        vcx.simulate_keystrokes(default_download);
        vcx.simulate_keystrokes(default_upload);
        assert_eq!((downloads.get(), uploads.get()), (2, 2));
    }

    #[test]
    fn in_window_menu_is_wanted_off_macos_regardless_of_override() {
        assert!(in_window_menu_wanted(false, None));
        assert!(in_window_menu_wanted(false, Some("0")));
        assert!(in_window_menu_wanted(false, Some("1")));
    }

    #[test]
    fn in_window_menu_on_macos_needs_the_override_set_to_one() {
        assert!(!in_window_menu_wanted(true, None));
        assert!(!in_window_menu_wanted(true, Some("")));
        assert!(!in_window_menu_wanted(true, Some("0")));
        assert!(!in_window_menu_wanted(true, Some("true")));
        assert!(in_window_menu_wanted(true, Some("1")));
    }

    #[test]
    fn in_window_menu_is_off_in_unit_tests() {
        assert!(!in_window_menu_enabled());
        assert_eq!(top_chrome_height(), px(0.0));
    }

    fn menus_for(is_macos: bool) -> Vec<gpui::OwnedMenu> {
        build_menus(
            is_macos,
            LatLon::new(40.0, -74.0),
            ImageryLoadState::Loading,
            uploadable_toggles(),
        )
        .into_iter()
        .map(Menu::owned)
        .collect()
    }

    fn uploadable_toggles() -> MenuToggles {
        MenuToggles {
            can_upload: true,
            ..MenuToggles::default()
        }
    }

    /// The `checked` flags of the View menu's entries, by label.
    fn view_checks(toggles: MenuToggles) -> Vec<(String, bool)> {
        let menus = build_menus(
            true,
            LatLon::new(40.0, -74.0),
            ImageryLoadState::Loading,
            toggles,
        );
        let view = menus
            .into_iter()
            .map(Menu::owned)
            .find(|m| m.name == tr!("menu.view.title"))
            .expect("a View menu");
        view.items
            .into_iter()
            .filter_map(|item| match item {
                gpui::OwnedMenuItem::Action { name, checked, .. } => Some((name, checked)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_view_menu_checkmarks_come_from_the_toggles_passed_in() {
        let on = view_checks(MenuToggles {
            show_notes: true,
            show_todo: true,
            ..MenuToggles::default()
        });
        let off = view_checks(MenuToggles::default());
        let checked = |v: &[(String, bool)], label: String| {
            v.iter().find(|(n, _)| *n == label).map(|(_, c)| *c)
        };
        assert_eq!(checked(&on, tr!("notes.menu.show").to_string()), Some(true));
        assert_eq!(
            checked(&off, tr!("notes.menu.show").to_string()),
            Some(false)
        );
        assert_eq!(checked(&on, tr!("todo.menu.show").to_string()), Some(true));
        // Building one menu leaves no state behind for the next.
        assert_eq!(
            checked(&off, tr!("todo.menu.show").to_string()),
            Some(false)
        );
    }

    /// Every action and system-menu entry in the menus, submenus included.
    fn walk(items: &[gpui::OwnedMenuItem], out: &mut Vec<Box<dyn gpui::Action>>, sys: &mut usize) {
        for item in items {
            match item {
                gpui::OwnedMenuItem::Action { action, .. } => out.push(action.boxed_clone()),
                gpui::OwnedMenuItem::Submenu(m) => walk(&m.items, out, sys),
                gpui::OwnedMenuItem::SystemMenu(_) => *sys += 1,
                gpui::OwnedMenuItem::Separator => {}
            }
        }
    }

    fn all_actions(menus: &[gpui::OwnedMenu]) -> (Vec<Box<dyn gpui::Action>>, usize) {
        let (mut out, mut sys) = (vec![], 0);
        for m in menus {
            walk(&m.items, &mut out, &mut sys);
        }
        (out, sys)
    }

    fn has<T: gpui::Action>(actions: &[Box<dyn gpui::Action>]) -> bool {
        actions.iter().any(|a| a.as_any().is::<T>())
    }

    #[test]
    fn opengeofiction_maps_are_listed_only_on_opengeofiction() {
        use osm_gpui::settings_store::{DEV_API_URL, OGF_API_URL, PRIMARY_API_URL};
        let ids = |url: &str| -> Vec<String> {
            ogf_imagery_items(url)
                .into_iter()
                .map(|i| match i.owned() {
                    gpui::OwnedMenuItem::Action { action, .. } => action
                        .as_any()
                        .downcast_ref::<AddImageryLayer>()
                        .expect("an AddImageryLayer")
                        .id
                        .to_string(),
                    _ => panic!("not an action"),
                })
                .collect()
        };
        assert_eq!(ids(OGF_API_URL), ["ogf-carto", "ogf-topo", "ogf-cyclogf"]);
        assert!(ids(PRIMARY_API_URL).is_empty());
        assert!(ids(DEV_API_URL).is_empty());
    }

    fn act(name: &str, action: impl gpui::Action) -> gpui::OwnedMenuItem {
        MenuItem::action(name.to_string(), action).owned()
    }

    fn sub(name: &str, items: Vec<gpui::OwnedMenuItem>) -> gpui::OwnedMenuItem {
        gpui::OwnedMenuItem::Submenu(gpui::OwnedMenu {
            name: name.to_string().into(),
            items,
            disabled: false,
        })
    }

    /// Item names in order, `-` for a separator, `?` for anything else.
    fn shape(items: &[gpui::OwnedMenuItem]) -> Vec<String> {
        items
            .iter()
            .map(|i| match i {
                gpui::OwnedMenuItem::Action { name, .. } => name.clone(),
                gpui::OwnedMenuItem::Separator => "-".into(),
                _ => "?".into(),
            })
            .collect()
    }

    #[test]
    fn flattening_puts_submenu_items_inline_under_a_disabled_header() {
        let items = vec![
            act("Before", Undo),
            sub(
                "Custom",
                vec![act("Add", AddCustomImagery), act("One", Redo)],
            ),
            gpui::OwnedMenuItem::Separator,
            act("After", Quit),
        ];
        let flat = flatten_owned_items(items);
        assert_eq!(
            shape(&flat),
            ["Before", "Custom", "Add", "One", "-", "After"]
        );
        match &flat[1] {
            gpui::OwnedMenuItem::Action { disabled, .. } => assert!(*disabled),
            _ => panic!("header is an action line"),
        }
        let (actions, _) = {
            let (mut out, mut sys) = (vec![], 0);
            walk(&flat, &mut out, &mut sys);
            (out, sys)
        };
        assert!(has::<AddCustomImagery>(&actions));
        assert!(has::<Redo>(&actions));
        assert!(has::<Quit>(&actions));
    }

    #[test]
    fn flattening_handles_nested_submenus_and_omits_empty_ones() {
        let items = vec![
            sub("Empty", vec![]),
            sub(
                "Outer",
                vec![
                    sub("Inner", vec![act("Leaf", Undo)]),
                    sub("Nothing", vec![]),
                ],
            ),
        ];
        let flat = flatten_owned_items(items);
        assert_eq!(shape(&flat), ["Outer", "Inner", "Leaf"]);
    }

    /// Menus as the in-window bar gets them, with a large fake imagery list
    /// loaded, for either platform's contents.
    fn in_window_menus_with_big_imagery_list(is_macos: bool) -> Vec<gpui::OwnedMenu> {
        let index = crate::IMAGERY_INDEX.get_or_init(Default::default);
        *index.lock().unwrap() = (0..500)
            .map(|i| osm_gpui::imagery::ImageryEntry {
                id: format!("fake-{i}"),
                name: format!("Fake imagery {i:03}"),
                url_template: "https://example.invalid/{z}/{x}/{y}.png".into(),
                min_zoom: None,
                max_zoom: None,
                bbox: None,
                polygon: None,
                best: i < 3,
                country_code: None,
                icon_url: None,
                attribution: None,
            })
            .collect();
        build_menus(
            is_macos,
            LatLon::new(40.0, -74.0),
            ImageryLoadState::Ready,
            uploadable_toggles(),
        )
        .into_iter()
        .map(|m| fit_owned_menu(m.owned()))
        .collect()
    }

    /// No menu is over the limit unless it is a leaf without submenus.
    fn check_menu_fits(name: &str, items: &[gpui::OwnedMenuItem]) {
        let has_submenu = items
            .iter()
            .any(|i| matches!(i, gpui::OwnedMenuItem::Submenu(_)));
        if items.len() > IN_WINDOW_MENU_MAX_ITEMS {
            assert!(!has_submenu, "{name}: a scrolling menu holds a submenu");
        }
        for item in items {
            if let gpui::OwnedMenuItem::Submenu(sub) = item {
                check_menu_fits(sub.name.as_str(), &sub.items);
            }
        }
    }

    #[test]
    fn in_window_menus_with_submenus_stay_within_the_limit_on_both_layouts() {
        for is_macos in [true, false] {
            let menus = in_window_menus_with_big_imagery_list(is_macos);
            for menu in &menus {
                let has_submenu = menu
                    .items
                    .iter()
                    .any(|i| matches!(i, gpui::OwnedMenuItem::Submenu(_)));
                if has_submenu {
                    assert!(
                        menu.items.len() <= IN_WINDOW_MENU_MAX_ITEMS,
                        "{} has {} entries and submenus",
                        menu.name,
                        menu.items.len()
                    );
                }
                check_menu_fits(menu.name.as_str(), &menu.items);
            }
            // The Imagery menu keeps Custom Imagery and gains the long list
            // as submenus, with no imagery lost.
            let imagery = menus
                .iter()
                .find(|m| m.name.as_str() == tr!("menu.imagery.title").as_str())
                .expect("Imagery menu");
            let subs: Vec<_> = imagery
                .items
                .iter()
                .filter_map(|i| match i {
                    gpui::OwnedMenuItem::Submenu(s) => Some(s),
                    _ => None,
                })
                .collect();
            assert_eq!(subs.len(), 2, "Custom Imagery and Available Imagery");
            assert_eq!(subs[0].name.as_str(), tr!("menu.imagery.custom").as_str());
            assert_eq!(
                subs[1].name.as_str(),
                tr!("menu.imagery.available").as_str()
            );
            assert!(subs[1].items.len() > IN_WINDOW_MENU_MAX_ITEMS);
            let (actions, _) = all_actions(&menus);
            assert!(has::<AddCustomImagery>(&actions));
            assert!(has::<AddImageryLayer>(&actions));
            assert!(has::<AddOsmCarto>(&actions));
        }
    }

    #[test]
    fn fitting_moves_the_longest_run_into_a_labelled_submenu_and_keeps_order() {
        let mut items = vec![act("A", Undo), gpui::OwnedMenuItem::Separator];
        items.extend((0..30).map(|i| act(&format!("L{i}"), Redo)));
        items.push(gpui::OwnedMenuItem::Separator);
        items.push(act("Z", Quit));
        let fit = fit_owned_items(items, 20, "Lots");
        assert_eq!(shape(&fit), ["A", "-", "?", "-", "Z"]);
        match &fit[2] {
            gpui::OwnedMenuItem::Submenu(s) => {
                assert_eq!(s.name.as_str(), "Lots");
                assert_eq!(s.items.len(), 30);
                assert_eq!(shape(&s.items)[0], "L0");
                assert_eq!(shape(&s.items)[29], "L29");
            }
            _ => panic!("the run became a submenu"),
        }
    }

    #[test]
    fn fitting_leaves_short_menus_alone_and_flattens_what_cannot_be_grouped() {
        let short = vec![act("A", Undo), sub("S", vec![act("B", Redo)])];
        assert_eq!(shape(&fit_owned_items(short, 20, "More")), ["A", "?"]);
        // Alternating action/separator: no run to group, so submenus go.
        let mut odd = vec![sub("S", vec![act("In", Redo)])];
        for i in 0..12 {
            odd.push(act(&format!("A{i}"), Undo));
            odd.push(gpui::OwnedMenuItem::Separator);
        }
        let fit = fit_owned_items(odd, 20, "More");
        assert!(fit
            .iter()
            .all(|i| !matches!(i, gpui::OwnedMenuItem::Submenu(_))));
        assert!(shape(&fit).contains(&"In".to_string()));
    }

    #[test]
    fn a_long_submenu_never_holds_a_submenu() {
        let mut inner: Vec<_> = (0..25).map(|i| act(&format!("I{i}"), Redo)).collect();
        inner.push(sub("Deep", vec![act("Leaf", Undo)]));
        let fit = fit_owned_items(vec![sub("Outer", inner)], 20, "More");
        match &fit[0] {
            gpui::OwnedMenuItem::Submenu(s) => {
                check_menu_fits("Outer", &s.items);
                let (mut out, mut sys) = (vec![], 0);
                walk(&s.items, &mut out, &mut sys);
                assert!(has::<Undo>(&out), "the leaf action is kept");
                assert_eq!(out.len(), 26);
            }
            _ => panic!("still a submenu"),
        }
    }

    #[test]
    fn macos_menus_keep_the_app_menu_with_the_macos_only_items() {
        let menus = menus_for(true);
        assert_eq!(menus[0].name.as_str(), APP_NAME);
        let (actions, system_menus) = all_actions(&menus);
        assert!(has::<HideApp>(&actions));
        assert!(has::<HideOtherApps>(&actions));
        assert!(has::<ShowAllApps>(&actions));
        assert_eq!(system_menus, 1, "the Services submenu");
        assert!(has::<MinimizeWindow>(&actions));
        assert!(has::<ZoomWindow>(&actions));
    }

    #[test]
    fn other_platform_menus_drop_the_macos_only_items_and_keep_every_function() {
        let menus = menus_for(false);
        let (actions, system_menus) = all_actions(&menus);
        assert!(!has::<HideApp>(&actions));
        assert!(!has::<HideOtherApps>(&actions));
        assert!(!has::<ShowAllApps>(&actions));
        assert_eq!(system_menus, 0);
        for menu in &menus {
            assert!(
                menu.items
                    .iter()
                    .any(|i| !matches!(i, gpui::OwnedMenuItem::Separator)),
                "empty menu {:?}",
                menu.name
            );
        }
        assert!(
            menus.iter().all(|m| m.name.as_str() != APP_NAME),
            "no app-name menu off macOS"
        );
        assert!(has::<MinimizeWindow>(&actions));
        assert!(has::<ZoomWindow>(&actions));
        assert!(has::<Quit>(&actions));
        assert!(has::<OpenSettings>(&actions));
        assert!(has::<ShowAbout>(&actions));
        assert!(has::<CheckForUpdates>(&actions));
        assert!(has::<OpenOsmFile>(&actions));
        assert!(has::<SaveOsmFile>(&actions));
        assert!(has::<DownloadFromOsm>(&actions));
        assert!(has::<UploadToOsm>(&actions));
        assert!(has::<Validate>(&actions));
        assert!(has::<OpenMapFeaturesWiki>(&actions));
        assert!(has::<OpenProjectPage>(&actions));
        assert!(has::<Undo>(&actions));
        // The debug overlay toggle is a developer tool: menu item in debug builds only.
        assert_eq!(has::<ToggleDebugOverlay>(&actions), cfg!(debug_assertions));
    }

    #[test]
    fn every_macos_action_not_macos_only_is_in_the_other_menus_too() {
        let (mac, _) = all_actions(&menus_for(true));
        let (other, _) = all_actions(&menus_for(false));
        for a in &mac {
            let macos_only = a.as_any().is::<HideApp>()
                || a.as_any().is::<HideOtherApps>()
                || a.as_any().is::<ShowAllApps>();
            if !macos_only {
                assert!(
                    other.iter().any(|o| o.partial_eq(a.as_ref())),
                    "missing off macOS: {}",
                    a.name()
                );
            }
        }
    }

    #[test]
    fn in_window_bar_layout_follows_the_platform_unless_overridden_to_other() {
        assert!(in_window_menu_wanted(true, Some("other")));
        assert!(in_window_menu_uses_macos_layout(true, None));
        assert!(in_window_menu_uses_macos_layout(true, Some("1")));
        assert!(!in_window_menu_uses_macos_layout(true, Some("other")));
        assert!(!in_window_menu_uses_macos_layout(false, None));
        assert!(!in_window_menu_uses_macos_layout(false, Some("1")));
    }

    #[test]
    fn menus_convert_to_owned_with_every_top_level_menu_and_the_file_items() {
        let menus = menus_for(true);
        let names: Vec<String> = menus.iter().map(|m| m.name.to_string()).collect();
        assert_eq!(names.len(), 9, "{names:?}");
        assert_eq!(names[0], APP_NAME);
        let file = menus
            .iter()
            .find(|m| m.name.as_str() == tr!("menu.file.title").as_ref())
            .expect("File menu");
        let actions = file
            .items
            .iter()
            .filter(|i| matches!(i, gpui::OwnedMenuItem::Action { .. }))
            .count();
        // New OSM Layer, Open, Save, Save As, Download, Download Object,
        // Download GPS Traces, Revert Changeset, Upload, Upload Selection.
        assert_eq!(actions, 10);
    }
}
