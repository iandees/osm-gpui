// Release builds on Windows are GUI-subsystem executables so no console window
// opens; as a result stdout/stderr (e.g. `--script` output) is not shown.
#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

use gpui::Action;
use gpui::{
    actions, canvas, div, point, prelude::*, px, rgb, size, App, Bounds, Context, Entity,
    KeyBinding, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Render, ScrollWheelEvent,
    SharedString, Window, WindowOptions,
};
use schemars::JsonSchema;
use serde::Deserialize;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[cfg(test)]
mod add_click_tests;
#[cfg(test)]
mod arc_click_tests;
mod autosave_driver;
mod camera_controls;
#[cfg(test)]
mod circle_click_tests;
mod clipboard_actions;
#[cfg(test)]
mod dialog_tests;
mod dialogs;
mod download_object;
#[cfg(test)]
mod edge_case_tests;
mod feature_filters_ui;
mod fields_section;
#[cfg(test)]
mod fillet_click_tests;
mod gps_traces_ui;
mod history_actions;
#[cfg(test)]
mod http_injection_tests;
mod imagery_offset_ui;
#[cfg(test)]
mod imagery_state_tests;
#[cfg(test)]
mod improve_click_tests;
mod junction_edit;
mod junction_view;
mod lanes_view;
mod layer_protection_ui;
mod live_session_ui;
mod menu;
mod menu_sync;
mod mode_panel;
mod modes;
mod open_file_ui;
mod panel_zoom;
mod photo_overlay_ui;
mod relation_download;
mod remote_control_ui;
mod save_ui;
#[cfg(test)]
mod save_ui_tests;
use download_object::DownloadObject;
use modes::AddProgress;
#[cfg(test)]
use modes::{BuildingReference, ExtrudeDrag, ExtrudeStyle};
use osm_gpui::road_paint;
mod app_update;
mod extensions_canvas;
mod extensions_data;
mod extensions_imagery;
mod extensions_manage;
mod extensions_ui;
mod image_viewer;
mod notes_ui;
mod overlay_ui;
mod panorama;
mod pmtiles_ui;
mod pointer_state;
#[cfg(test)]
mod reference_tests;
mod script_harness;
mod selection_actions;
#[cfg(test)]
mod selection_dispatch_tests;
mod side_panel;
mod side_panel_layout;
mod side_panel_state;
#[cfg(test)]
mod smooth_click_tests;
mod status_bar;
mod tag_suggest_ui;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod todo_tests;
mod todo_ui;
mod undo;
mod validation_panel;
mod view_history;
#[cfg(test)]
mod viewer_tests;
mod welcome;

use crate::menu::{
    add_imagery_layer, add_osm_carto, add_saved_custom_imagery, download_from_osm,
    no_op_imagery_info, open_custom_imagery_dialog, open_esri_layer_dialog, open_osm_file,
    open_pmtiles_dialog, open_settings, quit, rebuild_menus, revert_changeset,
    toggle_debug_overlay, upload_selection, upload_to_osm, validate, CheckForUpdates, ShowAbout,
};
use crate::script_harness::{LiveApp, ScriptBus, KEYSTROKE_QUEUE, SCRIPT_ACTIVE, SCRIPT_BUS};
use crate::undo::{
    write_tag_entries, EditLabel, NodeMoveUndoEntries, NodeMoveUndoEntry, UndoStack, UndoableAction,
};

use gpui_component::ActiveTheme;
use osm_gpui::auth;
use osm_gpui::coordinates::{GeoBounds, LatLon};
use osm_gpui::custom_imagery_store::{self, CustomImageryEntry};
use osm_gpui::edit_mode::EditMode;
use osm_gpui::idle_tracker::IdleTracker;
use osm_gpui::ids::{NodeId, RelationId, WayId};
use osm_gpui::imagery::{self, ImageryEntry};
use osm_gpui::interaction::{self, Interaction, NodeMoveTargets};
use osm_gpui::layers::{
    osm_layer::OsmLayer, tile_layer::TileLayer, HighlightKind, LayerId, LayerManager, MapLayer,
};
use osm_gpui::osm::OsmData;
use osm_gpui::osm_api;
use osm_gpui::osm_upload;
use osm_gpui::persist;
use osm_gpui::script::{self, runner::Runner};
use osm_gpui::settings_store;
use osm_gpui::tags::Tags;
use osm_gpui::tile_cache::TileCache;
use osm_gpui::tiles;
use osm_gpui::transfer::{TransferHandle, TransferKind, TransferPhase};
use osm_gpui::upload_scope::UploadScope;
use osm_gpui::viewport::Viewport;
use osm_gpui::{tr, tr_count};

actions!(
    osm_gpui,
    [
        NewOsmLayer,
        OpenOsmFile,
        Quit,
        AddOsmCarto,
        DownloadFromOsm,
        ToggleDebugOverlay,
        ToggleDownloadedArea,
        AddCustomImagery,
        AddEsriImagery,
        ScriptSeedCustomImagery,
        OpenSettings,
        Undo,
        Redo,
        ApplyNsiPreset,
        ChangeFeatureType,
        AddTag,
        UploadToOsm,
        UploadSelection,
        Validate,
        SaveOsmFile,
        SaveOsmFileAs,
        SelectAll,
        DeselectAll,
        Find,
        ShowCommandPalette,
        GoToPlace,
        DeleteSelection,
        ZoomIn,
        ZoomOut,
        ZoomToData,
        ZoomToSelection,
        ZoomToActiveLayer,
        PreviousView,
        NextView,
        MinimizeWindow,
        ZoomWindow,
        HideApp,
        HideOtherApps,
        ShowAllApps
    ]
);

/// Key context set on `MapViewer`'s root element. Bindings scoped to it lose to bindings in a
/// deeper context, so `cmd-a`/`cmd-z` act on a focused text input rather than the map. A binding
/// with no context at all would outrank the input's own.
const MAP_VIEWER_KEY_CONTEXT: &str = "MapViewer";

/// Most selected features whose highlight is drawn each frame.
const MAX_SELECTION_HIGHLIGHTS: usize = 10_000;

/// Build the live `gpui::KeyBinding` list for the modifier-key actions from
/// the current effective shortcut settings, plus the fixed macOS-standard
/// window/app bindings. The bare-letter mode-switch shortcuts (`mode_*`) are
/// deliberately excluded — see the comment where this is called.
pub(crate) fn key_bindings_from_settings(
    settings: &osm_gpui::settings_store::AppSettings,
    is_macos: bool,
) -> Vec<KeyBinding> {
    // Minimize and Hide are macOS conventions: off macOS `cmd` maps to the
    // Windows/Super key, where `cmd-m`/`cmd-h` would clash with the OS, and
    // Hide/Hide Others do nothing.
    let fixed = if is_macos {
        vec![
            KeyBinding::new("cmd-m", MinimizeWindow, None),
            KeyBinding::new("cmd-h", HideApp, None),
            KeyBinding::new("alt-cmd-h", HideOtherApps, None),
        ]
    } else {
        vec![]
    };
    osm_gpui::keybindings::effective_bindings(settings)
        .into_iter()
        .filter_map(|(id, spec)| key_binding_for(id, &spec))
        .chain(fixed)
        .collect()
}

/// The live binding for the modifier shortcut `id`, or `None` for the
/// bare-key categories, which the map canvas's key handler matches instead.
fn key_binding_for(id: &'static str, spec: &str) -> Option<KeyBinding> {
    // A view shortcut on a bare key (the JOSM keymap's digits) is also the map
    // key handler's job, so that it is not taken from a text input.
    if osm_gpui::keybindings::is_map_view_key(id, spec) {
        return view_menu_binding(id, spec);
    }
    match id {
        "select_all" => Some(KeyBinding::new(
            spec,
            SelectAll,
            Some(MAP_VIEWER_KEY_CONTEXT),
        )),
        "find" => Some(KeyBinding::new(spec, Find, Some(MAP_VIEWER_KEY_CONTEXT))),
        "command_palette" => Some(KeyBinding::new(
            spec,
            ShowCommandPalette,
            Some(MAP_VIEWER_KEY_CONTEXT),
        )),
        "go_to_place" => Some(KeyBinding::new(
            spec,
            GoToPlace,
            Some(MAP_VIEWER_KEY_CONTEXT),
        )),
        "show_history" => Some(KeyBinding::new(
            spec,
            history_actions::ShowObjectHistory,
            Some(MAP_VIEWER_KEY_CONTEXT),
        )),
        "add_tag" => Some(KeyBinding::new(spec, AddTag, Some(MAP_VIEWER_KEY_CONTEXT))),
        "change_feature_type" => Some(KeyBinding::new(
            spec,
            ChangeFeatureType,
            Some(MAP_VIEWER_KEY_CONTEXT),
        )),
        // Copy/Paste Tags run the same selection actions as the menus.
        // Scoped to the map like Select All, so they never steal the
        // keys from a focused text input.
        "copy_tags" | "paste_tags" | "cut_features" | "copy_features" | "paste_features"
        | "duplicate_features" => Some(KeyBinding::new(
            spec,
            RunSelectionAction { id: id.into() },
            Some(MAP_VIEWER_KEY_CONTEXT),
        )),
        "toggle_lanes" => Some(KeyBinding::new(spec, menu::ToggleLanes, None)),
        "zoom_in" => Some(KeyBinding::new(spec, ZoomIn, None)),
        "zoom_out" => Some(KeyBinding::new(spec, ZoomOut, None)),
        "zoom_to_data" => Some(KeyBinding::new(spec, ZoomToData, None)),
        "zoom_to_selection" => Some(KeyBinding::new(spec, ZoomToSelection, None)),
        "zoom_to_active_layer" => Some(KeyBinding::new(spec, ZoomToActiveLayer, None)),
        "previous_view" => Some(KeyBinding::new(spec, PreviousView, None)),
        "next_view" => Some(KeyBinding::new(spec, NextView, None)),
        // Scoped to the map like Select All: a focused text input keeps
        // its own alt-arrow word moves.
        "reset_north" => Some(KeyBinding::new(
            spec,
            camera_controls::ResetNorth,
            Some(MAP_VIEWER_KEY_CONTEXT),
        )),
        "reset_tilt" => Some(KeyBinding::new(
            spec,
            camera_controls::ResetTilt,
            Some(MAP_VIEWER_KEY_CONTEXT),
        )),
        "tilt_up" => Some(KeyBinding::new(
            spec,
            camera_controls::TiltUp,
            Some(MAP_VIEWER_KEY_CONTEXT),
        )),
        "tilt_down" => Some(KeyBinding::new(
            spec,
            camera_controls::TiltDown,
            Some(MAP_VIEWER_KEY_CONTEXT),
        )),
        "rotate_left" => Some(KeyBinding::new(
            spec,
            camera_controls::RotateLeft,
            Some(MAP_VIEWER_KEY_CONTEXT),
        )),
        "rotate_right" => Some(KeyBinding::new(
            spec,
            camera_controls::RotateRight,
            Some(MAP_VIEWER_KEY_CONTEXT),
        )),
        "open_settings" => Some(KeyBinding::new(spec, OpenSettings, None)),
        "quit" => Some(KeyBinding::new(spec, Quit, None)),
        "new_osm_layer" => Some(KeyBinding::new(spec, NewOsmLayer, None)),
        "open_osm_file" => Some(KeyBinding::new(spec, OpenOsmFile, None)),
        "download_osm" => Some(KeyBinding::new(spec, DownloadFromOsm, None)),
        "download_object" => Some(KeyBinding::new(spec, DownloadObject::default(), None)),
        "upload_osm" => Some(KeyBinding::new(spec, UploadToOsm, None)),
        "save_osm_file" => Some(KeyBinding::new(spec, SaveOsmFile, None)),
        "save_osm_file_as" => Some(KeyBinding::new(spec, SaveOsmFileAs, None)),
        "undo" => Some(KeyBinding::new(spec, Undo, Some(MAP_VIEWER_KEY_CONTEXT))),
        "redo" => Some(KeyBinding::new(spec, Redo, Some(MAP_VIEWER_KEY_CONTEXT))),
        // Bare-letter shortcuts: display-only. They sit in the keymap so the
        // menus can show the letter next to the item, but under a context no
        // element ever has, so they never fire (the map canvas's key handler
        // does the work, and only while the map has focus).
        _ => bare_key_menu_binding(id, spec),
    }
}

/// Key context of an open menu popup. The in-window menu shows a shortcut only
/// when a binding of the item is reachable from the focused element, which is
/// the popup itself while the menu is open, so scoping the bare-letter bindings
/// here puts them in the same right-aligned column as the other shortcuts.
/// Nothing else is under it, so they never fire while typing into a text input
/// or on the map; they only act while a menu is open.
const MENU_DISPLAY_ONLY_KEY_CONTEXT: &str = "PopupMenu";

/// The display-only binding for a view shortcut on a bare key.
fn view_menu_binding(id: &str, spec: &str) -> Option<KeyBinding> {
    let ctx = Some(MENU_DISPLAY_ONLY_KEY_CONTEXT);
    Some(match id {
        "zoom_to_data" => KeyBinding::new(spec, ZoomToData, ctx),
        "zoom_to_selection" => KeyBinding::new(spec, ZoomToSelection, ctx),
        "zoom_to_active_layer" => KeyBinding::new(spec, ZoomToActiveLayer, ctx),
        "previous_view" => KeyBinding::new(spec, PreviousView, ctx),
        "next_view" => KeyBinding::new(spec, NextView, ctx),
        _ => return None,
    })
}

/// The display-only binding for the bare-key shortcut `id` (`mode_*` /
/// `action_*`), on the menu action it is shown next to.
fn bare_key_menu_binding(id: &str, spec: &str) -> Option<KeyBinding> {
    let ctx = Some(MENU_DISPLAY_ONLY_KEY_CONTEXT);
    if let Some(mode) = EditMode::ALL.into_iter().find(|m| m.shortcut_id() == id) {
        return Some(KeyBinding::new(spec, SetMode { mode }, ctx));
    }
    selection_actions::ACTIONS
        .iter()
        .find(|a| a.shortcut_id == Some(id))
        .map(|a| KeyBinding::new(spec, RunSelectionAction { id: a.id.into() }, ctx))
}

/// File > Revert Changeset…. With `id` (a changeset number, or `last` for the
/// one this session uploaded last) the dialog opens filled in and submitted,
/// as a typed answer would be: for scripts.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = osm_gpui)]
#[serde(deny_unknown_fields)]
struct RevertChangeset {
    #[serde(default)]
    id: Option<String>,
}

/// Action for adding an imagery layer from the ELI by id.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = osm_gpui)]
#[serde(deny_unknown_fields)]
struct AddImageryLayer {
    id: SharedString,
}

/// Action for adding a saved custom imagery entry as a layer.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = osm_gpui)]
#[serde(deny_unknown_fields)]
struct AddSavedCustomImagery {
    index: usize,
}

/// Action to move the layer at `index` (into `LayerManager::layers()`, which
/// counts from the bottom of the stack) by `delta` places in the drawing
/// order: positive raises it (up the Layers list), negative lowers it.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = layers)]
#[serde(deny_unknown_fields)]
struct MoveLayer {
    index: usize,
    delta: i32,
}

impl MoveLayer {
    /// The Layers list's "Move Up": draw the layer one place higher.
    fn up(index: usize) -> Self {
        MoveLayer { index, delta: 1 }
    }

    /// The Layers list's "Move Down": draw the layer one place lower.
    fn down(index: usize) -> Self {
        MoveLayer { index, delta: -1 }
    }
}

/// Action to delete the layer at `index`. Like every layer action's `index`
/// it counts from the bottom of the stack (see `MoveLayer`).
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = layers)]
#[serde(deny_unknown_fields)]
struct DeleteLayer {
    index: usize,
}

/// Action to set the layer at `index` as the active (editable) layer.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = layers)]
#[serde(deny_unknown_fields)]
struct SetActiveLayer {
    index: usize,
}

/// Action to fit everything the layer at `index` holds in view (the Layers
/// list's menu).
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = layers)]
#[serde(deny_unknown_fields)]
struct ZoomToLayer {
    index: usize,
}

/// Action to select every feature matching a Find `query` (the tag table's
/// right-click menu).
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = tags)]
#[serde(deny_unknown_fields)]
pub(crate) struct FindTagQuery {
    query: String,
}

/// Action to open `url` in the browser (the tag table's wiki and taginfo
/// links).
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = tags)]
#[serde(deny_unknown_fields)]
pub(crate) struct OpenTagUrl {
    url: String,
}

/// Action to toggle the visibility of the layer at `index`.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = layers)]
#[serde(deny_unknown_fields)]
struct ToggleLayerVisibilityAction {
    index: usize,
}

/// Action to lift the protection (locked, do not upload, do not download
/// into) of the layer at `index`, from its context menu.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = layers)]
#[serde(deny_unknown_fields)]
struct ClearLayerProtection {
    index: usize,
}

/// Tilt the map `pitch` degrees from straight down and turn it so the top
/// faces `bearing` degrees from north.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = map)]
#[serde(deny_unknown_fields)]
struct SetCamera {
    pitch: f64,
    bearing: f64,
}

/// Action to run the selection action (see `selection_actions::ACTIONS`)
/// with the given id on the current selection. Carried by the Tools menu and
/// the right-click context menu.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = selection)]
#[serde(deny_unknown_fields)]
struct RunSelectionAction {
    id: SharedString,
}

/// Choose entry `index` of the lane menu last opened by a right-click on a
/// lane (see `MapViewer::lane_menu_plan`).
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = lanes)]
#[serde(deny_unknown_fields)]
struct RunLaneMenuItem {
    index: usize,
}

// Context-menu "Split Way Here": split the right-clicked way at the spot
// remembered in `Dialogs::split_target`, after asking which part keeps the
// way's history.
actions!(osm_gpui, [SplitWayHere]);

// Arm a building-part tool on the selected building (tilted map only; see
// `modes::part_tool`): cut it across its roof, cut it at a height, or draw a
// new part.
actions!(map, [SplitPartAcross, SplitPartAtHeight, AddBuildingPart]);

// Opens the Remote Control consent dialog with an example request, answered
// without effect, so scripts can look at it (the harness runs no listener).
actions!(osm_gpui, [ShowRemoteConsentPreview]);

// Opens Settings on its Editing page (where the Remote Control switches are),
// for scripts; the menu item opens the first page.
actions!(
    osm_gpui,
    [
        OpenSettingsEditing,
        OpenSettingsAppearance,
        OpenSettingsShortcuts,
        OpenSettingsPresets
    ]
);

/// Action to protect the layer at `index` as a request of a web page would
/// (locked, do not upload), so scripts can look at the protection.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = layers)]
#[serde(deny_unknown_fields)]
struct ProtectLayer {
    index: usize,
    #[serde(default)]
    locked: bool,
    #[serde(default)]
    no_upload: bool,
}

/// Action to switch the current `EditMode`.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = mode)]
#[serde(deny_unknown_fields)]
struct SetMode {
    mode: EditMode,
}

/// What a pointer at a given spot would snap onto (see `osm_gpui::snap`):
/// shown as a highlight while it applies, and what a click (Add mode) or
/// drag release (a single node) then does.
#[derive(Clone, Debug, PartialEq)]
enum SnapTarget {
    /// An existing node, reused / merged into.
    Node { id: NodeId, at: LatLon },
    /// A way segment: the node becomes a new vertex at `index + 1`, at `at`,
    /// the nearest point of the segment.
    Way {
        way_id: WayId,
        a: LatLon,
        b: LatLon,
        index: usize,
        at: LatLon,
    },
}

/// Tags used to classify way `way_id` as a snap target: its own, or, for a
/// way with nothing recognisable (an untagged multipolygon member), those of
/// the first classifiable relation that contains it.
fn snap_target_tags(
    editable: &dyn osm_gpui::layers::EditableLayer,
    layer_id: LayerId,
    way_id: WayId,
) -> Tags {
    let tags = editable
        .feature_tags(&osm_gpui::selection::FeatureRef {
            layer_id,
            kind: osm_gpui::selection::FeatureKind::Way,
            id: way_id.get(),
        })
        .unwrap_or_default();
    if osm_gpui::snap::classify(&tags).is_some() {
        return tags;
    }
    editable
        .relations_containing_way(way_id)
        .into_iter()
        .filter_map(|r| editable.relation(r))
        .map(|r| r.tags)
        .find(|t| osm_gpui::snap::classify(t).is_some())
        .unwrap_or(tags)
}

/// The tag sets that decide what node `node` may snap onto: its own tags
/// and those of every way it is part of.
fn snap_node_sources(
    editable: &dyn osm_gpui::layers::EditableLayer,
    layer_id: LayerId,
    node: NodeId,
) -> Vec<Tags> {
    let mut sources = vec![editable
        .feature_tags(&osm_gpui::selection::FeatureRef {
            layer_id,
            kind: osm_gpui::selection::FeatureKind::Node,
            id: node.get(),
        })
        .unwrap_or_default()];
    for way in editable.ways_using_node(node) {
        sources.push(snap_target_tags(editable, layer_id, way));
    }
    sources
}

/// Whether way `way_id` may be snapped onto by something with `sources`
/// tags, given `node` (the node being moved, if any) must not already be in
/// it.
fn snap_way_ok(
    editable: &dyn osm_gpui::layers::EditableLayer,
    layer_id: LayerId,
    sources: &[Tags],
    node: Option<NodeId>,
    way_id: WayId,
) -> bool {
    if let Some(node) = node {
        if editable
            .way_node_ids(way_id)
            .is_some_and(|nodes| nodes.contains(&node))
        {
            return false;
        }
    }
    let refs: Vec<&Tags> = sources.iter().collect();
    osm_gpui::snap::may_snap(&refs, &snap_target_tags(editable, layer_id, way_id))
}

/// Whether existing node `target` may be snapped onto: not the moving node
/// itself, and every way it belongs to must suit `sources`.
fn snap_node_ok(
    editable: &dyn osm_gpui::layers::EditableLayer,
    layer_id: LayerId,
    sources: &[Tags],
    node: Option<NodeId>,
    target: NodeId,
) -> bool {
    if node == Some(target) {
        return false;
    }
    let refs: Vec<&Tags> = sources.iter().collect();
    editable
        .ways_using_node(target)
        .into_iter()
        .all(|w| osm_gpui::snap::may_snap(&refs, &snap_target_tags(editable, layer_id, w)))
}

/// Window-space position to map-area-local, given the height of the chrome
/// (in-window menu bar) above the map. See `MapViewer::window_to_map`.
fn window_to_map_origin(
    position: gpui::Point<gpui::Pixels>,
    top_chrome: gpui::Pixels,
) -> gpui::Point<gpui::Pixels> {
    gpui::point(
        position.x - px(MapViewer::MODE_PANEL_WIDTH),
        position.y - top_chrome,
    )
}

/// Which transform a [`TransformSession`] applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TransformKind {
    Rotate,
    Scale,
}

/// How long a transform's shortcut key must be held before releasing it
/// applies the transform. A shorter tap leaves the transform running (toggle
/// style) until a click, Enter or Escape.
const TRANSFORM_HOLD: std::time::Duration = std::time::Duration::from_millis(250);

/// An interactive Rotate or Scale in progress: the selection's nodes turn
/// (or grow) about their centre as the pointer moves. The nodes are really
/// moved on every pointer move (so the map redraws the true result);
/// `originals` is what a cancel puts back and what the undo step's "before"
/// is.
struct TransformSession {
    kind: TransformKind,
    layer: LayerId,
    /// The nodes being moved with their positions when the session began.
    originals: Vec<(NodeId, osm_gpui::geometry::LatLon)>,
    center: osm_gpui::geometry::LatLon,
    /// The pointer's angle around the centre when the session began; set by
    /// the first pointer move if the pointer position was not known yet.
    /// Rotate only.
    start_angle: Option<f64>,
    /// The pointer's distance from the centre (pixels) when the session
    /// began; set like `start_angle`. Scale only.
    start_distance: Option<f64>,
    /// The rotation currently applied, radians counter-clockwise (map).
    angle: f64,
    /// The scale factor currently applied (1 is unchanged).
    factor: f64,
    /// Whether the pointer has moved since the session began. A click only
    /// commits after that, so the click that picked the action in the context
    /// menu cannot also finish it.
    moved: bool,
    /// The shortcut key that started the session, while it may still be held,
    /// and when it went down. Releasing it after [`TRANSFORM_HOLD`] applies
    /// the transform; a quicker tap hands over to click/Enter/Escape.
    hold: Option<(String, std::time::Instant)>,
    /// Started by holding the Rotate chord (Cmd/Ctrl+Shift): releasing the
    /// chord applies it, and Shift is not a 15 degree snap (it is part of
    /// the chord).
    chord: bool,
}

/// Whether `m` is exactly the Rotate chord: Cmd (macOS) or Ctrl (elsewhere)
/// plus Shift, with no other modifier. This matches JOSM's hold-to-rotate.
fn is_rotate_chord(m: gpui::Modifiers) -> bool {
    let primary = if cfg!(target_os = "macos") {
        m.platform && !m.control
    } else {
        m.control && !m.platform
    };
    primary && m.shift && !m.alt
}

impl TransformSession {
    /// The session's nodes at their current transformed positions, in
    /// `originals` order.
    fn transformed(&self) -> Vec<osm_gpui::geometry::LatLon> {
        let before: Vec<_> = self.originals.iter().map(|&(_, p)| p).collect();
        match self.kind {
            TransformKind::Rotate => {
                osm_gpui::rotate::rotate_points(&before, self.center, self.angle)
            }
            TransformKind::Scale => {
                osm_gpui::scale::scale_points(&before, self.center, self.factor)
            }
        }
    }
}

/// A pointer position as plain f64 pixels.
fn pointer_px(p: gpui::Point<gpui::Pixels>) -> (f64, f64) {
    (f64::from(f32::from(p.x)), f64::from(f32::from(p.y)))
}

/// Request to add a new layer, applied directly to the live `MapViewer` (via
/// `MapViewer::apply_layer_request`) by menu handlers and the custom-imagery
/// dialog's `Submitted` event.
#[derive(Debug, Clone)]
enum LayerRequest {
    OsmCarto,
    Imagery {
        name: String,
        url_template: String,
        min_zoom: Option<u32>,
        max_zoom: Option<u32>,
        attribution: Option<imagery::AttributionInfo>,
        /// Stable id of the source (the ELI id) that imagery offsets are
        /// remembered under; `None` for a custom template.
        imagery_id: Option<String>,
        /// Width of the source's tile images in pixels (256, or 512 for
        /// high-resolution tiles).
        tile_size: u32,
    },
}

/// The full ELI list, filled by `MapViewer::imagery_index_loaded` once the
/// background load finishes; the menus read it.
static IMAGERY_INDEX: OnceLock<Arc<Mutex<Vec<ImageryEntry>>>> = OnceLock::new();

#[derive(Debug, Clone, Copy, PartialEq)]
enum ImageryLoadState {
    Loading,
    Ready,
    Failed,
}

/// Weak handle to the live `MapViewer`, set once when the main window is created. Lets code that
/// only has `&mut App` (menu handlers, `on_window_should_close`) reach the real view.
///
/// Don't route actions dispatched from `MapViewer`'s own window (e.g. `Quit`) through this: the
/// window is checked out of `App` during that dispatch, so `with_map_viewer`/`with_map_viewer_in`
/// silently no-op (see `MapViewer::on_quit`). Use a window-scoped `.on_action` listener for those;
/// reserve this handle for callbacks from outside that dispatch (background tasks, other windows).
pub(crate) static MAP_VIEWER_HANDLE: OnceLock<gpui::WeakEntity<MapViewer>> = OnceLock::new();

/// Messages for saves of the user's state that failed, waiting for the
/// `MapViewer` to show them on its next frame. Saves run on any thread, so the
/// hook only queues.
static SAVE_FAILURE_MESSAGES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn queue_save_failure(label: &str, detail: &str) {
    let what = match label {
        "settings_store" => tr!("error.save_what.settings"),
        "custom_imagery_store" => tr!("error.save_what.custom_imagery"),
        "imagery_offset_store" => tr!("error.save_what.imagery_offsets"),
        "auth" => tr!("error.save_what.login"),
        "secrets" => tr!("error.save_what.secrets"),
        other => SharedString::from(other.to_string()),
    };
    let message = tr!("error.save_failed", what = what, detail = detail);
    SAVE_FAILURE_MESSAGES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(message.to_string());
}

/// Whether the app may write the owner's settings file: not during a
/// `--script` run (the harness keeps changes in memory) and never in a unit
/// test.
pub(crate) fn may_persist_settings() -> bool {
    !cfg!(test) && !script_harness::script_mode()
}

/// Whether any layer of the live `MapViewer` has unsaved changes (queried fresh, not cached). Only
/// call it where `MapViewer`'s window isn't checked out for dispatch, e.g. the
/// `on_window_should_close` hook; see `MAP_VIEWER_HANDLE`.
pub(crate) fn has_unsaved_changes(cx: &App) -> bool {
    MAP_VIEWER_HANDLE
        .get()
        .and_then(|handle| handle.upgrade())
        .map(|view| {
            let view = view.read(cx);
            view.layer_manager
                .layers()
                .iter()
                .filter_map(|l| l.as_osm())
                .any(|l| view.has_unsaved_work(l))
        })
        .unwrap_or(false)
}

/// Run `f` against the live `MapViewer` (via `MAP_VIEWER_HANDLE`), if it
/// still exists. This is the standard way for menu action handlers (which
/// only have `&mut App`) to call an ordinary `MapViewer` method.
pub(crate) fn with_map_viewer(
    cx: &mut App,
    f: impl FnOnce(&mut MapViewer, &mut Context<MapViewer>),
) {
    if let Some(view) = MAP_VIEWER_HANDLE.get().and_then(|h| h.upgrade()) {
        view.update(cx, f);
    }
}

/// Like `with_map_viewer`, but for callers that need `&mut Window` too (e.g.
/// to construct a dialog entity), and which don't already have a `Window` in
/// scope — it looks the window up via the entity's window id.
pub(crate) fn with_map_viewer_in(
    cx: &mut App,
    f: impl FnOnce(&mut MapViewer, &mut Window, &mut Context<MapViewer>),
) {
    if let Some(handle) = MAP_VIEWER_HANDLE.get() {
        // `WeakEntity::update_in` (unlike `Entity::update_in`) only needs
        // `AppContext`, not `VisualContext` — it looks the window up by the
        // entity's window id via `App::with_window`, which is exactly what's
        // needed here since callers only have `&mut App`.
        let _ = handle.update_in(cx, f);
    }
}

// Global idle tracker shared with the script runner
static GLOBAL_IDLE: std::sync::OnceLock<Arc<IdleTracker>> = std::sync::OnceLock::new();

/// Note that background work `wait_idle` should wait for began, or ended.
pub(crate) fn idle_task(started: bool) {
    if let Some(idle) = GLOBAL_IDLE.get() {
        if started {
            idle.task_started();
        } else {
            idle.task_finished();
        }
    }
}

#[derive(Default)]
struct CliArgs {
    script: Option<PathBuf>,
    window_size: Option<(u32, u32)>,
    keep_open: bool,
    /// `--background`: don't activate the app or take keyboard focus when the
    /// window opens, so a scripted run doesn't steal the person's typing.
    background: bool,
    /// UI language for this run, overriding the saved setting.
    language: Option<String>,
    /// Colour theme for this run (`--theme light|dark`); the app otherwise
    /// starts light and does not follow the system appearance.
    theme: Option<gpui_component::ThemeMode>,
    /// API server base URL for this run only (`--api-server dev|primary|ogf|ohm|URL`),
    /// overriding the saved setting. Never written to `settings.json`.
    api_server: Option<String>,
    /// Pause between script ops (`--script-delay-ms N`), so a person can
    /// follow a scripted run on screen.
    script_delay: Option<Duration>,
    /// Keep autosaves in this directory (`--autosave-dir PATH`) and look for
    /// a crashed run's autosaves there. The only way to turn autosave on in
    /// a scripted run, which otherwise never touches any autosave directory.
    autosave_dir: Option<PathBuf>,
    /// `--offline`: a scripted run denies every HTTP request that no fixture
    /// answers. Ignored without `--script`.
    offline: bool,
    /// `--http-fixtures FILE`: URL-routing rules for a scripted run
    /// (see `osm_gpui::http::parse_manifest`).
    http_fixtures: Option<PathBuf>,
    /// `.osm` files to open as layers at startup (positional arguments).
    files: Vec<PathBuf>,
}

fn parse_cli_args() -> CliArgs {
    parse_cli_args_from(std::env::args().skip(1))
}

fn parse_cli_args_from(args: impl IntoIterator<Item = String>) -> CliArgs {
    let mut out = CliArgs::default();
    let mut args = args.into_iter();
    while let Some(a) = args.next() {
        match a.as_str() {
            // Everything after `--` is a file, even if it starts with `-`.
            "--" => out.files.extend(args.by_ref().map(PathBuf::from)),
            "--script" => {
                out.script = Some(PathBuf::from(args.next().expect("--script needs a path")))
            }
            "--window-size" => {
                let v = args.next().expect("--window-size needs WxH");
                let (w, h) = v.split_once('x').expect("--window-size format WxH");
                out.window_size = Some((w.parse().expect("W"), h.parse().expect("H")));
            }
            "--keep-open" => out.keep_open = true,
            "--background" => out.background = true,
            "--language" => {
                out.language = Some(args.next().expect("--language needs a locale tag"))
            }
            "--api-server" => {
                let v = args
                    .next()
                    .expect("--api-server needs dev, primary, ogf, ohm or a URL");
                out.api_server = Some(
                    settings_store::parse_api_server_arg(&v)
                        .expect("--api-server needs dev, primary, ogf, ohm or an http(s) URL"),
                );
            }
            "--autosave-dir" => {
                out.autosave_dir = Some(PathBuf::from(
                    args.next().expect("--autosave-dir needs a directory"),
                ))
            }
            "--offline" => out.offline = true,
            "--http-fixtures" => {
                out.http_fixtures = Some(PathBuf::from(
                    args.next().expect("--http-fixtures needs a file"),
                ))
            }
            "--script-delay-ms" => {
                let v = args.next().expect("--script-delay-ms needs a number");
                out.script_delay = Some(Duration::from_millis(
                    v.parse().expect("--script-delay-ms needs a number"),
                ));
            }
            "--theme" => {
                out.theme = match args.next().as_deref() {
                    Some("light") => Some(gpui_component::ThemeMode::Light),
                    Some("dark") => Some(gpui_component::ThemeMode::Dark),
                    _ => panic!("--theme needs light or dark"),
                }
            }
            other if other.starts_with('-') && other.len() > 1 => {
                eprintln!("ignoring unknown arg: {}", other)
            }
            other => out.files.push(PathBuf::from(other)),
        }
    }
    out
}

/// The features an accepted upload chunk created (their placeholder ids are
/// replaced by server ids) or deleted. Undo steps that name any of them refer
/// to objects that no longer exist under that id, so they are dropped from the
/// history: replaying them would create objects with positive ids, leave a
/// split's uploaded half behind or re-create a deleted object.
pub(crate) fn uploaded_taint(
    layers: &[LayerId],
    chunk: &osm_gpui::layers::diff::LayerDiff,
) -> Vec<osm_gpui::selection::FeatureRef> {
    use osm_gpui::selection::FeatureKind::{Node, Relation, Way};
    let mut ids: Vec<(osm_gpui::selection::FeatureKind, i64)> = Vec::new();
    ids.extend(chunk.created_nodes.iter().map(|n| (Node, n.id.get())));
    ids.extend(chunk.created_ways.iter().map(|w| (Way, w.id.get())));
    ids.extend(
        chunk
            .created_relations
            .iter()
            .map(|r| (Relation, r.id.get())),
    );
    ids.extend(
        chunk
            .deleted_node_ids
            .iter()
            .map(|&(id, _)| (Node, id.get())),
    );
    ids.extend(chunk.deleted_way_ids.iter().map(|&(id, _)| (Way, id.get())));
    ids.extend(
        chunk
            .deleted_relation_ids
            .iter()
            .map(|&(id, _)| (Relation, id.get())),
    );
    layers
        .iter()
        .flat_map(|&layer_id| {
            ids.iter()
                .map(move |&(kind, id)| osm_gpui::selection::FeatureRef { layer_id, kind, id })
        })
        .collect()
}

use osm_gpui::upload_chunks::UploadStop;

/// The numbers shown in the map's debug overlay.
struct DebugStats {
    zoom_level: f64,
    center_lat: f64,
    center_lon: f64,
    osm_objects: usize,
    total_tiles: usize,
    cached_files: usize,
    fps: f32,
}

/// How far an upload got: the number of changesets planned, how many the
/// server accepted, and the id of the last accepted one (0 if none).
struct UploadTally {
    total: usize,
    accepted: usize,
    last_changeset: u64,
}

/// The state of one editor window. Fields touched everywhere (viewport, layers,
/// selection, undo stack, mode) live here directly; the rest is grouped by
/// concern, so a new field goes in the group that owns its concern:
/// - `dialogs`: open modal dialogs and requests to open one (`dialogs.rs`)
/// - `pointer`: mouse, hover, drag and modifier state on the map (`pointer_state.rs`)
/// - `fields_panel`: the Fields section's widgets (`side_panel_state.rs`)
/// - `tag_edit`: in-place Tags table and Members list editing (`side_panel_state.rs`)
/// - `menu_sync`: what the menus were last built from (`menu_sync.rs`)
/// - `notes`, `gps_traces`, `imagery`, `object_history`, `autosave`: the
///   feature modules' own state
struct MapViewer {
    viewport: Viewport,
    layer_manager: LayerManager,
    tile_cache: Arc<Mutex<TileCache>>,
    /// The HTTP client every network feature of this window uses (see
    /// `osm_gpui::http::install_default_client`); cloned into worker tasks.
    http: Arc<dyn osm_gpui::http::HttpClient>,
    first_dataset_fitted: bool,
    /// Views to step back and forward through; see `view_history`.
    view_history: view_history::ViewHistory,
    /// The main window's bounds as last rendered, saved on quit.
    window_bounds: Option<gpui::Bounds<gpui::Pixels>>,
    status_message: Option<(SharedString, Instant)>,
    /// The running download or upload, shown with a spinner in the status
    /// bar until it completes. The worker thread updates the shared state;
    /// a poll task re-renders. Unlike `status_message` it never expires on
    /// its own, and at most one transfer runs at a time.
    transfer: Option<TransferHandle>,
    /// Bumped whenever layer data changes outside the undo stack (upload
    /// reconciliation, layer add/delete); part of `pending_edits`' cache key.
    data_generation: u64,
    /// Cached pending-edit count for the status bar, keyed on
    /// `(undo_stack.revision, data_generation)`.
    pending_edits: Option<((u64, u64), usize)>,
    selected: Vec<osm_gpui::selection::FeatureRef>,
    /// What Copy and Copy Tags set aside, for Paste and Paste Tags.
    clipboards: clipboard_actions::Clipboards,
    frame_times: VecDeque<Instant>,
    show_debug_overlay: bool,
    /// Whether the downloaded-area wash (everything outside the downloaded
    /// bounds dimmed) is drawn. View > Show Downloaded Area; on by default and
    /// not persisted (the settings store holds no other View preferences).
    show_downloaded_area: bool,
    dialogs: dialogs::Dialogs,
    /// Set while a confirmed Delete re-runs, so it isn't asked about again.
    relation_delete_confirmed: bool,
    pointer: pointer_state::PointerState,
    menu_sync: menu_sync::MenuSync,
    /// Autosave and crash recovery for this run; `None` when off (see
    /// `autosave_driver`).
    autosave: Option<autosave_driver::AutosaveState>,
    /// What each data layer's file on disk holds (see `save_ui`).
    file_saves: std::collections::HashMap<LayerId, save_ui::FileSave>,
    /// A Save dialog is open or a file is being written.
    save_in_progress: bool,
    /// The object history view and what was learned from the server's
    /// version history of objects (see `history_actions`).
    object_history: history_actions::HistoryState,
    /// The last few queries run through Find this session, newest first.
    find_history: osm_gpui::search::QueryHistory,
    /// Menu paths of the commands last run from the command palette, newest
    /// first (this session only).
    palette_recent: Vec<SharedString>,
    /// Place search for the command palette: debounce, stale answers and
    /// the rate limit (see `osm_gpui::geocode`).
    place_lookup: osm_gpui::geocode::PlaceLookup,
    /// The mode Find was last used in; the dialog opens with it.
    find_mode: osm_gpui::search::SearchMode,
    /// The side panel's Validation section, once Tools > Validate has run
    /// (see `validation_panel.rs`).
    validation: Option<validation_panel::ValidationPanel>,
    /// Debounce state for automatic downloads (`Settings > Editing`).
    auto_fetch: osm_gpui::auto_fetch::AutoFetch,
    /// Tiles automatic download still has to fetch, nearest the view centre
    /// first; each finished download starts the next.
    auto_fetch_queue: std::collections::VecDeque<GeoBounds>,
    /// What to select (and zoom to) once the download a Remote Control
    /// request started finishes (see `remote_control_ui.rs`).
    remote_pending: Option<remote_control_ui::RemotePending>,
    /// The changeset comment, source and hashtags the latest Remote Control
    /// request suggested, offered in the upload dialog.
    remote_changeset: Option<osm_gpui::remote_control::params::ChangesetHints>,
    /// The changeset comment typed in the upload dialog, kept when the dialog
    /// closes without uploading (Cancel, or Show on a conflict) and put back
    /// when it reopens. Cleared after a successful upload.
    upload_comment_draft: String,
    /// The changeset id of the last upload this session finished (for the
    /// script form of Revert Changeset).
    last_uploaded_changeset: Option<u64>,
    /// The sources text kept when the upload dialog closed without
    /// uploading; `None` means prefill the last uploaded one.
    upload_source_draft: Option<String>,
    /// Set while the upload being prepared or sent is limited to the
    /// selection; `None` uploads everything pending.
    upload_scope: Option<UploadScope>,
    fields_panel: side_panel_state::FieldsState,
    tag_edit: side_panel_state::TagEditState,
    /// Current width of the side panel in pixels (user-resizable).
    side_panel_width: f32,
    /// Height of the picture pane above the map, 0 when none is open.
    viewer_pane_height: f32,
    /// An in-progress drag of the side panel's resize handle: the window x
    /// and panel width at mouse-down.
    side_panel_resize: Option<(f32, f32)>,
    /// Which side-panel accordion sections are expanded.
    side_panel_open: side_panel::OpenSections,
    /// The OSM layers whose Map Features (feature filters) are expanded under
    /// their Layers row.
    layer_filters_open: std::collections::HashSet<LayerId>,
    /// The Junction inspector's chosen approach: `(junction node, arm index)`.
    junction_from: Option<(NodeId, usize)>,
    /// The Lanes editor's chosen lane: `(way, group, lane from the left)`.
    lane_selected: Option<(WayId, osm_gpui::lanes::Group, usize)>,
    /// A parking bay or cycle lane chosen on the map instead of a lane (only
    /// one of the two is set at a time).
    side_selected: Option<(WayId, lanes_view::SideBand)>,
    /// What each entry of the open lane right-click menu does.
    lane_menu_edits: Vec<lanes_view::LaneMenuEdit>,
    /// Access values new lanes start with, one per `Category`, "" for none.
    lane_defaults: [String; 4],
    /// Focus handle for the map area, so it can receive key events (e.g.
    /// Escape to cancel an in-progress move-drag).
    focus_handle: gpui::FocusHandle,
    /// Global undo/redo history of committed data mutations.
    undo_stack: UndoStack,
    /// The current edit mode and the gesture state only that mode has.
    mode_state: modes::ModeState,
    /// How many nodes the next Circle-mode circle gets.
    circle_sides: usize,
    /// Id of the OSM layer that the drawing modes write into, or `None` if
    /// no layer is designated (those modes are disabled then).
    active_layer: Option<LayerId>,
    /// Whether the window has been drawn once, so there is a dispatch tree to
    /// ask whether focus is inside a dialog (see `keep_dialog_focus`).
    drawn_once: bool,
    /// The focus handles of the modal dialogs open at the last render, so the
    /// frame in which they have all closed can tell focus was left in one
    /// (see `refocus_map_after_modals`).
    last_modal_focus: Vec<gpui::FocusHandle>,
    /// The "Adjust imagery offset" mode, while it is on (see
    /// `imagery_offset_ui`).
    offset_adjust: Option<imagery_offset_ui::OffsetAdjust>,
    /// The photo placement mode while it is on (see `photo_overlay_ui`).
    photo_adjust: Option<photo_overlay_ui::PhotoAdjust>,
    /// OSM notes: the Notes layer, the open note, writes (see `notes_ui`).
    notes: notes_ui::NotesState,
    /// A picture shown full size over the window (see `image_viewer`).
    image_viewer: Option<image_viewer::Open>,
    /// The viewer and panel pictures last seen on screen, so one that stops
    /// being shown is dropped from the window's atlas (see
    /// `sweep_retired_images`).
    shown_images: Vec<Arc<gpui::RenderImage>>,
    /// A picture an extension draws itself, shown in the same pane
    /// (see `extensions_canvas`), and pictures of its waiting to be freed.
    extension_canvas: Option<extensions_canvas::CanvasPane>,
    canvas_retired: Vec<Arc<gpui::RenderImage>>,
    /// The to-do list and its side-panel section (see `todo_ui`).
    todo: todo_ui::TodoState,
    /// The live session, if one is open (see `live_session_ui`).
    live: live_session_ui::LiveUi,
    /// The map overlay's answer popup and value counts (see `overlay_ui`).
    overlay: overlay_ui::OverlayState,
    /// Installed extensions, their markers and panel (see `extensions_ui`).
    extensions: extensions_ui::ExtensionsState,
    /// Check for Updates: what the last check found and any install running.
    app_update: app_update::UpdateState,
    /// Downloaded OSM GPS traces (see `gps_traces_ui`).
    gps_traces: gps_traces_ui::GpsTracesState,
    pmtiles: pmtiles_ui::PmtilesState,
}

/// An open selection-actions context menu: the `PopupMenu` entity, where it
/// was opened (window coordinates), and the subscription that clears this
/// state when the menu dismisses itself (Esc, an item chosen, a click out).
struct ContextMenuState {
    menu: gpui::Entity<gpui_component::menu::PopupMenu>,
    position: gpui::Point<gpui::Pixels>,
    _dismiss: gpui::Subscription,
}

/// Which features an inline tag edit targets and the row's original text
/// (used to detect whether the value was actually touched before applying
/// — see `compute_tag_edit_entries`). `original_key`/`original_value` are
/// both empty for the "Add tag" flow.
struct TagEditContext {
    features: Vec<osm_gpui::selection::FeatureRef>,
    original_key: String,
    original_value: String,
    is_add: bool,
}

/// An in-place edit of one tag in the Tags table. Both inputs always exist
/// and are seeded with the row's original text, so committing reads them
/// uniformly; `field` says which of them the table actually shows as an
/// input (`Key` or `Value` for an existing row, `None` for the add row,
/// which shows both).
struct InlineTagEdit {
    ctx: TagEditContext,
    field: osm_gpui::ui::tag_edit::TagEditField,
    key: gpui::Entity<gpui_component::input::InputState>,
    value: gpui::Entity<gpui_component::input::InputState>,
    /// The autocomplete list under whichever input is being typed in.
    suggest: tag_suggest_ui::Dropdown,
}

/// Recorded by a tag cell click or the "Add tag" button; `check_for_pending_tag_edit` builds the
/// inputs from inside a render pass, never a click handler, which the deferred select-all-on-open
/// depends on.
struct PendingTagEditOpen {
    features: Vec<osm_gpui::selection::FeatureRef>,
    original_key: String,
    original_value: String,
    select: osm_gpui::ui::tag_edit::TagEditField,
    is_add: bool,
}

/// One member of a relation, by position: roles can repeat and so can
/// members, so the index is the identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MemberRef {
    layer_id: LayerId,
    relation_id: RelationId,
    index: usize,
}

/// An in-place edit of one member's role in the Members list.
struct RoleEdit {
    member: MemberRef,
    input: gpui::Entity<gpui_component::input::InputState>,
}

/// Every geometry in `required`, once each, in first-seen (best first) order:
/// what a preset picker over several features searches.
fn union_geometries(
    required: &[Vec<osm_gpui::presets::Geometry>],
) -> Vec<osm_gpui::presets::Geometry> {
    let mut union = Vec::new();
    for geometry in required.iter().flatten() {
        if !union.contains(geometry) {
            union.push(*geometry);
        }
    }
    union
}

/// Convert a gpui screen point to the plain `(f32, f32)` pair the pure
/// `interaction` module operates on.
fn to_pt(p: gpui::Point<gpui::Pixels>) -> interaction::Pt {
    (p.x.as_f32(), p.y.as_f32())
}

/// Convert a plain `(f32, f32)` pair back to a gpui screen point (or
/// vector/delta — `gpui::Point<Pixels>` doubles as both).
fn from_pt(p: interaction::Pt) -> gpui::Point<gpui::Pixels> {
    gpui::point(px(p.0), px(p.1))
}

/// Normalize two arbitrary screen points into a `Bounds` with a top-left
/// origin and non-negative size, regardless of drag direction. Thin gpui
/// wrapper around `interaction::normalize_rect`.
fn normalize_rect(
    a: gpui::Point<gpui::Pixels>,
    b: gpui::Point<gpui::Pixels>,
) -> gpui::Bounds<gpui::Pixels> {
    let rect = interaction::normalize_rect(to_pt(a), to_pt(b));
    gpui::Bounds {
        origin: gpui::point(px(rect.x), px(rect.y)),
        size: gpui::size(px(rect.width), px(rect.height)),
    }
}

impl MapViewer {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        // If the map loses focus while Space is held, its key-up goes
        // elsewhere; don't leave the map stuck in pan-drag mode.
        cx.on_blur(&focus_handle, window, |this, _, cx| {
            if this.pointer.space_held {
                this.pointer.space_held = false;
                cx.notify();
            }
        })
        .detach();
        // Reopen where the map was left; scripted runs always use the
        // built-in view so captures are deterministic.
        let start = if script_harness::script_mode() {
            None
        } else {
            settings_store::snapshot()
                .last_map_view
                .and_then(|v| v.validated())
        };
        let (start_center, start_zoom) = start
            .map(|v| (LatLon::new(v.lat, v.lon), v.zoom))
            .unwrap_or((LatLon::new(40.7128, -74.0060), 11.0));
        let viewport = Viewport::new(start_center, start_zoom, gpui::size(px(800.0), px(600.0)));
        // Remember the view on any normal quit.
        cx.on_app_quit(|this, _cx| {
            let LatLon { lat, lon } = this.viewport.center();
            let view = settings_store::MapView {
                lat,
                lon,
                zoom: this.viewport.zoom_level(),
            };
            let persist = may_persist_settings();
            let rect = this.window_bounds.map(|b| settings_store::WindowRect {
                x: b.origin.x.as_f32(),
                y: b.origin.y.as_f32(),
                width: b.size.width.as_f32(),
                height: b.size.height.as_f32(),
            });
            async move {
                if let Some(rect) = rect {
                    if persist && rect.validated(&[]).is_some() {
                        settings_store::set_window_bounds(rect, true);
                    }
                }
                if view.validated().is_some() && persist {
                    settings_store::set_last_map_view(view, true);
                }
            }
        })
        .detach();
        let executor = cx.background_executor().clone();
        // Use the global idle tracker (set before Application::new().run(...))
        let idle = GLOBAL_IDLE.get().cloned().unwrap_or_else(IdleTracker::new);
        let tile_cache = Arc::new(Mutex::new(TileCache::new(executor, idle)));
        let mut layer_manager = LayerManager::new();
        layer_manager.set_default_feature_filters(feature_filters_ui::filters_from_settings());
        // No layers here: the window setup adds OSM Carto (see
        // `add_default_layers`), imagery comes from the menu, and loaded
        // files add their own OSM layer.
        Self {
            viewport,
            layer_manager,
            tile_cache,
            http: osm_gpui::http::default_client(),
            first_dataset_fitted: false,
            view_history: Default::default(),
            window_bounds: None,
            status_message: None,
            transfer: None,
            data_generation: 0,
            pending_edits: None,
            selected: Vec::new(),
            clipboards: Default::default(),
            frame_times: VecDeque::with_capacity(120),
            show_debug_overlay: false,
            show_downloaded_area: true,
            dialogs: Default::default(),
            relation_delete_confirmed: false,
            pointer: Default::default(),
            menu_sync: Default::default(),
            autosave: None,
            file_saves: Default::default(),
            save_in_progress: false,
            object_history: Default::default(),
            find_history: Default::default(),
            palette_recent: Vec::new(),
            place_lookup: Default::default(),
            find_mode: Default::default(),
            validation: None,
            auto_fetch: Default::default(),
            auto_fetch_queue: Default::default(),
            remote_pending: None,
            remote_changeset: None,
            upload_comment_draft: String::new(),
            last_uploaded_changeset: None,
            upload_source_draft: None,
            upload_scope: None,
            fields_panel: Default::default(),
            tag_edit: Default::default(),
            // Scripted runs use the default width, not the user's saved one,
            // so scripts' click coordinates hold on every machine.
            viewer_pane_height: 0.0,
            side_panel_width: osm_gpui::ui::style::initial_side_panel_width(
                settings_store::snapshot()
                    .side_panel_width
                    .filter(|_| !script_harness::script_mode()),
            ),
            side_panel_resize: None,
            side_panel_open: side_panel::OpenSections::default(),
            layer_filters_open: Default::default(),
            junction_from: None,
            lane_selected: None,
            side_selected: None,
            lane_menu_edits: Vec::new(),
            lane_defaults: Default::default(),
            focus_handle,
            undo_stack: UndoStack::default(),
            mode_state: modes::ModeState::fresh(EditMode::Select),
            circle_sides: osm_gpui::circle::DEFAULT_SIDES,
            active_layer: None,
            drawn_once: false,
            last_modal_focus: Vec::new(),
            offset_adjust: None,
            photo_adjust: None,
            notes: Default::default(),
            todo: Default::default(),
            live: Default::default(),
            overlay: Default::default(),
            image_viewer: None,
            shown_images: Vec::new(),
            extension_canvas: None,
            canvas_retired: Vec::new(),
            extensions: Default::default(),
            app_update: Default::default(),
            gps_traces: Default::default(),
            pmtiles: Default::default(),
        }
    }

    /// The view centre and `ImageryLoadState` that `rebuild_menus` needs, for callers outside
    /// `maybe_rebuild_imagery_menu` (e.g. the keybindings-changed handler in `menu.rs`).
    pub(crate) fn imagery_menu_context(&self) -> (LatLon, ImageryLoadState) {
        (self.viewport.center(), self.menu_sync.imagery_load_state)
    }

    /// Whether View > Show Downloaded Area is on (drives its menu checkmark).
    pub(crate) fn shows_downloaded_area(&self) -> bool {
        self.show_downloaded_area
    }

    /// The View checkmarks and Upload's enabled state, as this viewer has them.
    pub(crate) fn menu_toggles(&self) -> menu::MenuToggles {
        menu::MenuToggles {
            show_downloaded_area: self.shows_downloaded_area(),
            show_notes: self.shows_notes(),
            show_todo: self.shows_todo(),
            overlay: osm_gpui::map_overlay::active().and_then(|active| {
                osm_gpui::map_overlay::all()
                    .iter()
                    .position(|o| o.id == active.id)
            }),
            labels: osm_gpui::settings_store::snapshot().label_visibility(),
            lanes: osm_gpui::settings_store::snapshot().show_lanes_on_map,
            can_upload: self.has_uploadable_changes(),
            live: self.live.is_active(),
        }
    }

    /// Load the Editor Layer Index in the background; the viewer is told when
    /// it finishes.
    fn load_imagery_index(&mut self, cx: &mut Context<Self>) {
        let http = self.http.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    imagery::fetch_and_cache(http.as_ref())
                        .map(|body| imagery::parse(&body))
                        .map(|mut entries| {
                            entries.push(imagery::azure_maps_entry());
                            entries.push(imagery::bing::bing_entry());
                            // Sources that need a provider key (Mapbox, ...)
                            // get one from the key server, or are left out.
                            let entries = imagery::api_key::resolve_entries(
                                http.as_ref(),
                                &imagery::api_key::configured_sites(),
                                entries,
                            );
                            // Bing's key buys its tile template, not tiles.
                            imagery::bing::resolve(http.as_ref(), entries)
                        })
                        .map_err(|e| e.to_string())
                })
                .await;
            let _ = this.update(cx, |this, cx| this.imagery_index_loaded(result, cx));
        })
        .detach();
    }

    /// The Editor Layer Index load finished: keep the entries for the menus
    /// and rebuild the Imagery menu.
    fn imagery_index_loaded(
        &mut self,
        result: Result<Vec<ImageryEntry>, String>,
        cx: &mut Context<Self>,
    ) {
        self.menu_sync.imagery_load_state = match result {
            Ok(entries) => {
                eprintln!("imagery: loaded {} ELI entries", entries.len());
                if let Some(index) = IMAGERY_INDEX.get() {
                    // Poison is recovered: the index is replaced whole, so a
                    // panic elsewhere cannot have left it half-written, and
                    // skipping this would leave the Imagery menu empty.
                    *index.lock().unwrap_or_else(|e| e.into_inner()) = entries;
                }
                ImageryLoadState::Ready
            }
            Err(e) => {
                eprintln!("imagery: failed to load ELI: {e}");
                ImageryLoadState::Failed
            }
        };
        self.maybe_rebuild_imagery_menu(cx);
    }

    /// Rebuild the Imagery menu if needed (center moved or load state changed).
    fn maybe_rebuild_imagery_menu(&mut self, cx: &mut Context<Self>) {
        let center = self.viewport.center();

        let current_state = self.menu_sync.imagery_load_state;

        let state_changed = self.menu_sync.last_imagery_load_state != Some(current_state);
        let center_moved = match self.menu_sync.last_menu_center {
            None => true,
            Some(prev) => {
                (prev.lat - center.lat).abs() > 0.5 || (prev.lon - center.lon).abs() > 0.5
            }
        };
        if !state_changed && !center_moved {
            return;
        }
        rebuild_menus(&mut *cx, center, current_state, self.menu_toggles());
        self.menu_sync.last_menu_center = Some(center);
        self.menu_sync.last_imagery_load_state = Some(current_state);
    }

    /// Record the current frame timestamp and return smoothed FPS over the
    /// retained sample window (last ~1s of frames).
    fn tick_fps(&mut self) -> f32 {
        let now = Instant::now();
        self.frame_times.push_back(now);
        while let Some(&front) = self.frame_times.front() {
            if now.duration_since(front) > Duration::from_secs(1) {
                self.frame_times.pop_front();
            } else {
                break;
            }
        }
        while self.frame_times.len() > 120 {
            self.frame_times.pop_front();
        }
        if self.frame_times.len() < 2 {
            return 0.0;
        }
        let span = now
            .duration_since(*self.frame_times.front().unwrap())
            .as_secs_f32();
        if span <= 0.0 {
            0.0
        } else {
            (self.frame_times.len() - 1) as f32 / span
        }
    }

    fn fit_to_osm_data(&mut self, osm_data: &OsmData) {
        if osm_data.nodes.is_empty() {
            return;
        }

        let mut min_lat = f64::INFINITY;
        let mut max_lat = f64::NEG_INFINITY;
        let mut min_lon = f64::INFINITY;
        let mut max_lon = f64::NEG_INFINITY;

        for node in osm_data.nodes.values() {
            min_lat = min_lat.min(node.lat);
            max_lat = max_lat.max(node.lat);
            min_lon = min_lon.min(node.lon);
            max_lon = max_lon.max(node.lon);
        }

        if min_lat != f64::INFINITY {
            let screen_width = self.viewport.transform.screen_size.width.to_f64();
            let screen_height = self.viewport.transform.screen_size.height.to_f64();
            let (center, zoom_level) = osm_gpui::coordinates::fit_bounds_to_viewport(
                GeoBounds::new(min_lat, max_lat, min_lon, max_lon),
                screen_width,
                screen_height,
            );

            self.jump_to(center, zoom_level);
        }
    }

    fn toggle_layer_visibility(&mut self, layer_id: LayerId) {
        if let Some(layer) = self.layer_manager.find_layer_mut(layer_id) {
            let current_visibility = layer.is_visible();
            layer.set_visible(!current_visibility);
        }
    }

    fn reorder_layer(&mut self, from: usize, to: usize) {
        self.layer_manager.move_layer(from, to);
    }

    /// The map's layers in stack order (`LayerManager::draw_plan`), as
    /// children of the map's container, which paints them in order: each
    /// imagery layer's tile elements, and a canvas per run of other layers.
    /// The topmost run is returned rather than built: `render` paints it on
    /// the canvas that carries the overlays (highlights, labels, mode
    /// previews), so the usual imagery-plus-data map has one canvas.
    fn render_map_layers(
        &self,
        show_imagery: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Vec<gpui::AnyElement>, osm_gpui::layers::CanvasRun) {
        use osm_gpui::layers::StackPart;
        let mut parts = self
            .layer_manager
            .render_stack(&self.viewport, show_imagery, window, cx);
        // `render_stack` always ends with a canvas; anything else is kept.
        let top_run = match parts.pop() {
            Some(StackPart::Canvas(run)) => run,
            other => {
                parts.extend(other);
                Default::default()
            }
        };
        let mut children = Vec::new();
        for part in parts {
            match part {
                StackPart::Elements(elements) => children.extend(elements),
                StackPart::Canvas(run) => {
                    let viewport = self.viewport.clone();
                    let entity = cx.entity();
                    let selected = self.selected.clone();
                    let hovered = self.pointer.hovered.filter(|h| !self.selected.contains(h));
                    children.push(
                        canvas(
                            |_, _, _| {},
                            move |bounds, _, window, cx| {
                                let this = entity.read(cx);
                                this.paint_layer_run(&run, &viewport, bounds, window);
                                // The run's labels and icons go on its own
                                // canvas, under any imagery stacked above it.
                                this.layer_manager.render_run_labels(
                                    &run.layers,
                                    &viewport,
                                    bounds,
                                    &selected,
                                    hovered.as_ref(),
                                    osm_gpui::settings_store::snapshot().label_visibility(),
                                    window,
                                    cx,
                                );
                            },
                        )
                        .absolute()
                        .size_full()
                        .into_any_element(),
                    );
                }
            }
        }
        (children, top_run)
    }

    /// Paint one canvas run of the layer stack: the downloaded-area wash if
    /// the run carries it (and it is shown), then the run's layers.
    fn paint_layer_run(
        &self,
        run: &osm_gpui::layers::CanvasRun,
        viewport: &Viewport,
        bounds: Bounds<gpui::Pixels>,
        window: &mut Window,
    ) {
        if run.wash && self.show_downloaded_area {
            self.layer_manager
                .render_all_download_bounds(viewport, bounds, window);
        }
        let fs_layers = osm_gpui::frame_stats::start();
        self.layer_manager
            .render_canvas_run(&run.layers, viewport, bounds, window);
        osm_gpui::frame_stats::lap("layers.canvas", fs_layers);
    }

    fn on_move_layer(&mut self, action: &MoveLayer, _: &mut Window, cx: &mut Context<Self>) {
        let total = self.layer_manager.layers().len();
        let target = action.index as i32 + action.delta;
        if target >= 0 && (target as usize) < total {
            self.reorder_layer(action.index, target as usize);
            cx.notify();
        }
    }

    /// Handle the `DeleteLayer` context-menu action. A layer with unsaved
    /// edits asks first (`show_delete_layer_dialog`); one without (imagery, a
    /// data layer with nothing pending) is removed at once.
    fn on_delete_layer(
        &mut self,
        action: &DeleteLayer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.edits_blocked(cx) {
            return;
        }
        let Some(layer) = self.layer_manager.layers().get(action.index) else {
            return;
        };
        let (id, name) = (layer.id(), layer.name().to_string());
        let pending = Self::unsaved_edit_count(layer.as_ref());
        let at_risk = layer.as_osm().is_some_and(|o| self.has_unsaved_work(o));
        if pending == 0 || !at_risk {
            self.delete_layer_now(id, cx);
            // The layer list's context menu held focus and is gone; without
            // focus in the window the View/Edit menu items have no handler
            // and all grey out.
            window.focus(&self.focus_handle, cx);
        } else {
            self.show_delete_layer_dialog(id, name, pending, window, cx);
        }
    }

    /// The layer's unsaved edits, counted as the status bar's "N unsaved
    /// edits" does (and so the quit warning's `is_modified`).
    fn unsaved_edit_count(layer: &dyn osm_gpui::layers::MapLayer) -> usize {
        let Some(osm) = layer.as_osm().filter(|osm| osm.is_modified()) else {
            return 0;
        };
        let (created, modified, deleted) = osm.diff_for_upload().counts();
        created + modified + deleted
    }

    /// Remove layer `id`, if it still exists, with everything that refers to
    /// it. Deleting is not undoable: the layer and its unsaved edits are gone
    /// for good, so its history goes with it. The layer is looked up by id,
    /// not index, since the list may have changed since a dialog opened.
    fn delete_layer_now(&mut self, id: LayerId, cx: &mut Context<Self>) {
        let Some(index) = self
            .layer_manager
            .layers()
            .iter()
            .position(|l| l.id() == id)
        else {
            return;
        };
        if let Some(removed) = self.layer_manager.remove_at(index) {
            self.forget_layer(removed.id());
            // Its autosave goes with it: the layer's edits are discarded.
            self.autosave_forget_layer(removed.id(), cx);
        }
        self.data_generation += 1;
        cx.notify();
    }

    /// Open the "delete layer with unsaved edits" confirmation, unless one is
    /// already open. Cancel is the default; nothing happens until confirmed.
    fn show_delete_layer_dialog(
        &mut self,
        id: LayerId,
        name: String,
        pending: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialogs.delete_layer_dialog.is_some() {
            return;
        }
        let dialog = cx.new(|cx| {
            osm_gpui::ui::delete_layer_dialog::DeleteLayerDialog::new(id, name, pending, window, cx)
        });
        self.open_dialog(
            |d| &mut d.delete_layer_dialog,
            dialog,
            |this, _entity, event: &osm_gpui::ui::delete_layer_dialog::DialogEvent, cx| {
                use osm_gpui::ui::delete_layer_dialog::DialogEvent;
                if let DialogEvent::Confirmed(id) = event {
                    // An upload may have started while the dialog was
                    // open; the guard applies here as well.
                    if !this.edits_blocked(cx) {
                        this.delete_layer_now(*id, cx);
                    }
                }
                true
            },
            cx,
        );
    }

    /// Drop everything that refers to the just-removed layer `id`: its undo
    /// and redo steps (all of them, see `UndoStack::remove_layer`), the
    /// selection, hover and in-progress gestures, and the active-layer
    /// designation. Returns how many history steps went.
    fn forget_layer(&mut self, id: LayerId) -> usize {
        let removed = self.undo_stack.remove_layer(id);
        self.file_saves.remove(&id);
        let was_active = self.active_layer == Some(id);
        if was_active {
            self.active_layer = None;
            // Mode progress is relative to the active layer.
            self.reset_mode_progress();
        }
        if self.building_reference().is_some_and(|r| r.layer_id == id) {
            self.set_building_reference(None);
        }
        if self.extrude_drag().is_some_and(|d| d.layer == id) {
            self.set_extrude_drag(None);
        }
        if self.fillet_drag().is_some_and(|d| d.layer == id) {
            self.set_fillet_drag(None);
        }
        if self
            .pointer
            .transform_session
            .as_ref()
            .is_some_and(|r| r.layer == id)
        {
            self.pointer.transform_session = None;
        }
        self.pointer.interaction = Interaction::Idle;
        if self.pointer.hovered.is_some_and(|h| h.layer_id == id) {
            self.pointer.hovered = None;
        }
        if self.selected.iter().any(|f| f.layer_id == id) {
            let kept = self
                .selected
                .iter()
                .copied()
                .filter(|f| f.layer_id != id)
                .collect();
            self.set_selection(kept);
        }
        if self
            .fields_panel
            .fields_more_open_for
            .is_some_and(|f| f.layer_id == id)
        {
            self.fields_panel.fields_more_open_for = None;
        }
        // Inline editors aimed at the deleted layer would commit nowhere.
        if self
            .tag_edit
            .tag_inline_edit
            .as_ref()
            .is_some_and(|e| e.ctx.features.iter().any(|f| f.layer_id == id))
        {
            self.tag_edit.tag_inline_edit = None;
        }
        if self
            .tag_edit
            .pending_tag_edit_open
            .as_ref()
            .is_some_and(|p| p.features.iter().any(|f| f.layer_id == id))
        {
            self.tag_edit.pending_tag_edit_open = None;
        }
        if self
            .tag_edit
            .role_edit
            .as_ref()
            .is_some_and(|e| e.member.layer_id == id)
        {
            self.tag_edit.role_edit = None;
        }
        if self
            .tag_edit
            .pending_role_edit_open
            .as_ref()
            .is_some_and(|(m, _)| m.layer_id == id)
        {
            self.tag_edit.pending_role_edit_open = None;
        }
        removed
    }

    /// Handle `FindTagQuery`: select every feature in the active layer that
    /// matches the query.
    fn on_find_tag_query(&mut self, action: &FindTagQuery, _: &mut Window, cx: &mut Context<Self>) {
        let _ = self.apply_find(&action.query, osm_gpui::search::SearchMode::Replace);
        cx.notify();
    }

    fn on_open_tag_url(&mut self, action: &OpenTagUrl, _: &mut Window, cx: &mut Context<Self>) {
        if let Err(e) = open::that(&action.url) {
            self.set_status(tr!(
                "extensions.open_url_failed",
                url = action.url.clone(),
                detail = e.to_string()
            ));
            cx.notify();
        }
    }

    /// Make the OSM layer at `index` the active (editable) layer, which the drawing modes need.
    fn on_set_active_layer(
        &mut self,
        action: &SetActiveLayer,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self
            .layer_manager
            .layers()
            .get(action.index)
            .filter(|l| l.as_editable().is_some())
            .map(|l| l.id())
        {
            self.set_active_layer(id);
            cx.notify();
        }
    }

    /// Edit `id` from now on. A half-drawn feature belongs to the previous
    /// layer, so switching discards it.
    fn set_active_layer(&mut self, id: LayerId) {
        if self.active_layer != Some(id) {
            self.reset_mode_progress();
            self.active_layer = Some(id);
        }
    }

    /// File > New OSM Layer: add an empty data layer and make it active.
    fn on_new_osm_layer(&mut self, _: &NewOsmLayer, _: &mut Window, cx: &mut Context<Self>) {
        self.new_osm_layer(cx);
    }

    fn new_osm_layer(&mut self, cx: &mut Context<Self>) -> LayerId {
        let name = self
            .layer_manager
            .unique_name(&tr!("panel.layers.new_name"));
        let layer_id = self.layer_manager.alloc_id();
        let layer = OsmLayer::new_with_data_styled(
            layer_id,
            name,
            Arc::new(OsmData::default()),
            osm_gpui::style::custom::active_stylesheet(),
        );
        self.layer_manager.add_layer(Box::new(layer));
        self.set_active_layer(layer_id);
        self.data_generation += 1;
        cx.notify();
        layer_id
    }

    /// Handle the `ToggleLayerVisibilityAction` context-menu action: same
    /// effect as clicking the layer row's checkbox.
    fn on_toggle_layer_visibility(
        &mut self,
        action: &ToggleLayerVisibilityAction,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self
            .layer_manager
            .layers()
            .get(action.index)
            .map(|l| l.id())
        {
            self.toggle_layer_visibility(id);
            cx.notify();
        }
    }

    /// Handle the `SetMode` action: switch modes, discarding any
    /// in-progress gesture without committing it.
    fn on_set_mode(&mut self, action: &SetMode, window: &mut Window, cx: &mut Context<Self>) {
        let mode = action.mode;
        // The drawing modes need a layer to write into. The toolbar buttons
        // are disabled in that state; this covers the keyboard and menu paths.
        if mode != EditMode::Select && self.active_layer.is_none() {
            self.set_status(tr!("status.open_data_first"));
            cx.notify();
            return;
        }
        // Picking a tool ends the imagery offset adjustment, keeping it.
        self.finish_offset_adjust(true, window, cx);
        self.finish_photo_adjust(true, window, cx);
        // A lingering message from an earlier action would hide the new
        // mode's hint, which is the guidance needed right after switching.
        self.status_message = None;
        self.switch_to_mode(mode);
        self.pointer.hovered = None;
        self.clear_vertex_preview();
        self.cancel_transform();
        cx.notify();
    }

    /// Discard the current mode's half-finished gesture without committing
    /// it. Paths that invalidate the layer the gesture refers to call this.
    /// A Building session's reference way is not progress and stays.
    pub(crate) fn reset_mode_progress(&mut self) {
        self.mode_state.reset_progress();
    }

    /// Convert a window-space mouse position into map-area-local coordinates, which `Viewport`'s
    /// hit-testing and projection assume. The mode toolbar (`Self::MODE_PANEL_WIDTH`) sits left of
    /// the map and the in-window menu bar (`menu::in_window_menu_enabled`) above it. Painting adds
    /// `bounds.origin` back; this is the input-side counterpart.
    /// Where the map's top-left corner is in the window.
    fn map_origin_in_window(&self) -> gpui::Point<gpui::Pixels> {
        gpui::point(
            px(MapViewer::MODE_PANEL_WIDTH),
            menu::top_chrome_height() + px(self.viewer_pane_height),
        )
    }

    fn window_to_map(&self, position: gpui::Point<gpui::Pixels>) -> gpui::Point<gpui::Pixels> {
        window_to_map_origin(
            position,
            menu::top_chrome_height() + px(self.viewer_pane_height),
        )
    }

    /// The node a press at `position` lands on, if it is not already
    /// selected, with the one-node move target for dragging it.
    fn unselected_node_grab(
        &self,
        position: gpui::Point<gpui::Pixels>,
    ) -> Option<(osm_gpui::selection::FeatureRef, NodeMoveTargets)> {
        let hit = osm_gpui::selection::resolve_hits(
            self.layer_manager.hit_test_all(&self.viewport, position),
        )?;
        if hit.kind != osm_gpui::selection::FeatureKind::Node || self.selected.contains(&hit) {
            return None;
        }
        let at = self
            .layer_manager
            .find_layer(hit.layer_id)?
            .as_editable()?
            .node_lat_lon(NodeId(hit.id))?;
        Some((hit, vec![(hit.layer_id, vec![(NodeId(hit.id), at)])]))
    }

    /// Resolve the current selection into, per owning layer, the set of node
    /// ids to translate: a selected node contributes its own id; a selected
    /// way contributes every one of its member node ids. Each id's current
    /// position is snapshotted for use as the drag's translation anchor.
    fn resolve_move_targets(&self) -> NodeMoveTargets {
        use osm_gpui::selection::FeatureKind;
        use std::collections::{HashMap, HashSet};

        let mut ids_by_layer: HashMap<LayerId, HashSet<NodeId>> = HashMap::new();
        for feat in &self.selected {
            let Some(layer) = self.layer_manager.find_layer(feat.layer_id) else {
                continue;
            };
            let Some(editable) = layer.as_editable() else {
                continue;
            };
            let entry = ids_by_layer.entry(feat.layer_id).or_default();
            match feat.kind {
                FeatureKind::Node => {
                    entry.insert(NodeId(feat.id));
                }
                FeatureKind::Way => {
                    if let Some(node_ids) = editable.way_node_ids(WayId(feat.id)) {
                        entry.extend(node_ids);
                    }
                }
                // A relation has no geometry of its own to drag.
                FeatureKind::Relation => {}
            }
        }

        ids_by_layer
            .into_iter()
            .filter_map(|(layer_id, ids)| {
                let layer = self.layer_manager.find_layer(layer_id)?;
                let editable = layer.as_editable()?;
                let originals: Vec<(NodeId, LatLon)> = ids
                    .into_iter()
                    .filter_map(|id| editable.node_lat_lon(id).map(|at| (id, at)))
                    .collect();
                if originals.is_empty() {
                    None
                } else {
                    Some((layer_id, originals))
                }
            })
            .collect()
    }

    /// Cancel an in-progress move-drag: clears the preview on every affected
    /// layer without mutating any data.
    /// Returns whether a move-drag was actually in progress (and cancelled).
    fn cancel_move_drag(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(targets) = interaction::cancel_move_drag(&mut self.pointer.interaction) else {
            return false;
        };
        self.pointer.vertex_grab = None;
        for (layer_id, _) in &targets {
            if let Some(layer) = self.layer_manager.find_layer_mut(*layer_id) {
                if let Some(editable) = layer.as_editable_mut() {
                    editable.clear_drag_preview();
                }
            }
        }
        cx.notify();
        true
    }

    /// Apply an undo/redo step: `forward = true` reapplies the action's
    /// "after" state (redo), `forward = false` reverts to its "before"
    /// state (undo). Both directions reuse the same commit path as a live
    /// drag, so caches rebuild exactly once per affected layer.
    fn apply_undo_action(&mut self, action: &UndoableAction, forward: bool) {
        // A refused step means the history and the data disagree. There is
        // no way to repair that here, so say so and apply the rest.
        let mut failures = Vec::new();
        action.apply(&mut self.layer_manager, forward, &mut failures);
        for failure in &failures {
            eprintln!(
                "{} of \"{}\" was refused: {failure}",
                if forward { "redo" } else { "undo" },
                action.description()
            );
        }
        // A layer undone back to its server baseline has an empty diff and
        // must stop reporting itself as modified (layer dot, quit warning,
        // delete-layer confirmation).
        for id in action.layers() {
            if let Some(layer) = self
                .layer_manager
                .find_layer_mut(id)
                .and_then(|l| l.as_osm_mut())
            {
                layer.refresh_modified();
            }
        }
    }

    /// Snapshot each of `features`' tags from its owning layer, in the shape
    /// `compute_tag_edit_entries` expects.
    fn feature_tag_snapshots(
        &self,
        features: &[osm_gpui::selection::FeatureRef],
    ) -> Vec<(osm_gpui::selection::FeatureRef, Tags)> {
        features
            .iter()
            .filter_map(|sel| {
                self.layer_manager
                    .find_layer(sel.layer_id)
                    .and_then(|layer| layer.as_editable())
                    .and_then(|editable| editable.feature_tags(sel))
                    .map(|tags| (*sel, tags))
            })
            .collect()
    }

    /// Snapshot every currently-selected feature's tags — see
    /// `feature_tag_snapshots`.
    fn selected_feature_tag_snapshots(&self) -> Vec<(osm_gpui::selection::FeatureRef, Tags)> {
        self.feature_tag_snapshots(&self.selected)
    }

    /// If a cell/button click recorded a pending inline tag edit, build its
    /// inputs now. Called from `Render::render` — never build them directly
    /// from inside a click/action listener: `Window::dispatch_action`
    /// resolves its target in the last *painted* frame, so the deferred
    /// select-all below only reaches the new input when it is created
    /// during the same draw pass that first paints it.
    fn check_for_pending_tag_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_component::input::{InputState, SelectAll};
        use osm_gpui::ui::tag_edit::TagEditField;

        let Some(pending) = self.tag_edit.pending_tag_edit_open.take() else {
            return;
        };
        if self.edits_blocked(cx) {
            return;
        }
        // Finish any edit that is still open: its input doesn't blur when
        // the click that got us here landed on a button.
        self.commit_tag_inline_edit(cx);

        let PendingTagEditOpen {
            features,
            original_key,
            original_value,
            select,
            is_add,
        } = pending;

        let mut new_input = |placeholder: SharedString, text: String| {
            cx.new(|cx| {
                let mut state = InputState::new(window, cx).placeholder(placeholder);
                state.set_value(text, window, cx);
                state
            })
        };
        let key = new_input(tr!("panel.tags.key_placeholder"), original_key.clone());
        let value = new_input(tr!("panel.tags.value_placeholder"), original_value.clone());
        cx.subscribe_in(&key, window, |this, input, event, window, cx| {
            this.on_tag_input_event(TagEditField::Key, input, event, window, cx);
        })
        .detach();
        cx.subscribe_in(&value, window, |this, input, event, window, cx| {
            this.on_tag_input_event(TagEditField::Value, input, event, window, cx);
        })
        .detach();

        let focused = if select == TagEditField::Value {
            &value
        } else {
            &key
        };
        focused.update(cx, |state, cx| state.focus(window, cx));
        if !is_add {
            // Select the existing text so typing replaces it.
            window.on_next_frame(|window, cx| {
                window.dispatch_action(Box::new(SelectAll), cx);
            });
        }

        self.tag_edit.tag_inline_edit = Some(InlineTagEdit {
            ctx: TagEditContext {
                features,
                original_key,
                original_value,
                is_add,
            },
            field: select,
            key,
            value,
            suggest: Default::default(),
        });
        // Have the layers' tag counts ready (in the background) for the
        // first keystroke.
        self.sync_tag_indexes(cx);
        // A new row starts empty: offer suggestions right away. (The input's
        // Focus event can fire before the edit above exists, so don't rely
        // on it.)
        if is_add {
            let first = if select == TagEditField::Value {
                TagEditField::Value
            } else {
                TagEditField::Key
            };
            // A moment after the first paint, so the input's position is
            // known and the list is placed beside it, not over it.
            cx.spawn_in(window, async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(150))
                    .await;
                let _ = this.update_in(cx, |this, window, cx| {
                    if this.tag_edit.tag_inline_edit.is_some() {
                        // Bring the new row into view first, so the list
                        // is placed beside the input where it will be.
                        if this.scroll_tag_input_into_view(first) {
                            cx.notify();
                            cx.spawn_in(window, async move |this, cx| {
                                cx.background_executor()
                                    .timer(std::time::Duration::from_millis(50))
                                    .await;
                                let _ = this.update_in(cx, |this, window, cx| {
                                    if this.tag_edit.tag_inline_edit.is_some() {
                                        this.refresh_tag_suggestions(first, window, cx);
                                    }
                                });
                            })
                            .detach();
                        } else {
                            this.refresh_tag_suggestions(first, window, cx);
                        }
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    /// Move from the key input to the value input of the inline edit. In
    /// the add row, a key the selection already has is an overwrite: say so,
    /// and when every feature that has it agrees on the value, load that
    /// value (selected) so the existing tag can be edited from the keyboard.
    fn move_add_row_to_value(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_component::input::SelectAll;

        let Some(edit) = &self.tag_edit.tag_inline_edit else {
            return;
        };
        let (key_input, value_input) = (edit.key.clone(), edit.value.clone());
        let is_add = edit.ctx.is_add;
        let features = edit.ctx.features.clone();
        self.close_tag_suggestions();

        let key = key_input.read(cx).value().trim().to_string();
        let mut prefill = None;
        if is_add && !key.is_empty() {
            let existing: Vec<String> = self
                .feature_tag_snapshots(&features)
                .iter()
                .filter_map(|(_, tags)| tags.get(&key).map(str::to_string))
                .collect();
            if let Some(first) = existing.first() {
                self.set_status(tr!("status.tag_exists", key = key.as_str()));
                if existing.iter().all(|v| v == first) {
                    prefill = Some(first.clone());
                }
            }
        }

        let has_prefill = prefill.is_some();
        value_input.update(cx, |state, cx| {
            if let Some(text) = prefill {
                state.set_value(text, window, cx);
            }
            state.focus(window, cx);
        });
        if has_prefill {
            window.on_next_frame(|window, cx| {
                window.dispatch_action(Box::new(SelectAll), cx);
            });
        }
        cx.notify();
    }

    /// Tab (`forward`) or Shift-Tab pressed in the inline tag edit's `from`
    /// input: Tab moves from the key to the value and, from the value,
    /// finishes the edit; Shift-Tab moves from the value back to the key.
    pub(crate) fn tag_input_tab(
        &mut self,
        from: osm_gpui::ui::tag_edit::TagEditField,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use osm_gpui::ui::tag_edit::TagEditField;

        let Some(edit) = &self.tag_edit.tag_inline_edit else {
            return;
        };
        match (from, forward) {
            (TagEditField::Key, true) => {
                self.move_add_row_to_value(window, cx);
            }
            (TagEditField::Value, false) => {
                let key = edit.key.clone();
                self.close_tag_suggestions();
                key.update(cx, |state, cx| state.focus(window, cx));
            }
            (TagEditField::Value, true) => {
                self.close_tag_suggestions();
                self.commit_tag_inline_edit(cx);
                window.focus(&self.focus_handle, cx);
            }
            _ => {}
        }
        cx.notify();
    }

    /// React to Enter or loss of focus in one of the inline tag edit's two
    /// inputs (`which`). Enter commits — except in the add row's key input,
    /// where it moves on to the value. Losing focus commits too, so clicking
    /// away keeps what was typed; the add row's key input is the exception
    /// again, since focus normally leaves it for the value input (an empty
    /// key there abandons the row instead).
    fn on_tag_input_event(
        &mut self,
        which: osm_gpui::ui::tag_edit::TagEditField,
        input: &gpui::Entity<gpui_component::input::InputState>,
        event: &gpui_component::input::InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use gpui_component::input::InputEvent;
        use osm_gpui::ui::tag_edit::TagEditField;

        let Some(edit) = &self.tag_edit.tag_inline_edit else {
            return;
        };
        // Ignore late events from an edit that was already committed or
        // cancelled (its inputs outlive it until their subscriptions drop).
        let current = if which == TagEditField::Key {
            &edit.key
        } else {
            &edit.value
        };
        if current != input {
            return;
        }
        let add_row_key = edit.ctx.is_add && which == TagEditField::Key;

        let add_row = edit.ctx.is_add;

        match event {
            // Typing: show matching suggestions under the input.
            InputEvent::Change => {
                self.refresh_tag_suggestions(which, window, cx);
                return;
            }
            // Arriving in a new row's key input: offer the keys that usually
            // go with the feature's main tag (e.g. atm= for amenity=bank).
            InputEvent::Focus if add_row => {
                self.refresh_tag_suggestions(which, window, cx);
                return;
            }
            InputEvent::PressEnter { .. } if add_row_key => {
                self.move_add_row_to_value(window, cx);
            }
            InputEvent::PressEnter { .. } => {
                self.close_tag_suggestions();
                self.commit_tag_inline_edit(cx);
                window.focus(&self.focus_handle, cx);
            }
            InputEvent::Blur if add_row_key => {
                let empty = edit.key.read(cx).value().trim().is_empty();
                self.close_tag_suggestions();
                if empty {
                    self.tag_edit.tag_inline_edit = None;
                }
            }
            // Focus moving between the row's own two inputs (Tab, Shift-Tab)
            // is not leaving the edit.
            InputEvent::Blur
                if gpui::Focusable::focus_handle(edit.key.read(cx), cx).is_focused(window)
                    || gpui::Focusable::focus_handle(edit.value.read(cx), cx)
                        .is_focused(window) =>
            {
                return;
            }
            InputEvent::Blur => {
                self.close_tag_suggestions();
                self.commit_tag_inline_edit(cx);
            }
            _ => return,
        }
        cx.notify();
    }

    /// Apply the open inline tag edit, if any, and close it. An empty key
    /// discards the edit: silently for the add row, with a status message
    /// for an existing row (which would otherwise look like a failed save).
    fn commit_tag_inline_edit(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.tag_edit.tag_inline_edit.take() else {
            return;
        };
        let key = edit.key.read(cx).value().trim().to_string();
        let value = edit.value.read(cx).value().to_string();
        if key.is_empty() {
            if !edit.ctx.is_add {
                self.set_status(tr!("status.tag_needs_key"));
            }
            return;
        }
        self.apply_tag_edit(&edit.ctx, &key, &value);
    }

    /// Abandon the open inline tag edit (Escape) and hand focus back to the
    /// map.
    pub(crate) fn cancel_tag_inline_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tag_edit.tag_inline_edit.take().is_some() {
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    /// Apply a tag edit to the features in `ctx`: compute the per-feature
    /// mutations via `compute_tag_edit_entries`, apply them immediately,
    /// and push one `UndoableAction::SetTags` (skipped entirely if there
    /// were no actual changes).
    fn apply_tag_edit(&mut self, ctx: &TagEditContext, key: &str, value: &str) {
        if self.refuse_edit_during_upload() {
            return;
        }
        let snapshots = self.feature_tag_snapshots(&ctx.features);

        let entries = osm_gpui::selection::compute_tag_edit_entries(
            &snapshots,
            &ctx.original_key,
            &ctx.original_value,
            key,
            value,
            ctx.is_add,
        );
        if entries.is_empty() {
            return;
        }

        let indexed = self.current_tag_index_layers();
        let entries = write_tag_entries(&mut self.layer_manager, entries);
        if entries.is_empty() {
            return;
        }
        self.note_tag_changes(&indexed, &entries);
        self.undo_stack.push(UndoableAction::set_tags(entries));
        self.warn_if_hidden_by_edit(&snapshots);
    }

    /// Delete `key` from every currently-selected feature that has it,
    /// applying immediately and pushing one `UndoableAction::SetTags` (no
    /// dialog involved).
    fn delete_tag(&mut self, key: &str, cx: &mut Context<Self>) {
        if self.refuse_edit_during_upload() {
            return;
        }
        let before = self.selected_feature_tag_snapshots();
        let entries: Vec<_> = before
            .iter()
            .filter_map(|(feature, tags)| {
                tags.iter()
                    .find(|(k, _)| k.as_str() == key)
                    .map(|(_, v)| (*feature, key.to_string(), Some(v.clone()), None))
            })
            .collect();
        if entries.is_empty() {
            return;
        }

        let indexed = self.current_tag_index_layers();
        let entries = write_tag_entries(&mut self.layer_manager, entries);
        if entries.is_empty() {
            return;
        }
        self.note_tag_changes(&indexed, &entries);
        self.undo_stack.push(UndoableAction::set_tags(entries));
        self.warn_if_hidden_by_edit(&before);
        cx.notify();
    }

    /// A copy of relation `relation_id` of `layer_id`, if the layer has it.
    pub(crate) fn relation_of(
        &self,
        layer_id: LayerId,
        relation_id: RelationId,
    ) -> Option<osm_gpui::osm::OsmRelation> {
        self.layer_manager
            .find_layer(layer_id)?
            .as_editable()?
            .relation(relation_id)
    }

    /// Replace the member list of a relation with `after` as one undo step.
    /// Does nothing if the layer has no such relation.
    fn change_relation_members(
        &mut self,
        layer_id: LayerId,
        relation_id: RelationId,
        after: Vec<osm_gpui::osm::OsmMember>,
    ) {
        if self.refuse_edit_during_upload() {
            return;
        }
        let Some(editable) = self
            .layer_manager
            .find_layer_mut(layer_id)
            .and_then(|layer| layer.as_editable_mut())
        else {
            return;
        };
        let Ok(before) = editable.set_relation_members(relation_id, after.clone()) else {
            return;
        };
        self.undo_stack.push(UndoableAction::set_relation_members(
            layer_id,
            relation_id,
            before,
            after,
        ));
    }

    /// Move member `member.index` of a relation by `delta` places.
    pub(crate) fn move_relation_member(&mut self, member: MemberRef, delta: isize) {
        let Some(relation) = self.relation_of(member.layer_id, member.relation_id) else {
            return;
        };
        if let Some(after) =
            osm_gpui::relations::move_member(&relation.members, member.index, delta)
        {
            self.change_relation_members(member.layer_id, member.relation_id, after);
        }
    }

    /// Put the way members of a relation into connected order as one undo
    /// step, or say in the status bar that there is nothing to change.
    pub(crate) fn sort_relation_members(&mut self, layer_id: LayerId, relation_id: RelationId) {
        let Some(relation) = self.relation_of(layer_id, relation_id) else {
            return;
        };
        let Some(editable) = self
            .layer_manager
            .find_layer(layer_id)
            .and_then(|layer| layer.as_editable())
        else {
            return;
        };
        let sorted = osm_gpui::relation_sort::sort_members(&relation.members, &|way| {
            editable.way_node_ids(way)
        });
        if sorted.members == relation.members {
            self.set_status(tr!("relation_sort.already"));
            return;
        }
        let chains = sorted.chains;
        self.change_relation_members(layer_id, relation_id, sorted.members);
        self.set_status(tr_count!("relation_sort.done", chains));
    }

    /// Remove member `member.index` from its relation, or say in the status
    /// bar why that is refused.
    pub(crate) fn remove_relation_member(&mut self, member: MemberRef) {
        let Some(relation) = self.relation_of(member.layer_id, member.relation_id) else {
            return;
        };
        match osm_gpui::relations::remove_member_at(&relation, member.index) {
            Ok(Some(after)) => {
                self.change_relation_members(member.layer_id, member.relation_id, after)
            }
            Ok(None) => {}
            Err(e) => self.set_status(e.remove_message()),
        }
    }

    /// Give member `member.index` the role `role`.
    fn set_relation_member_role(&mut self, member: MemberRef, role: &str) {
        let Some(relation) = self.relation_of(member.layer_id, member.relation_id) else {
            return;
        };
        if let Some(after) =
            osm_gpui::relations::set_member_role(&relation.members, member.index, role)
        {
            self.change_relation_members(member.layer_id, member.relation_id, after);
        }
    }

    /// If a role click recorded a pending edit, build its input now. Called
    /// from `Render::render`, for the reason `check_for_pending_tag_edit`
    /// gives.
    fn check_for_pending_role_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_component::input::{InputState, SelectAll};

        let Some((member, original)) = self.tag_edit.pending_role_edit_open.take() else {
            return;
        };
        if self.edits_blocked(cx) {
            return;
        }
        // Finish any edit that is still open.
        self.commit_role_edit(cx);

        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder(tr!("panel.members.role"));
            state.set_value(original, window, cx);
            state
        });
        cx.subscribe_in(&input, window, |this, input, event, window, cx| {
            this.on_role_input_event(input, event, window, cx);
        })
        .detach();
        input.update(cx, |state, cx| state.focus(window, cx));
        window.on_next_frame(|window, cx| {
            window.dispatch_action(Box::new(SelectAll), cx);
        });
        self.tag_edit.role_edit = Some(RoleEdit { member, input });
        cx.notify();
    }

    /// Enter and loss of focus commit the open role edit.
    fn on_role_input_event(
        &mut self,
        input: &gpui::Entity<gpui_component::input::InputState>,
        event: &gpui_component::input::InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use gpui_component::input::InputEvent;

        // Ignore late events from an edit that was already finished.
        if self.tag_edit.role_edit.as_ref().map(|edit| &edit.input) != Some(input) {
            return;
        }
        match event {
            InputEvent::PressEnter { .. } => {
                self.commit_role_edit(cx);
                window.focus(&self.focus_handle, cx);
            }
            InputEvent::Blur => self.commit_role_edit(cx),
            _ => return,
        }
        cx.notify();
    }

    /// Apply the open role edit, if any, and close it. An empty role is a
    /// valid role.
    fn commit_role_edit(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.tag_edit.role_edit.take() else {
            return;
        };
        let role = edit.input.read(cx).value().trim().to_string();
        self.set_relation_member_role(edit.member, &role);
    }

    /// Abandon the open role edit (Escape) and hand focus back to the map.
    pub(crate) fn cancel_role_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tag_edit.role_edit.take().is_some() {
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    /// Delete every currently-selected feature (Delete/Backspace key, and
    /// Edit > Delete). Runs the "delete" entry of the selection-action table;
    /// silent when nothing is selected, so a stray key press doesn't flash a
    /// status message. Node deletion is refused per feature if the node is
    /// still referenced by a way (see `OsmLayer::delete_feature`).
    fn delete_selected_features(&mut self, cx: &mut Context<Self>) {
        if self.selected.is_empty() {
            return;
        }
        self.run_selection_action("delete", cx);
    }

    /// Run the selection action `id` on the current selection: refuse it
    /// during an upload if it edits, check it is applicable (else show why in
    /// the status bar), carry it out as its `Run` says, and record the result
    /// as a single undo step. Every entry point (menus, shortcuts, the context
    /// menu) ends here, so this is the one place the upload guard lives.
    fn run_selection_action(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(action) = selection_actions::find(id) else {
            return;
        };
        if action.run.edits() && self.edits_blocked(cx) {
            return;
        }
        // A rotation in progress owns the selection until it is applied or
        // cancelled (Enter, click, Escape).
        if self.pointer.transform_session.is_some() {
            return;
        }
        let env = selection_actions::ActionEnv {
            selection: &self.selected,
            active_layer: self.active_layer,
            layers: &self.layer_manager,
            clipboards: &self.clipboards,
            todo: &self.todo.list,
        };
        if !(action.is_applicable)(&env) {
            let why = action.why_not(&env);
            self.set_status(why);
            cx.notify();
            return;
        }
        // Deleting features that belong to relations changes those relations:
        // ask first (once confirmed, the action comes back with the flag set).
        if !self.relation_delete_confirmed {
            let names = selection_actions::relations_to_confirm(
                id,
                &self.layer_manager,
                &self.selected,
                self.active_layer,
            );
            if !names.is_empty() {
                self.dialogs
                    .request(dialogs::PendingOpen::ConfirmRelationDelete(
                        action.id, names,
                    ));
                cx.notify();
                return;
            }
        }
        match action.run {
            selection_actions::Run::Apply(apply) => {
                let result = apply(&mut self.layer_manager, &self.selected, self.active_layer);
                self.finish_selection_action(result);
            }
            selection_actions::Run::TagClipboard(apply) => {
                let before = self.selected_feature_tag_snapshots();
                let result = apply(
                    &mut self.layer_manager,
                    &self.selected,
                    self.active_layer,
                    &mut self.clipboards,
                );
                self.finish_selection_action(result);
                // Paste Tags can retag many features; Copy Tags changes none.
                self.warn_if_hidden_by_edit(&before);
            }
            selection_actions::Run::Clipboard(op) => self.run_clipboard_op(op, cx),
            selection_actions::Run::Dialog(dialog) => match dialog {
                // `render` opens the dialog (it needs the window); the answer
                // comes back through `add_selection_to_relation` or
                // `create_parallel_ways`.
                selection_actions::Dialog::RelationPicker => {
                    self.dialogs.request(dialogs::PendingOpen::RelationPicker)
                }
                selection_actions::Dialog::ParallelOffset => {
                    self.dialogs.request(dialogs::PendingOpen::Parallel)
                }
                selection_actions::Dialog::TerraceParts => {
                    self.dialogs.request(dialogs::PendingOpen::Terrace)
                }
            },
            selection_actions::Run::Todo(op) => match op {
                selection_actions::TodoOp::Add => self.add_selection_to_todo(cx),
                selection_actions::TodoOp::Done => self.mark_selection_todo_done(cx),
            },
            selection_actions::Run::Interactive(interactive) => {
                self.start_transform(match interactive {
                    selection_actions::Interactive::Rotate => TransformKind::Rotate,
                    selection_actions::Interactive::Scale => TransformKind::Scale,
                })
            }
        }
        cx.notify();
    }

    /// Start an interactive Rotate or Scale of the selection: the nodes of
    /// the selected nodes and ways turn around (or grow away from) their mean
    /// position as the pointer circles (or leaves) it; Shift snaps. A click or
    /// Enter applies it as one undo step; Escape puts everything back.
    fn start_transform(&mut self, kind: TransformKind) {
        let Some(layer) = self.active_layer else {
            return;
        };
        let Some(editable) = self
            .layer_manager
            .find_layer(layer)
            .and_then(|l| l.as_editable())
        else {
            return;
        };
        let originals = selection_actions::rotatable_nodes(editable, layer, &self.selected);
        let points: Vec<_> = originals.iter().map(|&(_, p)| p).collect();
        if !osm_gpui::rotate::can_rotate(&points) {
            self.set_status(tr!("action.rotate.hint"));
            return;
        }
        let Some(center) = osm_gpui::rotate::center(&points) else {
            return;
        };
        let center_px = self.rotate_center_px(center);
        let start_angle = self
            .pointer
            .last_mouse_pos
            .map(|p| osm_gpui::rotate::pointer_angle(center_px, pointer_px(p)));
        let start_distance = self
            .pointer
            .last_mouse_pos
            .map(|p| osm_gpui::scale::pointer_distance(center_px, pointer_px(p)));
        self.status_message = None;
        self.pointer.transform_session = Some(TransformSession {
            kind,
            layer,
            originals,
            center,
            start_angle,
            start_distance,
            angle: 0.0,
            factor: 1.0,
            moved: false,
            hold: None,
            chord: false,
        });
    }

    /// The rotation centre in map pixels under the current viewport.
    fn rotate_center_px(&self, center: osm_gpui::geometry::LatLon) -> (f64, f64) {
        pointer_px(self.viewport.geo_to_screen(center))
    }

    /// Move the nodes of the transform in progress to follow the pointer.
    fn update_transform(&mut self, pointer: gpui::Point<gpui::Pixels>, snap: bool) {
        match self.pointer.transform_session.as_ref().map(|t| t.kind) {
            Some(TransformKind::Rotate) => {
                let chord = self
                    .pointer
                    .transform_session
                    .as_ref()
                    .is_some_and(|t| t.chord);
                self.update_rotate(pointer, snap && !chord)
            }
            Some(TransformKind::Scale) => self.update_scale(pointer, snap),
            None => {}
        }
    }

    /// Grow or shrink the nodes of the Scale in progress to follow the
    /// pointer's distance from the centre.
    fn update_scale(&mut self, pointer: gpui::Point<gpui::Pixels>, snap: bool) {
        let Some(session) = self.pointer.transform_session.as_ref() else {
            return;
        };
        let now = osm_gpui::scale::pointer_distance(
            self.rotate_center_px(session.center),
            pointer_px(pointer),
        );
        let Some(session) = self.pointer.transform_session.as_mut() else {
            return;
        };
        let start = *session.start_distance.get_or_insert(now);
        let mut factor = osm_gpui::scale::factor_for_pointer(start, now);
        if snap {
            factor = osm_gpui::scale::snap_factor(factor);
        }
        session.moved = true;
        session.factor = factor;
        self.apply_transform();
    }

    /// Turn the nodes of the Rotate in progress to follow the pointer.
    fn update_rotate(&mut self, pointer: gpui::Point<gpui::Pixels>, snap: bool) {
        let Some(session) = self.pointer.transform_session.as_ref() else {
            return;
        };
        let now = osm_gpui::rotate::pointer_angle(
            self.rotate_center_px(session.center),
            pointer_px(pointer),
        );
        let Some(session) = self.pointer.transform_session.as_mut() else {
            return;
        };
        let start = *session.start_angle.get_or_insert(now);
        let mut angle = osm_gpui::rotate::rotation_for_pointer(start, now);
        if snap {
            angle = osm_gpui::rotate::snap_angle(angle, osm_gpui::rotate::SNAP_STEP_DEG);
        }
        session.moved = true;
        session.angle = angle;
        self.apply_transform();
    }

    /// Move the session's nodes to `originals` transformed by the session.
    fn apply_transform(&mut self) {
        let Some(session) = self.pointer.transform_session.as_ref() else {
            return;
        };
        let after = session.transformed();
        let moves: Vec<(NodeId, LatLon)> = session
            .originals
            .iter()
            .zip(&after)
            .map(|(&(id, _), &a)| (id, a))
            .collect();
        let layer = session.layer;
        if let Some(editable) = self
            .layer_manager
            .find_layer_mut(layer)
            .and_then(|l| l.as_editable_mut())
        {
            if let Err(e) = editable.commit_node_moves(&moves) {
                eprintln!("rotating nodes was refused: {e}");
            }
        }
    }

    /// The Rotate in progress, in degrees clockwise as the user sees it.
    #[cfg(test)]
    fn rotate_degrees(&self) -> Option<f64> {
        self.pointer
            .transform_session
            .as_ref()
            .map(|s| -s.angle.to_degrees())
    }

    /// What the status bar says while a Rotate or Scale is in progress.
    fn transform_status(&self) -> Option<SharedString> {
        let session = self.pointer.transform_session.as_ref()?;
        Some(match session.kind {
            TransformKind::Rotate => tr!(
                "action.rotate.status",
                degrees = format!("{:.0}", -session.angle.to_degrees())
            ),
            TransformKind::Scale => tr!(
                "action.scale.status",
                percent = format!("{:.0}", session.factor * 100.0)
            ),
        })
    }

    /// A key was released: if it started the transform in progress and was
    /// held long enough, apply the transform (hold-to-transform). A quick tap
    /// leaves it running until a click, Enter or Escape (toggle).
    pub(crate) fn transform_key_released(&mut self, key: &str) -> bool {
        let Some(session) = self.pointer.transform_session.as_mut() else {
            return false;
        };
        let Some((_, since)) = session.hold.take_if(|(k, _)| k == key) else {
            return false;
        };
        if since.elapsed() >= TRANSFORM_HOLD {
            self.finish_transform();
        }
        true
    }

    /// Abandon the Rotate or Scale in progress, putting the nodes back. Returns
    /// whether there was one.
    fn cancel_transform(&mut self) -> bool {
        let Some(session) = self.pointer.transform_session.as_mut() else {
            return false;
        };
        session.angle = 0.0;
        session.factor = 1.0;
        self.apply_transform();
        if let Some(session) = self.pointer.transform_session.take() {
            if let Some(layer) = self
                .layer_manager
                .find_layer_mut(session.layer)
                .and_then(|l| l.as_osm_mut())
            {
                layer.refresh_modified();
            }
        }
        true
    }

    /// Apply the Rotate or Scale in progress as one undo step.
    fn finish_transform(&mut self) {
        let Some(session) = self.pointer.transform_session.take() else {
            return;
        };
        let done_status = match session.kind {
            TransformKind::Rotate => tr!(
                "action.rotate.done",
                degrees = format!("{:.0}", -session.angle.to_degrees())
            ),
            TransformKind::Scale => tr!(
                "action.scale.done",
                percent = format!("{:.0}", session.factor * 100.0)
            ),
        };
        let history_label = match session.kind {
            TransformKind::Rotate => tr!("history.rotated"),
            TransformKind::Scale => tr!("history.scaled"),
        };
        let after = session.transformed();
        let entries: Vec<NodeMoveUndoEntry> = session
            .originals
            .iter()
            .zip(&after)
            .filter(|((_, b), a)| b != *a)
            .map(|(&(id, b), &a)| (id, b, a))
            .collect();
        if entries.is_empty() {
            if let Some(layer) = self
                .layer_manager
                .find_layer_mut(session.layer)
                .and_then(|l| l.as_osm_mut())
            {
                layer.refresh_modified();
            }
            return;
        }
        self.undo_stack.push(UndoableAction::Batch {
            label: history_label.to_string(),
            actions: vec![UndoableAction::move_nodes(
                vec![(session.layer, entries)],
                None,
            )],
        });
        self.set_status(done_status);
    }

    /// Record what a selection action produced: its undo step, selection
    /// change and status message, or the reason it refused.
    fn finish_selection_action(
        &mut self,
        result: Result<selection_actions::ActionOutcome, String>,
    ) {
        match result {
            Ok(outcome) => {
                if let Some(undo) = outcome.undo {
                    self.undo_stack.push(undo);
                }
                if outcome.clear_selection {
                    self.set_selection(Vec::new());
                }
                if let Some(selection) = outcome.select {
                    self.set_selection(selection);
                }
                if let Some(from) = outcome.continue_way {
                    self.continue_way_in_add_mode(from);
                }
                self.set_status(outcome.status);
            }
            Err(message) => self.set_status(message),
        }
    }

    /// Open `dialog` in `slot` and wire its events: `on_event` handles each
    /// one and returns whether the dialog is done, which clears the slot.
    fn open_dialog<D, E>(
        &mut self,
        slot: fn(&mut dialogs::Dialogs) -> &mut Option<Entity<D>>,
        dialog: Entity<D>,
        on_event: impl Fn(&mut Self, &Entity<D>, &E, &mut Context<Self>) -> bool + 'static,
        cx: &mut Context<Self>,
    ) where
        D: gpui::EventEmitter<E> + 'static,
        E: 'static,
    {
        cx.subscribe(&dialog, move |this: &mut Self, entity, event: &E, cx| {
            if on_event(this, &entity, event, cx) {
                *slot(&mut this.dialogs) = None;
                cx.notify();
            }
        })
        .detach();
        *slot(&mut self.dialogs) = Some(dialog);
        cx.notify();
    }

    /// Open every dialog asked for since the last frame. Called from
    /// `Render::render`, as the dialogs need the window.
    fn open_pending_dialogs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use dialogs::PendingOpen;
        for open in std::mem::take(&mut self.dialogs.pending_opens) {
            match open {
                PendingOpen::RelationPicker => self.open_relation_picker(window, cx),
                PendingOpen::Parallel => self.open_parallel_dialog(window, cx),
                PendingOpen::Terrace => self.open_terrace_dialog(window, cx),
                PendingOpen::Revert(answer) => self.open_revert_dialog(answer, window, cx),
                PendingOpen::JoinLive(initial) => self.open_join_live_dialog(initial, window, cx),
                PendingOpen::DownloadObject(answer) => {
                    self.open_download_object_dialog(answer, window, cx)
                }
                PendingOpen::Notice(title, message) => self.open_notice(title, message, window, cx),
                PendingOpen::ConfirmRelationDelete(action, names) => {
                    self.open_relation_delete_confirm(action, names, window, cx)
                }
            }
        }
    }

    /// Open the "Add to Relation" picker, listing the relations of the
    /// active layer.
    fn open_relation_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use osm_gpui::ui::relation_picker_dialog::{DialogEvent, RelationPickerDialog};

        if self.dialogs.relation_picker_dialog.is_some() {
            return;
        }
        let Some(editable) = self
            .active_layer
            .and_then(|id| self.layer_manager.find_layer(id))
            .and_then(|layer| layer.as_editable())
        else {
            return;
        };
        let relations: Vec<osm_gpui::osm::OsmRelation> = editable
            .relation_ids()
            .into_iter()
            .filter_map(|id| editable.relation(id))
            .collect();
        let choices = osm_gpui::relations::relation_choices(&relations);
        let dialog = cx.new(|cx| RelationPickerDialog::new(choices, window, cx));
        self.open_dialog(
            |d| &mut d.relation_picker_dialog,
            dialog,
            |this, _, event: &DialogEvent, _| {
                if let DialogEvent::Submitted(relation_id) = event {
                    this.add_selection_to_relation(*relation_id);
                }
                true
            },
            cx,
        );
    }

    /// Open the "Create Parallel Way" dialog.
    fn open_parallel_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use osm_gpui::ui::parallel_dialog::{DialogEvent, ParallelDialog};

        if self.dialogs.parallel_dialog.is_some() {
            return;
        }
        let initial = self.dialogs.parallel_params;
        let dialog = cx.new(|cx| ParallelDialog::new(initial, window, cx));
        self.open_dialog(
            |d| &mut d.parallel_dialog,
            dialog,
            |this, _, event: &DialogEvent, _| {
                if let DialogEvent::Submitted(params) = event {
                    this.dialogs.parallel_params = *params;
                    this.create_parallel_ways(*params);
                }
                true
            },
            cx,
        );
    }

    /// Open the "Terrace" dialog.
    fn open_terrace_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use osm_gpui::ui::terrace_dialog::{DialogEvent, TerraceDialog};

        if self.dialogs.terrace_dialog.is_some() {
            return;
        }
        let initial = match self.dialogs.terrace_parts {
            0 => 4,
            parts => parts,
        };
        let dialog = cx.new(|cx| TerraceDialog::new(initial, window, cx));
        self.open_dialog(
            |d| &mut d.terrace_dialog,
            dialog,
            |this, _, event: &DialogEvent, _| {
                if let DialogEvent::Submitted(parts) = event {
                    this.dialogs.terrace_parts = *parts;
                    this.create_terrace(*parts);
                }
                true
            },
            cx,
        );
    }

    /// Cut the selected four-cornered areas into `parts` parts as one undo
    /// step (the dialog's answer).
    fn create_terrace(&mut self, parts: usize) {
        if self.refuse_edit_during_upload() {
            return;
        }
        let result = selection_actions::create_terrace(
            &mut self.layer_manager,
            &self.selected,
            self.active_layer,
            parts,
        );
        self.finish_selection_action(result);
    }

    /// Create the parallel copies of the selected ways as one undo step (the
    /// dialog's answer).
    fn create_parallel_ways(&mut self, params: osm_gpui::parallel::ParallelParams) {
        if self.refuse_edit_during_upload() {
            return;
        }
        let result = selection_actions::create_parallel_ways(
            &mut self.layer_manager,
            &self.selected,
            self.active_layer,
            params,
        );
        self.finish_selection_action(result);
    }

    /// Append the selected nodes and ways to relation `relation_id` as one
    /// undo step (the picker's choice).
    fn add_selection_to_relation(&mut self, relation_id: RelationId) {
        if self.refuse_edit_during_upload() {
            return;
        }
        let result = selection_actions::add_to_relation(
            &mut self.layer_manager,
            &self.selected,
            self.active_layer,
            relation_id,
        );
        self.finish_selection_action(result);
    }

    /// Menu bar (Tools) and context menu entry point for the selection
    /// actions. Registered window-scoped on the root element in `render`.
    fn on_run_selection_action(
        &mut self,
        action: &RunSelectionAction,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.run_selection_action(&action.id, cx);
    }

    /// Lane right-click menu entry.
    fn on_run_lane_menu_item(
        &mut self,
        action: &RunLaneMenuItem,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.run_lane_menu_item(action.index);
        cx.notify();
    }

    /// Switch to Add mode already drawing the existing way `from.way_id`:
    /// the next click attaches a node next to `from.from_node` (before the
    /// way's first node if `from.at_start`), as if the user had just placed
    /// that end node while drawing.
    fn continue_way_in_add_mode(&mut self, from: osm_gpui::topology::Continuation) {
        self.enter_mode(EditMode::Add);
        self.pointer.hovered = None;
        self.clear_vertex_preview();
        self.set_add_progress(Some(AddProgress {
            way_id: Some(WayId(from.way_id)),
            last_node_id: NodeId(from.from_node),
            at_start: from.at_start,
        }));
    }

    /// Replace the selection, resetting the Fields section's per-feature
    /// editing state so nothing from the previous selection leaks through.
    fn set_selection(&mut self, selection: Vec<osm_gpui::selection::FeatureRef>) {
        self.selected = selection;
        // The Members list belongs to the selected relation.
        self.tag_edit.role_edit = None;
        self.tag_edit.pending_role_edit_open = None;
        self.tag_edit.members_show_all = false;
        self.fields_panel.fields_text_inputs.clear();
        self.fields_panel.fields_text_subscribed.clear();
        self.fields_panel.fields_open_combo = None;
        self.fields_panel.fields_promoted_more_fields.clear();
    }

    /// Select relation `id` of `layer_id` on its own (relations can't be
    /// clicked on the map; this is the side panel's way in).
    pub(crate) fn select_relation(&mut self, layer_id: LayerId, id: RelationId) {
        self.set_selection(vec![osm_gpui::selection::FeatureRef {
            layer_id,
            kind: osm_gpui::selection::FeatureKind::Relation,
            id: id.get(),
        }]);
    }

    /// Edit > Select All: every node, way and relation in the active layer.
    fn on_select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        let all = self
            .active_layer
            .and_then(|id| self.layer_manager.find_layer(id))
            .and_then(|layer| layer.as_editable())
            .map(|editable| editable.all_features())
            .unwrap_or_default();
        self.set_selection(all);
        cx.notify();
    }

    fn on_deselect_all(&mut self, _: &DeselectAll, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected.is_empty() {
            self.set_selection(Vec::new());
            cx.notify();
        }
    }

    /// Run `query` over the active data layer: every match, in `all_features`
    /// order. `None` when there is no data layer to search.
    fn search_active_layer(
        &self,
        query: &osm_gpui::search::Query,
        only_selected: bool,
    ) -> Option<Vec<osm_gpui::selection::FeatureRef>> {
        let layer_id = self.active_layer?;
        let editable = self.layer_manager.find_layer(layer_id)?.as_editable()?;
        let selected: std::collections::HashSet<_> = self
            .selected
            .iter()
            .filter(|f| f.layer_id == layer_id)
            .map(|f| (f.kind, f.id))
            .collect();
        let view = Some(self.viewport.visible_bounds());
        Some(editable.search_features(query, &selected, only_selected, view))
    }

    /// How many features `text` matches in the active layer, as the Find
    /// dialog's live count (`None` if it does not parse or there is no layer).
    fn find_match_count(&self, text: &str, mode: osm_gpui::search::SearchMode) -> Option<usize> {
        let query = osm_gpui::search::parse(text).ok()?;
        self.search_active_layer(
            &query,
            mode == osm_gpui::search::SearchMode::FindInSelection,
        )
        .map(|found| found.len())
    }

    /// Whether any selected feature is (partly) inside the map view.
    fn selection_in_view(&self) -> bool {
        let Ok(in_view) = osm_gpui::search::parse("inview") else {
            return false;
        };
        self.search_active_layer(&in_view, true)
            .is_some_and(|found| !found.is_empty())
    }

    /// Apply a Find query in `mode`: the selection becomes the result
    /// combined with the old selection as the mode says, the status bar
    /// reports it, and the view moves only if nothing selected is in view.
    /// Returns how many features matched, or why the query did not parse.
    fn apply_find(
        &mut self,
        text: &str,
        mode: osm_gpui::search::SearchMode,
    ) -> Result<usize, osm_gpui::search::ParseError> {
        use osm_gpui::search::SearchMode;

        let query = osm_gpui::search::parse(text)?;
        let Some(found) = self.search_active_layer(&query, mode == SearchMode::FindInSelection)
        else {
            self.set_status(tr!("status.find_no_layer"));
            return Ok(0);
        };
        let next = osm_gpui::search::combine(mode, &self.selected, &found);
        self.set_selection(next);
        if found.is_empty() {
            self.set_status(tr!("status.find_no_matches"));
        } else {
            self.set_status(tr_count!("status.find_selected", self.selected.len()));
            if !self.selected.is_empty() && !self.selection_in_view() {
                let selected = self.selected.clone();
                self.fit_to_features(&selected);
            }
        }
        Ok(found.len())
    }

    /// Open the command palette (Cmd/Ctrl-Shift-P) over every menu command.
    /// Pressing the shortcut again closes it.
    fn on_show_command_palette(
        &mut self,
        _: &ShowCommandPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_command_palette(false, window, cx);
    }

    /// View > Go to Place…: the command palette in place mode, where the
    /// text typed is searched for as a place (or read as a position) on
    /// Enter. Pressing the shortcut again closes it.
    fn on_go_to_place(&mut self, _: &GoToPlace, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_command_palette(true, window, cx);
    }

    /// Open the command palette, in place mode when `places_only`, or close
    /// it when it is open.
    fn toggle_command_palette(
        &mut self,
        places_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialogs.command_palette.take().is_some() {
            self.place_lookup.cancel();
            window.focus(&self.focus_handle, cx);
            cx.notify();
            return;
        }
        if self.any_dialog_open(cx) {
            return;
        }
        let (entries, recent, options) = if places_only {
            let options = osm_gpui::ui::command_palette::PaletteOptions {
                place_service: Some(
                    osm_gpui::geocode::service_host(&Self::place_search_base()).into(),
                ),
                places_only: true,
                ..Default::default()
            };
            (Vec::new(), Vec::new(), options)
        } else {
            let (center, state) = self.imagery_menu_context();
            let entries = crate::menu::palette_entries(cx, center, state, self.menu_toggles());
            (entries, self.palette_recent.clone(), self.palette_options())
        };
        let palette = cx.new(|cx| {
            osm_gpui::ui::command_palette::CommandPalette::new_with(
                entries, recent, options, window, cx,
            )
        });
        cx.subscribe_in(
            &palette,
            window,
            |this: &mut Self,
             palette,
             event: &osm_gpui::ui::command_palette::PaletteEvent,
             window,
             cx| {
                use osm_gpui::ui::command_palette::PaletteEvent;
                if let PaletteEvent::QueryChanged { query } = event {
                    this.palette_query_changed(palette, query, cx);
                    return;
                }
                if let PaletteEvent::SearchPlaces { query } = event {
                    this.palette_search_places(palette, query, cx);
                    return;
                }
                // Close first and hand focus back to the map: the command
                // is dispatched from the focused element, so it must find
                // the map viewer's own handlers.
                this.dialogs.command_palette = None;
                this.place_lookup.cancel();
                window.focus(&this.focus_handle, cx);
                match event {
                    PaletteEvent::Run { action, path } => {
                        this.palette_recent.retain(|p| p != path);
                        this.palette_recent.insert(0, path.clone());
                        this.palette_recent.truncate(8);
                        window.dispatch_action(action.boxed_clone(), cx);
                    }
                    PaletteEvent::GoTo {
                        lat,
                        lon,
                        zoom,
                        bounds,
                    } => this.palette_go_to(*lat, *lon, *zoom, *bounds),
                    PaletteEvent::Find { query } => {
                        if let Err(e) =
                            this.apply_find(query, osm_gpui::search::SearchMode::Replace)
                        {
                            this.set_status(e.to_string());
                        }
                    }
                    PaletteEvent::OpenWiki { url } => {
                        if let Err(e) = open::that(url) {
                            this.set_status(tr!(
                                "extensions.open_url_failed",
                                url = url.clone(),
                                detail = e.to_string()
                            ));
                        }
                    }
                    PaletteEvent::Preset { id, mode } => this.palette_preset(id, *mode, cx),
                    PaletteEvent::QueryChanged { .. }
                    | PaletteEvent::SearchPlaces { .. }
                    | PaletteEvent::Cancelled => {}
                }
                cx.notify();
            },
        )
        .detach();
        self.dialogs.command_palette = Some(palette);
        cx.notify();
    }

    /// What the command palette may offer besides commands: presets for the
    /// one selected feature (or, with nothing selected, points to add), Find
    /// over the active data layer, and places when place search is on.
    fn palette_options(&self) -> osm_gpui::ui::command_palette::PaletteOptions {
        use osm_gpui::presets::Geometry;
        use osm_gpui::ui::command_palette::{PaletteOptions, PresetMode, PresetScope};

        let editable = self
            .active_layer
            .and_then(|id| self.layer_manager.find_layer(id))
            .and_then(|l| l.as_editable());
        let presets = if self.selected.is_empty() {
            editable.is_some().then(|| PresetScope {
                mode: PresetMode::Add,
                geometries: vec![Geometry::Point],
                required: Vec::new(),
            })
        } else {
            self.selection_geometries().map(|required| PresetScope {
                mode: PresetMode::Apply,
                geometries: union_geometries(&required),
                required,
            })
        };
        PaletteOptions {
            presets,
            find: editable.is_some(),
            place_service: Some(osm_gpui::geocode::service_host(&Self::place_search_base()).into()),
            places_only: false,
        }
    }

    /// The configured place search endpoint (the default when blank).
    fn place_search_base() -> String {
        let url = osm_gpui::settings_store::snapshot().place_search_url;
        let url = url.trim();
        if url.is_empty() {
            osm_gpui::geocode::DEFAULT_URL.to_string()
        } else {
            url.to_string()
        }
    }

    /// The search URL for `query` (sendable text, see
    /// `geocode::query_to_send`), biased to the current view.
    fn place_search_url_for(&self, query: &str) -> Option<String> {
        let q = osm_gpui::geocode::query_to_send(query)?;
        Some(osm_gpui::geocode::search_url(
            &Self::place_search_base(),
            &q,
            Some(self.viewport.visible_bounds()),
            &osm_gpui::i18n::current_locale(),
        ))
    }

    /// The palette's text changed: report how many features it matches as a
    /// Find query, drop any place search for the old text, and show places
    /// already found for this text (nothing is sent until the user picks
    /// "Search places").
    fn palette_query_changed(
        &mut self,
        palette: &Entity<osm_gpui::ui::command_palette::CommandPalette>,
        query: &str,
        cx: &mut Context<Self>,
    ) {
        let count = if query.is_empty() {
            None
        } else {
            self.find_match_count(query, osm_gpui::search::SearchMode::Replace)
        };
        palette.update(cx, |p, cx| p.set_find_count(query, count, cx));

        self.place_lookup.cancel();
        if let Some(places) = self
            .place_search_url_for(query)
            .and_then(|url| self.place_lookup.cached(&url))
        {
            palette.update(cx, |p, cx| p.set_places(query, places, cx));
        }
    }

    /// The user picked "Search places": send `query` to the place search
    /// service (or answer from the cache).
    fn palette_search_places(
        &mut self,
        palette: &Entity<osm_gpui::ui::command_palette::CommandPalette>,
        query: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(url) = self.place_search_url_for(query) else {
            palette.update(cx, |p, cx| p.set_places(query, Vec::new(), cx));
            return;
        };
        if let Some(places) = self.place_lookup.start(query.to_string(), url) {
            palette.update(cx, |p, cx| p.set_places(query, places, cx));
            return;
        }
        self.schedule_place_poll(cx);
    }

    fn schedule_place_poll(&mut self, cx: &mut Context<Self>) {
        let Some(wait) = self.place_lookup.wake_in(std::time::Instant::now()) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| this.place_poll(cx));
        })
        .detach();
    }

    /// Send the place search the user asked for once the rate limit allows;
    /// the answer goes to the palette if it is still open on that text.
    fn place_poll(&mut self, cx: &mut Context<Self>) {
        if self.dialogs.command_palette.is_none() {
            self.place_lookup.cancel();
            return;
        }
        let Some(job) = self.place_lookup.poll(std::time::Instant::now()) else {
            // Still inside the rate limit (or the search was dropped).
            self.schedule_place_poll(cx);
            return;
        };
        let http = self.http.clone();
        let url = job.url.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { osm_gpui::geocode::fetch(http.as_ref(), &url) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Err(e) = &result {
                    eprintln!("place search failed: {e}");
                }
                let query = job.query.clone();
                if let Some(places) = this.place_lookup.finish(job, result) {
                    if let Some(palette) = this.dialogs.command_palette.clone() {
                        palette.update(cx, |p, cx| p.set_places(&query, places, cx));
                    }
                }
                this.schedule_place_poll(cx);
            });
        })
        .detach();
    }

    /// Move the map to a position the palette read, or a place it found
    /// (fitting the place's extent when it has one). Without a zoom, the map
    /// zooms in to street level unless it already is closer.
    fn palette_go_to(&mut self, lat: f64, lon: f64, zoom: Option<f64>, bounds: Option<GeoBounds>) {
        if let Some(bounds) = bounds {
            self.fit_to_extent(bounds);
            return;
        }
        let zoom = zoom.unwrap_or_else(|| self.viewport.zoom_level().max(17.0));
        self.jump_to(LatLon::new(lat, lon), zoom.clamp(1.0, 22.0));
    }

    /// Each selected feature's candidate preset geometries, in selection
    /// order. `None` when nothing is selected or some selected feature takes
    /// no preset.
    fn selection_geometries(&self) -> Option<Vec<Vec<osm_gpui::presets::Geometry>>> {
        if self.selected.is_empty() {
            return None;
        }
        self.selected
            .iter()
            .map(|target| {
                self.layer_manager
                    .find_layer(target.layer_id)?
                    .as_editable()
                    .map(|e| e.feature_geometry_candidates(target, osm_gpui::presets::area_keys()))
                    .filter(|g| !g.is_empty())
            })
            .collect()
    }

    /// A preset picked in the palette: change the selected features to it,
    /// or add a point with its tags at the map centre.
    fn palette_preset(
        &mut self,
        id: &str,
        mode: osm_gpui::ui::command_palette::PresetMode,
        cx: &mut Context<Self>,
    ) {
        use osm_gpui::ui::command_palette::PresetMode;

        if self.edits_blocked(cx) {
            return;
        }
        let Some(preset) = osm_gpui::presets::preset_index().get(id) else {
            return;
        };
        match mode {
            PresetMode::Apply => {
                let targets = self.selected.clone();
                if targets.is_empty() {
                    return;
                }
                // The picker greys such a type out; here it is refused.
                let hidden = targets
                    .iter()
                    .find_map(|t| self.hidden_filter_for_type(t, preset));
                if self.refuse_hidden_type(hidden) {
                    return;
                }
                let geometry = preset.geometry.clone();
                self.apply_preset(&targets, &preset.tags, &geometry, Some(id));
            }
            PresetMode::Add => {
                let hidden = self.hidden_filter_for_new_point(preset);
                if self.refuse_hidden_type(hidden) {
                    return;
                }
                if !self.add_preset_point(preset) {
                    return;
                }
            }
        }
        osm_gpui::preset_recents::record(
            &mut osm_gpui::preset_recents::SettingsRecents,
            id,
            osm_gpui::preset_recents::now_secs(),
        );
    }

    /// Add a node at the map centre tagged as `preset` (its `addTags`), as
    /// one undo step, and select it. False when there is nowhere to add it.
    fn add_preset_point(&mut self, preset: &osm_gpui::presets::Preset) -> bool {
        use osm_gpui::presets::Geometry;
        use osm_gpui::selection::{FeatureKind, FeatureRef};

        if !preset.geometry.contains(&Geometry::Point) {
            return false;
        }
        let Some(layer_id) = self.active_layer else {
            return false;
        };
        let at = self.viewport.center();
        let tags = osm_gpui::presets::preset_tag_changes(
            preset.add_tags.as_ref().unwrap_or(&preset.tags),
            &[Geometry::Point],
            &Tags::default(),
            false,
            osm_gpui::presets::area_keys(),
        );
        let Some(editable) = self
            .layer_manager
            .find_layer_mut(layer_id)
            .and_then(|l| l.as_editable_mut())
        else {
            return false;
        };
        let mut rec = osm_gpui::edit_ops::Recording::new(layer_id, editable);
        let node = rec.add_node(at);
        for (key, value) in tags {
            if let Some(value) = value {
                if rec
                    .set_tag(FeatureKind::Node, node.get(), &key, &value)
                    .is_err()
                {
                    rec.roll_back();
                    return false;
                }
            }
        }
        let selection = vec![FeatureRef {
            layer_id,
            kind: FeatureKind::Node,
            id: node.get(),
        }];
        self.undo_stack.push(
            UndoableAction::edit(
                layer_id,
                crate::undo::EditLabel::CreatedNode,
                rec.into_ops(),
            )
            .selecting(selection.clone()),
        );
        self.set_selection(selection);
        true
    }

    /// Edit > Find: open the query dialog on the active data layer.
    fn on_find(&mut self, _: &Find, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialogs.find_dialog.is_some() {
            return;
        }
        let other_dialog_open = self.any_dialog_open(cx);
        if other_dialog_open {
            return;
        }
        let has_data_layer = self
            .active_layer
            .and_then(|id| self.layer_manager.find_layer(id))
            .is_some_and(|layer| layer.as_editable().is_some());
        if !has_data_layer {
            self.set_status(tr!("status.find_no_layer"));
            cx.notify();
            return;
        }

        let history = self.find_history.entries().to_vec();
        let mode = self.find_mode;
        let dialog =
            cx.new(|cx| osm_gpui::ui::find_dialog::FindDialog::new(mode, history, window, cx));
        self.open_dialog(
            |d| &mut d.find_dialog,
            dialog,
            |this, entity, event: &osm_gpui::ui::find_dialog::DialogEvent, cx| {
                use osm_gpui::ui::find_dialog::DialogEvent;
                match event {
                    DialogEvent::Cancelled => true,
                    DialogEvent::Preview { query, mode } => {
                        if let Some(count) = this.find_match_count(query, *mode) {
                            entity.update(cx, |dialog, cx| dialog.set_count(query, count, cx));
                        }
                        false
                    }
                    DialogEvent::Submitted { query, mode } => {
                        this.find_mode = *mode;
                        this.find_history.push(query);
                        // The dialog parsed it already; an error cannot happen.
                        let _ = this.apply_find(query, *mode);
                        true
                    }
                }
            },
            cx,
        );
    }

    fn on_delete_selection(&mut self, _: &DeleteSelection, _: &mut Window, cx: &mut Context<Self>) {
        if self.edits_blocked(cx) {
            return;
        }
        self.delete_selected_features(cx);
    }

    /// Zoom by `delta` levels around the center of the map area.
    fn zoom_by(&mut self, delta: f64, cx: &mut Context<Self>) {
        let size = self.viewport.transform.screen_size;
        let center = gpui::point(size.width / 2.0, size.height / 2.0);
        self.viewport.transform.zoom_at_point(center, delta);
        cx.notify();
    }

    fn on_set_camera(&mut self, a: &SetCamera, _: &mut Window, cx: &mut Context<Self>) {
        if self.viewport.set_camera(a.pitch, a.bearing) {
            cx.notify();
        }
    }

    fn on_zoom_in(&mut self, _: &ZoomIn, _: &mut Window, cx: &mut Context<Self>) {
        self.zoom_by(1.0, cx);
    }

    fn on_zoom_out(&mut self, _: &ZoomOut, _: &mut Window, cx: &mut Context<Self>) {
        self.zoom_by(-1.0, cx);
    }

    /// Pan/zoom so every given feature is in view. Returns `false` (leaving
    /// the viewport untouched) if none of them resolve to a position.
    fn fit_to_features(&mut self, features: &[osm_gpui::selection::FeatureRef]) -> bool {
        use osm_gpui::selection::FeatureKind;

        let mut bounds: Option<GeoBounds> = None;
        let mut extend = |at: LatLon| {
            GeoBounds::extend(&mut bounds, at);
        };
        for feature in features {
            let Some(editable) = self
                .layer_manager
                .find_layer(feature.layer_id)
                .and_then(|layer| layer.as_editable())
            else {
                continue;
            };
            match feature.kind {
                FeatureKind::Node => {
                    if let Some(pos) = editable.node_lat_lon(NodeId(feature.id)) {
                        extend(pos);
                    }
                }
                FeatureKind::Way => {
                    for node_id in editable.way_node_ids(WayId(feature.id)).unwrap_or_default() {
                        if let Some(pos) = editable.node_lat_lon(node_id) {
                            extend(pos);
                        }
                    }
                }
                // The box around the members that are loaded.
                FeatureKind::Relation => {
                    let Some(relation) = editable.relation(RelationId(feature.id)) else {
                        continue;
                    };
                    let node = |id: NodeId| editable.node_lat_lon(id);
                    let way_nodes = |id: WayId| editable.way_node_ids(id);
                    let find = |id: RelationId| editable.relation(id);
                    let lookup = osm_gpui::relations::MemberLookup {
                        node: &node,
                        way_nodes: &way_nodes,
                        relation: &find,
                    };
                    if let Some(b) = osm_gpui::relations::members_bounds(&relation, &lookup) {
                        extend(LatLon::new(b.min_lat, b.min_lon));
                        extend(LatLon::new(b.max_lat, b.max_lon));
                    }
                }
            }
        }

        let Some(bounds) = bounds else {
            return false;
        };
        self.fit_to_extent(bounds);
        true
    }

    /// View > Zoom to Data: fit every visible OSM layer's data in view.
    fn on_zoom_to_data(&mut self, _: &ZoomToData, _: &mut Window, cx: &mut Context<Self>) {
        use osm_gpui::selection::FeatureKind;

        let nodes: Vec<osm_gpui::selection::FeatureRef> = self
            .layer_manager
            .layers()
            .iter()
            .filter(|layer| layer.is_visible())
            .filter_map(|layer| layer.as_editable())
            .flat_map(|editable| editable.all_features())
            .filter(|feature| feature.kind == FeatureKind::Node)
            .collect();
        if !self.fit_to_features(&nodes) {
            // No OSM data: fit the visible reference layers instead.
            let extents = self
                .layer_manager
                .layers()
                .iter()
                .filter(|layer| layer.is_visible())
                .filter_map(|layer| layer.as_reference())
                .filter_map(|layer| layer.data().extent())
                .reduce(|a, b| a.union(&b));
            match extents {
                Some(extent) => self.fit_to_extent(extent),
                None => self.set_status(tr!("status.no_data_to_zoom")),
            }
        }
        cx.notify();
    }

    /// View > Zoom to Active Layer.
    fn on_zoom_to_active_layer(
        &mut self,
        _: &ZoomToActiveLayer,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let extent = self
            .active_layer
            .and_then(|id| self.layer_manager.find_layer(id))
            .and_then(|layer| layer.extent());
        self.zoom_to_layer_extent(extent, cx);
    }

    fn on_zoom_to_layer(&mut self, action: &ZoomToLayer, _: &mut Window, cx: &mut Context<Self>) {
        let extent = self
            .layer_manager
            .layers()
            .get(action.index)
            .and_then(|layer| layer.extent());
        self.zoom_to_layer_extent(extent, cx);
    }

    fn zoom_to_layer_extent(&mut self, extent: Option<GeoBounds>, cx: &mut Context<Self>) {
        match extent {
            Some(extent) => self.fit_to_extent(extent),
            None => self.set_status(tr!("status.layer_nothing_to_zoom")),
        }
        cx.notify();
    }

    fn on_zoom_to_selection(
        &mut self,
        _: &ZoomToSelection,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selected = self.selected.clone();
        if !self.fit_to_features(&selected) {
            // A relation none of whose members is loaded selects something
            // but has nowhere to zoom to.
            self.set_status(if selected.is_empty() {
                tr!("status.nothing_selected")
            } else {
                tr!("status.no_data_to_zoom")
            });
        }
        cx.notify();
    }

    fn on_minimize_window(
        &mut self,
        _: &MinimizeWindow,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        window.minimize_window();
    }

    fn on_zoom_window(&mut self, _: &ZoomWindow, window: &mut Window, _: &mut Context<Self>) {
        window.zoom_window();
    }

    /// Whether an upload is running, which freezes the layers (see
    /// `transfer::blocks_edits`). When it is, say so in the status bar.
    fn edits_blocked(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.refuse_edit_during_upload() {
            return false;
        }
        cx.notify();
        true
    }

    /// The same check for code paths without a `cx` (the edit primitives the side panel and map
    /// gestures end in): true, with the status message set, while an upload runs. Every way of
    /// changing the layers checks this.
    fn refuse_edit_during_upload(&mut self) -> bool {
        if !osm_gpui::transfer::blocks_edits(self.transfer.as_ref()) {
            // A locked layer asks for an explicit override first.
            return self.refuse_locked_edit();
        }
        self.set_status(tr!("status.upload_blocks_edits"));
        true
    }

    fn on_undo(&mut self, _: &Undo, _window: &mut Window, cx: &mut Context<Self>) {
        if self.edits_blocked(cx) {
            return;
        }
        self.cancel_transform();
        if let Some(action) = self.undo_stack.undo() {
            self.run_history_step(&action, false);
            cx.notify();
        }
    }

    /// Whether every layer `action` touches still exists and is editable.
    /// `forget_layer` prunes the history when a layer is deleted, so this
    /// should always hold; it is checked anyway so a step can never be
    /// half-applied (a `Batch` with one part in a missing layer).
    fn history_step_applicable(&self, action: &UndoableAction) -> bool {
        action.layers().iter().all(|id| {
            self.layer_manager
                .find_layer(*id)
                .is_some_and(|l| l.as_editable().is_some())
        })
    }

    /// Apply one undo (`forward = false`) or redo step and select what it
    /// touched; a step whose layer is gone is skipped with a status message.
    fn run_history_step(&mut self, action: &UndoableAction, forward: bool) {
        if !self.history_step_applicable(action) {
            self.set_status(tr!("status.history_step_skipped"));
            return;
        }
        self.apply_undo_action(action, forward);
        self.select_after_history_step(action);
        self.select_after_paste_step(action, forward);
    }

    /// A paste is undone to the selection it started from, and redone to the
    /// pasted features, rather than to "what the step touched" (which is
    /// nothing, after an undo). Left alone while Add or Building mode is
    /// placing points, like `select_after_history_step`.
    fn select_after_paste_step(&mut self, action: &UndoableAction, forward: bool) {
        let UndoableAction::PasteFeatures { pasted } = action else {
            return;
        };
        if self.mode_state.is_drawing() {
            return;
        }
        let wanted = if forward {
            &pasted.selection
        } else {
            &pasted.previous_selection
        };
        let next: Vec<_> = wanted
            .iter()
            .copied()
            .filter(|feature| self.feature_exists(feature))
            .collect();
        if next != self.selected {
            self.set_selection(next);
        }
    }

    fn on_redo(&mut self, _: &Redo, _window: &mut Window, cx: &mut Context<Self>) {
        if self.edits_blocked(cx) {
            return;
        }
        self.cancel_transform();
        if let Some(action) = self.undo_stack.redo() {
            self.run_history_step(&action, true);
            cx.notify();
        }
    }

    /// Whether `feature` currently exists in its layer.
    fn feature_exists(&self, feature: &osm_gpui::selection::FeatureRef) -> bool {
        use osm_gpui::selection::FeatureKind;
        let Some(editable) = self
            .layer_manager
            .find_layer(feature.layer_id)
            .and_then(|layer| layer.as_editable())
        else {
            return false;
        };
        match feature.kind {
            FeatureKind::Node => editable.node_lat_lon(NodeId(feature.id)).is_some(),
            FeatureKind::Way => editable.way_node_ids(WayId(feature.id)).is_some(),
            FeatureKind::Relation => editable.relation(RelationId(feature.id)).is_some(),
        }
    }

    /// After an undo/redo step, select the features it affected that still
    /// exist (a restored delete, a redone create, a moved/retagged feature).
    /// The selection never keeps ids that no longer exist. While Add or
    /// Building mode is mid-way through placing points the selection is left
    /// alone (apart from that pruning), so the drawing session isn't disturbed.
    /// Never moves the viewport.
    fn select_after_history_step(&mut self, action: &UndoableAction) {
        let drawing = self.mode_state.is_drawing();
        let next: Vec<osm_gpui::selection::FeatureRef> = if drawing {
            self.selected.clone()
        } else {
            action.affected_features()
        };
        let mut next: Vec<_> = next
            .into_iter()
            .filter(|feature| self.feature_exists(feature))
            .collect();
        // A relation is only ever selected on its own (the side panel shows
        // one relation's Members, not a mix). When a step touched a relation
        // only as a side effect (a deleted way leaving or rejoining its
        // members), the nodes and ways win.
        if next
            .iter()
            .any(|f| f.kind != osm_gpui::selection::FeatureKind::Relation)
        {
            next.retain(|f| f.kind != osm_gpui::selection::FeatureKind::Relation);
        }
        if next != self.selected {
            self.set_selection(next);
        }
    }

    /// Handle the `ApplyNsiPreset` menu action / keybinding. Only opens the
    /// dialog when something is selected — GPUI has no built-in
    /// disabled-menu-item support (see `no_op_imagery_info`), so this is a
    /// no-op otherwise rather than a disabled menu entry.
    fn on_apply_nsi_preset(
        &mut self,
        _: &ApplyNsiPreset,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.edits_blocked(cx) {
            return;
        }
        if self.selected.is_empty() || self.dialogs.nsi_dialog.is_some() {
            return;
        }
        let targets = self.selected.clone();

        let hidden_types: Vec<_> = targets
            .iter()
            .filter_map(|t| self.hidden_types_for(t))
            .collect();
        let dialog = cx.new(|cx| {
            osm_gpui::ui::nsi_dialog::NsiPresetDialog::new(window, cx)
                .with_hidden_types(hidden_types)
        });
        self.open_dialog(
            |d| &mut d.nsi_dialog,
            dialog,
            move |this, _entity, event: &osm_gpui::ui::nsi_dialog::DialogEvent, _cx| {
                use osm_gpui::ui::nsi_dialog::DialogEvent;
                if let DialogEvent::Submitted(preset_tags) = event {
                    this.apply_nsi_preset(&targets, preset_tags.clone());
                }
                true
            },
            cx,
        );
    }

    /// Handle the `AddTag` action (Alt-A, as in JOSM): start a new tag row
    /// on the selection with the caret in its key input — the same thing
    /// the Tags section's "Add tag" button does.
    fn on_add_tag(&mut self, _: &AddTag, _window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.is_empty() || self.edits_blocked(cx) {
            return;
        }
        self.tag_edit.pending_tag_edit_open = Some(PendingTagEditOpen {
            features: self.selected.clone(),
            original_key: String::new(),
            original_value: String::new(),
            select: osm_gpui::ui::tag_edit::TagEditField::None,
            is_add: true,
        });
        cx.notify();
    }

    /// Handle the `ChangeFeatureType` action: opens the preset picker dialog
    /// for the selected features, letting the user override whatever
    /// `PresetIndex::match_feature` auto-matched. The picker offers only the
    /// presets that fit every feature's geometry candidates.
    fn on_change_feature_type(
        &mut self,
        _: &ChangeFeatureType,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.edits_blocked(cx) {
            return;
        }
        if self.dialogs.preset_picker_dialog.is_some() {
            return;
        }
        let targets = self.selected.clone();
        // A closed way is offered both area and line presets, best first.
        let Some(required) = self.selection_geometries() else {
            return;
        };
        let geometries = union_geometries(&required);
        // A vertex is offered first what its ways expect on their vertices
        // (e.g. towers and poles on a power line).
        let parents: Vec<_> = targets
            .iter()
            .filter_map(|t| {
                let layer = self.layer_manager.find_layer(t.layer_id)?;
                Some(
                    layer
                        .as_editable()?
                        .parent_ways(t, osm_gpui::presets::area_keys()),
                )
            })
            .flatten()
            .collect();
        let suggested = osm_gpui::catalogue::Catalogue::bundled().expected_vertex_ids(&parents);

        let hidden_types: Vec<_> = targets
            .iter()
            .zip(&required)
            .filter_map(|(t, g)| Some((self.hidden_types_for(t)?, g.clone())))
            .collect();
        let dialog = cx.new(|cx| {
            osm_gpui::ui::preset_picker_dialog::PresetPickerDialog::new(
                geometries, suggested, window, cx,
            )
            .requiring(required)
            .with_hidden_types(hidden_types)
        });
        self.open_dialog(
            |d| &mut d.preset_picker_dialog,
            dialog,
            move |this, _entity, event: &osm_gpui::ui::preset_picker_dialog::DialogEvent, _cx| {
                use osm_gpui::ui::preset_picker_dialog::DialogEvent;
                if let DialogEvent::Submitted {
                    tags,
                    geometry,
                    preset_id,
                } = event
                {
                    this.apply_preset(&targets, tags, geometry, Some(preset_id.as_str()));
                    osm_gpui::preset_recents::record(
                        &mut osm_gpui::preset_recents::SettingsRecents,
                        preset_id,
                        osm_gpui::preset_recents::now_secs(),
                    );
                }
                true
            },
            cx,
        );
        cx.notify();
    }

    /// Apply a schema preset chosen in the picker: its tags (see
    /// `presets::preset_tag_changes`, which also adds `area=yes` for an
    /// area preset on a closed way that wouldn't otherwise be an area, and
    /// removes it for a line preset) as one `SetTags` undo step for all of
    /// `targets`.
    fn apply_preset(
        &mut self,
        targets: &[osm_gpui::selection::FeatureRef],
        preset_tags: &Tags,
        preset_geometry: &[osm_gpui::presets::Geometry],
        preset_id: Option<&str>,
    ) {
        if self.refuse_edit_during_upload() {
            return;
        }
        let entries: Vec<_> = targets
            .iter()
            .flat_map(|target| self.preset_entries(target, preset_tags, preset_geometry, preset_id))
            .collect();
        if entries.is_empty() {
            return;
        }
        let entries = write_tag_entries(&mut self.layer_manager, entries);
        if entries.is_empty() {
            return;
        }
        self.undo_stack.push(UndoableAction::set_tags(entries));
    }

    /// The tag changes [`Self::apply_preset`] makes to one feature.
    fn preset_entries(
        &self,
        target: &osm_gpui::selection::FeatureRef,
        preset_tags: &Tags,
        preset_geometry: &[osm_gpui::presets::Geometry],
        preset_id: Option<&str>,
    ) -> Vec<(
        osm_gpui::selection::FeatureRef,
        String,
        Option<String>,
        Option<String>,
    )> {
        let Some(editable) = self
            .layer_manager
            .find_layer(target.layer_id)
            .and_then(|l| l.as_editable())
        else {
            return Vec::new();
        };
        let Some(existing) = editable.feature_tags(target) else {
            return Vec::new();
        };
        let closed = editable.feature_is_closed_way(target);
        // The preset the feature matches now: its tags are stripped, as iD does.
        let index = osm_gpui::presets::preset_index();
        let old = editable
            .feature_geometry_candidates(target, osm_gpui::presets::area_keys())
            .into_iter()
            .find_map(|g| index.match_feature(&existing, g));
        let add = preset_id
            .and_then(|id| index.get(id))
            .and_then(|p| p.add_tags.as_ref())
            .unwrap_or(preset_tags);
        osm_gpui::presets::preset_switch_changes_with(
            old,
            add,
            preset_geometry,
            &existing,
            closed,
            osm_gpui::presets::area_keys(),
        )
        .into_iter()
        .map(|(key, after)| {
            let before = existing.get(&key).map(str::to_string);
            (*target, key, before, after)
        })
        .collect()
    }

    /// Apply `preset_tags` to `targets` as one `SetTags` undo step (none if
    /// nothing changes). Existing tags the preset doesn't mention (e.g.
    /// `addr:*`) are left untouched: this only adds or overwrites keys.
    fn apply_nsi_preset(&mut self, targets: &[osm_gpui::selection::FeatureRef], preset_tags: Tags) {
        let values = preset_tags.into_iter().map(|(k, v)| (k, Some(v))).collect();
        self.apply_tag_values(targets, values);
    }

    /// A Fields-section edit: set each key to its value, or remove the tag
    /// where the value is empty (clearing a field removes its tag rather than
    /// leaving `key=`). One undo step for all the keys.
    fn apply_field_values(
        &mut self,
        target: &osm_gpui::selection::FeatureRef,
        values: std::collections::HashMap<String, String>,
    ) {
        let values = values
            .into_iter()
            .map(|(k, v)| {
                let v = v.trim().to_string();
                (k, if v.is_empty() { None } else { Some(v) })
            })
            .collect();
        self.apply_tag_values(std::slice::from_ref(target), values);
    }

    /// The shared tag write behind [`Self::apply_nsi_preset`] and
    /// [`Self::apply_field_values`]: `Some(v)` sets a key, `None` removes it;
    /// keys that already have the wanted value are skipped, and what changed
    /// is one `SetTags` undo step (none if nothing changed).
    fn apply_tag_values(
        &mut self,
        targets: &[osm_gpui::selection::FeatureRef],
        preset_tags: std::collections::HashMap<String, Option<String>>,
    ) {
        if self.refuse_edit_during_upload() {
            return;
        }
        let before = self.feature_tag_snapshots(targets);

        let mut keys: Vec<&String> = preset_tags.keys().collect();
        keys.sort();

        let entries: Vec<_> = before
            .iter()
            .flat_map(|(target, existing)| {
                keys.iter().filter_map(|&key| {
                    let after = preset_tags.get(key).cloned().flatten();
                    let was = existing.get(key).map(str::to_string);
                    if was == after {
                        return None;
                    }
                    Some((*target, key.clone(), was, after))
                })
            })
            .collect();
        if entries.is_empty() {
            return;
        }

        let entries = write_tag_entries(&mut self.layer_manager, entries);
        if entries.is_empty() {
            return;
        }
        self.undo_stack.push(UndoableAction::set_tags(entries));
        self.warn_if_hidden_by_edit(&before);
    }

    /// The dialog host's focus rule: while a modal dialog is open, focus is
    /// inside it. Called from `render`, after every action and effect of the
    /// frame has run, so it also undoes a focus grab that came later than the
    /// dialog's own (the in-window menu bar gives focus back to the element it
    /// took it from once an item is chosen). Skipped while a menu is open,
    /// which owns the keyboard then. Returns whether focus moved.
    fn keep_dialog_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // Asking the dispatch tree anything before the first frame is drawn
        // trips an assertion; a dialog open at launch focused itself anyway.
        if !std::mem::replace(&mut self.drawn_once, true) {
            return false;
        }
        if menu::in_window_menu_open(window) {
            return false;
        }
        let open = self.open_modals(cx);
        osm_gpui::ui::modal::ensure_modal_focus(&open, window, cx)
    }

    /// When the last open modal dialog has closed, give focus back to the map
    /// if it was left in the dialog. Closes from a task without a `Window`
    /// (a finished upload) cannot move focus themselves, and the dialog's
    /// focused input can outlive it, so `window.focused` would still be `Some`
    /// and the map view's actions would be off the dispatch path. Focus that
    /// went anywhere else (an input a close focused on purpose) is left alone.
    fn refocus_map_after_modals(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.open_modals(cx);
        if !open.is_empty() {
            self.last_modal_focus = open
                .iter()
                .flat_map(|m| [m.container.clone(), m.initial.clone()])
                .collect();
            return;
        }
        if self.last_modal_focus.is_empty() || menu::in_window_menu_open(window) {
            return;
        }
        let held = std::mem::take(&mut self.last_modal_focus);
        if held
            .iter()
            .any(|h| h.is_focused(window) || h.contains_focused(window, cx))
        {
            window.focus(&self.focus_handle, cx);
        }
    }

    /// Every open modal dialog, in mount order, so the last one is the one
    /// drawn on top. The only list of dialogs: focus, rendering and
    /// `any_dialog_open` all derive from it.
    fn open_modals(&self, cx: &App) -> Vec<osm_gpui::ui::modal::OpenModal> {
        use osm_gpui::ui::modal::open_modal;
        [
            open_modal(&self.dialogs.custom_imagery_dialog, cx),
            open_modal(&self.dialogs.feature_filter_dialog, cx),
            open_modal(&self.dialogs.date_range_dialog, cx),
            open_modal(&self.dialogs.esri_layer_dialog, cx),
            open_modal(&self.dialogs.pmtiles_dialog, cx),
            open_modal(&self.dialogs.quit_confirm_dialog, cx),
            open_modal(&self.dialogs.delete_layer_dialog, cx),
            open_modal(&self.dialogs.relation_delete_dialog, cx),
            open_modal(&self.dialogs.restore_dialog, cx),
            open_modal(&self.dialogs.find_dialog, cx),
            open_modal(&self.dialogs.command_palette, cx),
            open_modal(&self.dialogs.about_dialog, cx),
            open_modal(&self.dialogs.update_dialog, cx),
            open_modal(&self.dialogs.settings, cx),
            open_modal(&self.dialogs.nsi_dialog, cx),
            open_modal(&self.dialogs.preset_picker_dialog, cx),
            open_modal(&self.dialogs.opening_hours_dialog, cx),
            open_modal(&self.dialogs.relation_picker_dialog, cx),
            open_modal(&self.dialogs.parallel_dialog, cx),
            open_modal(&self.dialogs.terrace_dialog, cx),
            open_modal(&self.dialogs.revert_dialog, cx),
            open_modal(&self.dialogs.download_object_dialog, cx),
            open_modal(&self.dialogs.join_live_dialog, cx),
            open_modal(&self.dialogs.upload_dialog, cx),
            open_modal(&self.dialogs.sign_in_dialog, cx),
            open_modal(&self.dialogs.notice_dialog, cx),
            open_modal(&self.dialogs.split_way_dialog, cx),
            open_modal(&self.new_note_dialog_element(), cx),
            open_modal(&self.dialogs.layer_protection_dialog, cx),
            // Last: a question from a web page is drawn above everything.
            open_modal(&self.dialogs.remote_consent_dialog, cx),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// Whether a modal dialog is open (the vertex preview is suppressed).
    fn any_dialog_open(&self, cx: &App) -> bool {
        !self.open_modals(cx).is_empty()
    }

    /// Drop the vertex preview (the pointer left the map, or the mode changed).
    fn clear_vertex_preview(&mut self) {
        self.layer_manager.update_vertex_preview(
            &self.viewport,
            gpui::point(px(0.0), px(0.0)),
            None,
            false,
        );
    }

    /// What `screen_pt` would snap onto in `layer_id`, for something with
    /// tags `sources` (see `osm_gpui::snap::may_snap`). `node` is the node
    /// being moved, if any: never a target itself, and no way that already
    /// contains it is one. With `with_nodes`, an existing node under the
    /// pointer wins over a way segment.
    fn find_snap_target(
        &self,
        layer_id: LayerId,
        screen_pt: gpui::Point<gpui::Pixels>,
        node: Option<NodeId>,
        sources: &[Tags],
        with_nodes: bool,
    ) -> Option<SnapTarget> {
        self.find_snap_target_avoiding(layer_id, screen_pt, node, sources, with_nodes, None)
    }

    /// `find_snap_target`, also never offering `avoid_way` or any node of it:
    /// a vertex being added to that way must not join it a second time.
    pub(crate) fn find_snap_target_avoiding(
        &self,
        layer_id: LayerId,
        screen_pt: gpui::Point<gpui::Pixels>,
        node: Option<NodeId>,
        sources: &[Tags],
        with_nodes: bool,
        avoid_way: Option<WayId>,
    ) -> Option<SnapTarget> {
        let layer = self.layer_manager.find_layer(layer_id)?;
        let osm_layer = layer.as_osm()?;
        let editable = layer.as_editable()?;
        if with_nodes {
            let hit = osm_layer.snap_to_node_where(
                &self.viewport,
                screen_pt,
                osm_gpui::layers::node_markers::FULL_HIT_RADIUS,
                |n| {
                    snap_node_ok(editable, layer_id, sources, node, n)
                        && avoid_way.is_none_or(|w| !editable.ways_using_node(n).contains(&w))
                },
            );
            if let Some(id) = hit {
                let at = editable.node_lat_lon(id)?;
                return Some(SnapTarget::Node { id, at });
            }
        }
        let (way_id, a, b, _loaded_index, at) = osm_layer.snap_to_way_where(
            &self.viewport,
            screen_pt,
            osm_gpui::snap::WAY_SNAP_TOLERANCE_PX,
            |w| Some(w) != avoid_way && snap_way_ok(editable, layer_id, sources, node, w),
        )?;
        // Pull toward the nearer end vertex of the snapped segment when the
        // pointer is close to it, so vertices out-stick the open stretches.
        if with_nodes {
            let pull = osm_gpui::snap::VERTEX_PULL_PX;
            let nearest_vertex = [a, b]
                .into_iter()
                .filter_map(|n| {
                    let p = self.viewport.geo_to_screen(editable.node_lat_lon(n)?);
                    let (dx, dy) = (f32::from(p.x - screen_pt.x), f32::from(p.y - screen_pt.y));
                    let d = dx.hypot(dy);
                    (d <= pull
                        && snap_node_ok(editable, layer_id, sources, node, n)
                        && avoid_way.is_none_or(|w| !editable.ways_using_node(n).contains(&w)))
                    .then_some((d, n))
                })
                .min_by(|x, y| x.0.total_cmp(&y.0));
            if let Some((_, id)) = nearest_vertex {
                let at = editable.node_lat_lon(id)?;
                return Some(SnapTarget::Node { id, at });
            }
        }
        // `index` counts only the way's nodes that are loaded, so with some
        // missing (a partial download) it is not a position in the node
        // list. Find the segment by its two end nodes instead; if they are
        // not neighbours there, the stretch between them is not loaded and
        // nothing can be dropped on it.
        let index = editable
            .way_node_ids(way_id)?
            .windows(2)
            .position(|w| w[0] == a && w[1] == b)?;
        Some(SnapTarget::Way {
            way_id,
            a: editable.node_lat_lon(a)?,
            b: editable.node_lat_lon(b)?,
            index,
            at,
        })
    }

    /// The single node a move-drag is carrying, with its layer, if it is
    /// just one node (a way or a multi-selection drag never snaps).
    fn single_dragged_node(targets: &NodeMoveTargets) -> Option<(LayerId, NodeId)> {
        match targets.as_slice() {
            [(layer, nodes)] => match nodes.as_slice() {
                [(id, _)] => Some((*layer, *id)),
                _ => None,
            },
            _ => None,
        }
    }

    /// What a single dragged node released at `pos` snaps onto, honouring the
    /// snapping-off modifiers.
    fn drag_snap_target(
        &self,
        pos: gpui::Point<gpui::Pixels>,
        modifiers: gpui::Modifiers,
        dragged: (LayerId, NodeId),
    ) -> Option<SnapTarget> {
        let (layer_id, node) = dragged;
        if osm_gpui::snap::snapping_disabled(modifiers.alt, modifiers.control)
            || self.active_layer != Some(layer_id)
        {
            return None;
        }
        let sources = self
            .layer_manager
            .find_layer(layer_id)
            .and_then(|l| l.as_editable())
            .map(|e| snap_node_sources(e, layer_id, node))?;
        self.find_snap_target(layer_id, pos, Some(node), &sources, true)
    }

    /// Refresh `snap_preview` for a pointer at `pos`: while drawing in Add
    /// mode, or while a single node is dragged. Cleared whenever snapping is
    /// off (a modifier is held) or nothing is in reach. Returns whether the
    /// highlight changed.
    fn update_snap_preview(
        &mut self,
        pos: gpui::Point<gpui::Pixels>,
        modifiers: gpui::Modifiers,
        dragged: Option<(LayerId, NodeId)>,
    ) -> bool {
        let target = if let Some(dragged) = dragged {
            self.drag_snap_target(pos, modifiers, dragged)
        } else {
            self.hover_snap_target(pos, modifiers)
        };
        let changed = self.pointer.snap_preview != target;
        self.pointer.snap_preview = target;
        changed
    }

    /// Recompute the snap highlight for a pointer at `pos` (map-local):
    /// while a single node is dragged with the left button, or while hovering
    /// in Add mode; otherwise it is cleared.
    fn refresh_snap_preview(
        &mut self,
        pos: gpui::Point<gpui::Pixels>,
        modifiers: gpui::Modifiers,
        left_pressed: bool,
        no_button: bool,
    ) {
        let dragged = match &self.pointer.interaction {
            Interaction::MoveDrag { targets, .. } if left_pressed => {
                Self::single_dragged_node(targets)
            }
            _ => None,
        };
        if dragged.is_some() || (self.snaps_on_hover() && no_button) {
            self.update_snap_preview(pos, modifiers, dragged);
        } else {
            self.pointer.snap_preview = None;
        }
    }

    /// A modifier key went down or up with the pointer standing still: the
    /// snap highlight depends on Alt / Ctrl (they turn snapping off), so
    /// refresh it from the last pointer position instead of waiting for the
    /// next mouse move.
    fn handle_modifiers_changed(&mut self, modifiers: gpui::Modifiers, cx: &mut Context<Self>) {
        self.pointer.last_modifiers = modifiers;
        if !is_rotate_chord(modifiers) {
            self.pointer.rotate_chord_spent = false;
            // Letting go of the chord applies a chord-started Rotate.
            if self
                .pointer
                .transform_session
                .as_ref()
                .is_some_and(|t| t.chord)
            {
                self.finish_transform();
                cx.notify();
            }
        }
        self.update_improve_lock();
        if self.preview_depends_on_modifiers() {
            cx.notify();
        }
        let Some(pos) = self.pointer.last_mouse_pos else {
            return;
        };
        // A held move-drag means the left button is down.
        let dragging = matches!(self.pointer.interaction, Interaction::MoveDrag { .. });
        let idle = matches!(self.pointer.interaction, Interaction::Idle);
        let before = self.pointer.snap_preview.clone();
        self.refresh_snap_preview(pos, modifiers, dragging, idle);
        if self.pointer.snap_preview != before {
            cx.notify();
        }
    }

    fn handle_mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let adjusted_position = self.window_to_map(event.position);
        let left_pressed = event.pressed_button == Some(gpui::MouseButton::Left);
        self.pointer.last_mouse_pos = Some(adjusted_position);
        self.pointer.last_modifiers = event.modifiers;
        // Others in a live session see the pointer; a sketch in progress
        // takes the move.
        if self.live_pointer_moved(adjusted_position, cx) {
            return;
        }
        self.update_improve_lock();
        // Holding Cmd/Ctrl+Shift and moving the pointer starts a Rotate of
        // the selection. Starting on the move (not on the modifier press)
        // keeps chords such as Cmd+Shift+C from flashing a rotation.
        if self.pointer.transform_session.is_none()
            && !left_pressed
            && !self.pointer.rotate_chord_spent
            && !self.selected.is_empty()
            && is_rotate_chord(event.modifiers)
        {
            self.pointer.rotate_chord_spent = true;
            self.start_transform(TransformKind::Rotate);
            if let Some(session) = self.pointer.transform_session.as_mut() {
                session.chord = true;
            }
        }
        // Rotating: the selection follows the pointer around its centre.
        if self.pointer.transform_session.is_some() {
            self.update_transform(adjusted_position, event.modifiers.shift);
            cx.notify();
            return;
        }
        // What a click here would select — only meaningful in Select mode
        // with no button down and no pan pending.
        let hover_enabled = self.hover_tracking(event.pressed_button.is_some());
        let hit_here = |this: &Self| {
            osm_gpui::selection::resolve_hits(
                this.layer_manager
                    .hit_test_all(&this.viewport, adjusted_position),
            )
        };
        self.pointer.hovered = if hover_enabled { hit_here(self) } else { None };
        // Which way's vertices to preview. Nothing to do while a move-drag
        // holds the button (the dragged node's way stays previewed); a press
        // that is not a move-drag (a box-select) or any suppressing state
        // (other modes, imagery offset, an open dialog) clears it. When the
        // preview way changes, its vertices just became targets, so the
        // hover is resolved once more; otherwise there is no second scan.
        let move_dragging = event.pressed_button.is_some()
            && matches!(self.pointer.interaction, Interaction::MoveDrag { .. });
        if !move_dragging {
            let enabled = hover_enabled && !self.any_dialog_open(cx);
            let changed = self.layer_manager.update_vertex_preview(
                &self.viewport,
                adjusted_position,
                self.pointer.hovered.as_ref(),
                enabled,
            );
            if changed
                && enabled
                && self
                    .pointer
                    .hovered
                    .is_some_and(|h| h.kind == osm_gpui::selection::FeatureKind::Way)
            {
                self.pointer.hovered = hit_here(self);
            }
        }
        // Highlight what a click / release here would snap onto.
        self.refresh_snap_preview(
            adjusted_position,
            event.modifiers,
            left_pressed,
            event.pressed_button.is_none(),
        );
        // Repaint on every move: the status bar shows the cursor's
        // coordinates, and the drawing modes draw a live preview to it.
        cx.notify();

        // Adjusting the imagery offset: a left-drag moves the imagery.
        if self.offset_adjust_mouse_move(adjusted_position, left_pressed, cx) {
            return;
        }
        // Placing a photo: a left-drag pulls a corner or moves the photo.
        if self.photo_adjust_mouse_move(adjusted_position, event.modifiers, left_pressed, cx) {
            return;
        }

        if self.height_drag_move(adjusted_position, event.modifiers, left_pressed) {
            return;
        }
        if self.midpoint_move(adjusted_position, event.modifiers, left_pressed) {
            return;
        }

        if let Interaction::MoveDrag { down, targets } = &self.pointer.interaction {
            if let Some(delta_pt) =
                interaction::move_drag_delta(*down, to_pt(adjusted_position), left_pressed)
            {
                let delta = from_pt(delta_pt);
                let targets = targets.clone();
                // A grabbed vertex becomes the selection once the press has
                // really become a drag.
                if delta_pt.0.hypot(delta_pt.1) >= interaction::DRAG_THRESHOLD {
                    if let Some(grabbed) = self.pointer.vertex_grab.take() {
                        self.set_selection(vec![grabbed]);
                    }
                }
                for (layer_id, originals) in &targets {
                    if let Some(layer) = self.layer_manager.find_layer_mut(*layer_id) {
                        if let Some(editable) = layer.as_editable_mut() {
                            let ids: std::collections::HashSet<NodeId> =
                                originals.iter().map(|&(id, _)| id).collect();
                            editable.set_drag_preview(&ids, delta);
                        }
                    }
                }
                cx.notify();
            }
            return;
        }

        // A pan-drag whose button was released outside the map never saw its
        // mouse-up; end it here rather than panning with no button held.
        if self.viewport.is_dragging && event.pressed_button.is_none() {
            self.viewport.handle_mouse_up();
        }
        if self.viewport.handle_mouse_move(adjusted_position) {
            cx.notify();
        }

        if interaction::update_box_select(
            &mut self.pointer.interaction,
            to_pt(adjusted_position),
            left_pressed,
        ) {
            cx.notify();
        }
    }

    fn handle_mouse_up(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        let up_pos = self.window_to_map(event.position);
        if self.pointer.transform_session.is_some() {
            // A click applies the rotation, once the pointer has moved (the
            // click that chose Rotate from a menu does not).
            if self
                .pointer
                .transform_session
                .as_ref()
                .is_some_and(|r| r.moved)
            {
                self.finish_transform();
            }
            cx.notify();
            return;
        }
        // The end of a pan repaints in full detail (vector layers draw coarser
        // while the map is dragged).
        if std::mem::take(&mut self.viewport.is_dragging) {
            cx.notify();
        }
        self.viewport.handle_mouse_up();

        if self.offset_adjust_mouse_up() || self.photo_adjust_mouse_up() {
            cx.notify();
            return;
        }

        if self.part_tool_release(up_pos) {
            cx.notify();
            return;
        }
        if self.height_drag_release(event, up_pos, cx) {
            return;
        }
        if self.midpoint_release(event, up_pos, cx) {
            return;
        }

        if self.mode_release(event.click_count, up_pos) {
            cx.notify();
            return;
        }

        match interaction::on_mouse_up(&mut self.pointer.interaction, to_pt(up_pos)) {
            interaction::Gesture::MoveCommitted { targets, delta } => {
                if let Some(grabbed) = self.pointer.vertex_grab.take() {
                    self.set_selection(vec![grabbed]);
                }
                let delta = from_pt(delta);
                for (layer_id, _) in &targets {
                    if let Some(layer) = self.layer_manager.find_layer_mut(*layer_id) {
                        if let Some(editable) = layer.as_editable_mut() {
                            editable.clear_drag_preview();
                        }
                    }
                }
                if self.refuse_edit_during_upload() {
                    cx.notify();
                    return;
                }

                // A single node released on a way or another node snaps onto
                // it (unless a snapping-off modifier is held).
                let snap = Self::single_dragged_node(&targets).and_then(|dragged| {
                    self.drag_snap_target(up_pos, event.modifiers, dragged)
                        .map(|target| (dragged, target))
                });
                self.pointer.snap_preview = None;
                if let Some((
                    (layer_id, node),
                    SnapTarget::Way {
                        way_id, index, at, ..
                    },
                )) = &snap
                {
                    let joined = self
                        .layer_manager
                        .find_layer_mut(*layer_id)
                        .and_then(|l| l.as_editable_mut())
                        .map(|editable| {
                            selection_actions::join_node_into_way(
                                editable,
                                *layer_id,
                                *node,
                                *way_id,
                                Some(*index),
                                Some(*at),
                            )
                        });
                    match joined {
                        Some(Ok(ops)) => {
                            let label = tr!("action.join_node_way.done").to_string();
                            self.undo_stack.push(UndoableAction::edit(
                                *layer_id,
                                EditLabel::Text(label.clone()),
                                ops,
                            ));
                            self.set_status(label);
                            cx.notify();
                            return;
                        }
                        // Refused (way full, ...): the node just moves.
                        Some(Err(message)) => self.set_status(message),
                        None => {}
                    }
                }

                let mut undo_per_layer: NodeMoveUndoEntries = Vec::new();
                for (layer_id, originals) in &targets {
                    let mut moves: Vec<(NodeId, LatLon)> = Vec::with_capacity(originals.len());
                    let mut undo_entries: Vec<NodeMoveUndoEntry> =
                        Vec::with_capacity(originals.len());
                    for &(id, from) in originals {
                        let anchor = self.viewport.geo_to_screen(from);
                        let new_screen = anchor + delta;
                        let mut to = self.viewport.screen_to_geo(new_screen);
                        // Onto an existing node: land exactly on it.
                        if let Some((_, SnapTarget::Node { at, .. })) = &snap {
                            to = *at;
                        }
                        moves.push((id, to));
                        undo_entries.push((id, from, to));
                    }
                    let moved = self
                        .layer_manager
                        .find_layer_mut(*layer_id)
                        .and_then(|layer| layer.as_editable_mut())
                        .map(|editable| editable.commit_node_moves(&moves));
                    match moved {
                        Some(Ok(())) => undo_per_layer.push((*layer_id, undo_entries)),
                        Some(Err(e)) => eprintln!("moving nodes was refused: {e}"),
                        None => {}
                    }
                }
                if undo_per_layer.is_empty() {
                    cx.notify();
                    return;
                }
                let move_action = UndoableAction::move_nodes(
                    undo_per_layer,
                    (!self.selected.is_empty()).then(|| self.selected.clone()),
                );
                if let Some(((layer_id, node), SnapTarget::Node { id: target, .. })) = snap {
                    // Merge the dropped node with the one it landed on, as
                    // one undo step with the move.
                    let pick = |id| osm_gpui::selection::FeatureRef {
                        layer_id,
                        kind: osm_gpui::selection::FeatureKind::Node,
                        id,
                    };
                    match selection_actions::apply_merge(
                        &mut self.layer_manager,
                        &[pick(node.get()), pick(target.get())],
                        self.active_layer,
                    ) {
                        Ok(outcome) => {
                            let label = outcome.status.clone();
                            let mut actions = vec![move_action];
                            actions.extend(outcome.undo);
                            self.undo_stack.push(UndoableAction::Batch {
                                label: label.clone(),
                                actions,
                            });
                            if let Some(selection) = outcome.select {
                                self.set_selection(selection);
                            }
                            self.set_status(label);
                        }
                        Err(message) => {
                            self.undo_stack.push(move_action);
                            self.set_status(message);
                        }
                    }
                } else {
                    self.undo_stack.push(move_action);
                }
                cx.notify();
            }
            interaction::Gesture::MoveCancelledAsClick { targets, at } => {
                self.pointer.vertex_grab = None;
                for (layer_id, _) in &targets {
                    if let Some(layer) = self.layer_manager.find_layer_mut(*layer_id) {
                        if let Some(editable) = layer.as_editable_mut() {
                            editable.clear_drag_preview();
                        }
                    }
                }
                self.pointer.last_modifiers = event.modifiers;
                self.handle_map_click(
                    from_pt(at),
                    event.modifiers.shift,
                    event.click_count,
                    osm_gpui::snap::snapping_disabled(event.modifiers.alt, event.modifiers.control),
                    cx,
                );
                // Always notify: the interaction state just went back to `Idle`
                // and the drag-preview clear needs a repaint, whether or not
                // the selection changed.
                cx.notify();
            }
            interaction::Gesture::BoxSelected { rect } => {
                let rect = normalize_rect(from_pt(rect.0), from_pt(rect.1));
                self.selected = self.layer_manager.hit_test_rect_all(&self.viewport, rect);
                self.fields_panel.fields_text_inputs.clear();
                self.fields_panel.fields_text_subscribed.clear();
                self.fields_panel.fields_open_combo = None;
                self.fields_panel.fields_promoted_more_fields.clear();
                // Always notify: the box-select overlay is driven off the
                // interaction state, which just went back to `Idle`. A box that
                // hit nothing leaves `selected` unchanged, so the stale
                // rectangle would otherwise stay on screen.
                cx.notify();
            }
            interaction::Gesture::Click { at } => {
                let before = self.selected.clone();
                self.pointer.last_modifiers = event.modifiers;
                self.handle_map_click(
                    from_pt(at),
                    event.modifiers.shift,
                    event.click_count,
                    osm_gpui::snap::snapping_disabled(event.modifiers.alt, event.modifiers.control),
                    cx,
                );
                // Add mode re-selects the same way on every extend click, so
                // the selection diff alone misses that the way grew a node.
                if before != self.selected || self.click_always_redraws() {
                    cx.notify();
                }
            }
            interaction::Gesture::None => {}
        }
    }

    /// Dispatch a plain map click by the current `EditMode`.
    fn handle_map_click(
        &mut self,
        screen_pt: gpui::Point<gpui::Pixels>,
        shift_held: bool,
        click_count: usize,
        ctrl_held: bool,
        cx: &mut Context<Self>,
    ) {
        if self.place_armed_note(screen_pt) || self.open_layer_hit(screen_pt, cx) {
            return;
        }
        self.mode_click(screen_pt, shift_held, click_count, ctrl_held, cx);
    }

    /// In Select mode, open what a non-OSM layer has under `screen_pt` (a
    /// note, an extension's marker); the click is used then. A click on
    /// anything else goes on to the mode. OSM features are not layer hits:
    /// `select::click` resolves those.
    fn open_layer_hit(
        &mut self,
        screen_pt: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) -> bool {
        use osm_gpui::layers::LayerHit;
        if self.mode() != EditMode::Select {
            return false;
        }
        match self.layer_manager.hit_test_point(&self.viewport, screen_pt) {
            Some((_, LayerHit::Note(id))) => {
                self.close_vector_feature();
                self.notes.pending_open = Some(id);
                true
            }
            Some((layer, LayerHit::VectorFeature(info))) => {
                self.select_vector_feature(layer, info);
                true
            }
            Some((_, LayerHit::ExtensionMarker { extension, marker })) => {
                self.close_vector_feature();
                self.extension_marker_clicked(&extension, &marker, cx);
                true
            }
            Some((_, LayerHit::LivePhoto(id))) => {
                self.close_vector_feature();
                self.open_live_photo(&id, cx);
                true
            }
            // Reference features only describe themselves when no OSM
            // feature is under the click (`select::click`).
            Some((_, LayerHit::ReferenceFeature(_))) | None => {
                self.close_vector_feature();
                false
            }
        }
    }

    /// Edit-time server limit: whether growing way `way_id` by `by` nodes
    /// would pass the server's way-node maximum. If so, say so in the status
    /// bar and return true (the caller abandons the edit). A way already over
    /// the limit stays editable otherwise: only growing it is refused.
    fn refuse_way_growth(&mut self, layer_id: LayerId, way_id: WayId, by: usize) -> bool {
        let len = self
            .layer_manager
            .find_layer(layer_id)
            .and_then(|l| l.as_editable())
            .and_then(|e| e.way_node_ids(way_id))
            .map_or(0, |nodes| nodes.len());
        match osm_gpui::limits::way_over_limit(len + by, osm_gpui::limits::way_full_message) {
            Some(message) => {
                self.set_status(message);
                true
            }
            None => false,
        }
    }

    fn sync_selection_to_layers(&mut self) {
        // Drop any selected feature whose owning layer is gone or hidden, so
        // the right panel never shows info for a feature not drawn on the map.
        let layer_manager = &self.layer_manager;
        self.selected.retain(|sel| {
            layer_manager
                .find_layer(sel.layer_id)
                .map(|l| l.is_visible())
                .unwrap_or(false)
        });

        let selected = self.selected.clone();
        for layer in self.layer_manager.layers_mut() {
            let layer_id = layer.id();
            let Some(editable) = layer.as_editable_mut() else {
                continue;
            };
            let matching: Vec<osm_gpui::selection::FeatureRef> = selected
                .iter()
                .filter(|s| s.layer_id == layer_id)
                .cloned()
                .collect();
            editable.set_highlight(&matching);
        }
    }

    /// A notched mouse wheel (line deltas) zooms at the cursor. A trackpad or
    /// other precise-scrolling device (pixel deltas) pans, as in native Mac
    /// apps — unless Cmd or Ctrl is held, which makes it zoom instead.
    fn handle_scroll(&mut self, event: &ScrollWheelEvent, cx: &mut Context<Self>) {
        if self.circle_scroll(event) {
            cx.notify();
            return;
        }
        let position = self.window_to_map(event.position);
        let zoom_modifier = event.modifiers.platform || event.modifiers.control;
        // Read live so the Settings switch applies at once, without a restart.
        // Only the zoom paths are inverted; panning and pinch are not.
        let invert = osm_gpui::settings_store::snapshot().invert_scroll_zoom;
        let changed = match event.delta {
            gpui::ScrollDelta::Lines(delta) => self
                .viewport
                .zoom_by_wheel(position, Viewport::scroll_zoom_step(delta.y, invert)),
            gpui::ScrollDelta::Pixels(delta) if zoom_modifier => {
                let step = Viewport::scroll_zoom_step(delta.y.to_f64() as f32, invert);
                self.viewport.zoom_by_scroll_pixels(position, px(step))
            }
            gpui::ScrollDelta::Pixels(delta) => self.viewport.pan_by_scroll(delta),
        };
        if changed {
            cx.notify();
        }
    }

    /// Trackpad pinch: zoom around the point under the fingers.
    fn handle_pinch(&mut self, event: &gpui::PinchEvent, cx: &mut Context<Self>) {
        let position = self.window_to_map(event.position);
        if self.viewport.zoom_by_pinch(position, event.delta) {
            cx.notify();
        }
    }

    /// Start a pan-drag of the map (right or middle button, or the left
    /// button while Space is held). Deliberately leaves `self.pointer.interaction`
    /// alone so the drag can never turn into a click or a box-select.
    fn start_pan_drag(&mut self, position: gpui::Point<gpui::Pixels>, cx: &mut Context<Self>) {
        self.viewport.handle_mouse_down(position);
        cx.notify();
    }

    fn end_pan_drag(&mut self, cx: &mut Context<Self>) {
        self.viewport.handle_mouse_up();
        cx.notify();
    }

    /// Pointer travel (in px) below which a right-button press/release pair
    /// counts as a click rather than a pan.
    const CLICK_SLOP: f64 = 4.0;

    /// Right-button release on the map. Panning has already been ended by the
    /// caller; if the pointer barely moved since the press this was a click,
    /// so open the context menu at the cursor.
    fn finish_right_press(
        &mut self,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(down) = self.pointer.right_press.take() else {
            return;
        };
        if (position - down).magnitude() < Self::CLICK_SLOP {
            self.open_context_menu(position, window, cx);
        }
    }

    /// Open the selection-actions context menu at `position` (window
    /// coordinates). A right-click on a feature outside the selection first
    /// selects that feature, replacing the selection (as in Finder and iD);
    /// on empty map with nothing selected no menu opens. Only the actions
    /// applicable to the selection are listed.
    fn open_context_menu(
        &mut self,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use gpui_component::menu::{PopupMenu, PopupMenuItem};

        if self.mode() != EditMode::Select {
            return;
        }
        let map_pos = self.window_to_map(position);
        let per_layer = self.layer_manager.hit_test_all(&self.viewport, map_pos);
        let mut hit = osm_gpui::selection::resolve_hits(per_layer);
        // A click on a drawn lane is a click on its road, as for a left click.
        if hit.is_none() {
            hit = self.lane_body_hit(map_pos);
        }
        if let Some(hit) = hit {
            if !self.selected.contains(&hit) {
                self.set_selection(vec![hit]);
                cx.notify();
            }
        }
        // On a lane of the selected road: choose it, and offer its attributes
        // at the top of the menu.
        let lane_plan = if self.select_lane_at(map_pos) {
            self.lane_menu_plan()
        } else {
            None
        };
        // A click on an open way of the active layer can split it right there.
        self.dialogs.split_target = hit.and_then(|hit| self.split_target_at(hit, map_pos));
        let split_here = self.dialogs.split_target.is_some();
        if self.selected.is_empty() {
            return;
        }

        let env = selection_actions::ActionEnv {
            selection: &self.selected,
            active_layer: self.active_layer,
            layers: &self.layer_manager,
            clipboards: &self.clipboards,
            todo: &self.todo.list,
        };
        let actions: Vec<&'static selection_actions::SelectionAction> =
            selection_actions::SelectionAction::applicable(&env).collect();
        if actions.is_empty() && lane_plan.is_none() {
            return;
        }

        let settings = settings_store::snapshot();
        let focus = self.focus_handle.clone();
        // One existing object: its server history can be shown.
        let history_item = self.object_history_unavailable().is_none();
        let menu = PopupMenu::build(window, cx, move |mut menu, window, cx| {
            use selection_actions::ContextGroup;
            menu = menu.action_context(focus).min_w(px(190.0));
            if let Some(plan) = &lane_plan {
                menu = plan.add_to(menu, window, cx);
                if !actions.is_empty() {
                    menu = menu.separator();
                }
            }
            // One block per group, in group order; the table order holds
            // within a block.
            let mut sorted = actions.clone();
            sorted.sort_by_key(|a| a.context_group());
            let mut previous: Option<ContextGroup> = None;
            let item = |action: &'static selection_actions::SelectionAction| {
                let label = action.label();
                let shortcut = action.shortcut_label(&settings);
                PopupMenuItem::element(move |_, cx| {
                    gpui_component::h_flex()
                        .w_full()
                        .gap_6()
                        .justify_between()
                        .child(label.clone())
                        .children(
                            shortcut
                                .clone()
                                .map(|s| div().text_color(cx.theme().muted_foreground).child(s)),
                        )
                })
                .action(Box::new(RunSelectionAction {
                    id: action.id.into(),
                }))
            };
            for action in sorted {
                let group = action.context_group();
                if previous.is_some_and(|p| p != group) {
                    menu = menu.separator();
                }
                previous = Some(group);
                menu = menu.item(item(action));
            }
            let zoom_label = tr!("menu.view.zoom_to_selection");
            menu = menu.separator().item(
                PopupMenuItem::element(move |_, _| div().child(zoom_label.clone()))
                    .action(Box::new(ZoomToSelection)),
            );
            if split_here {
                let label = tr!("action.split_here.label");
                menu = menu.separator().item(
                    PopupMenuItem::element(move |_, _| div().child(label.clone()))
                        .action(Box::new(SplitWayHere)),
                );
            }
            if history_item {
                let label = tr!("menu.edit.show_history");
                menu = menu.separator().item(
                    PopupMenuItem::element(move |_, _| div().child(label.clone()))
                        .action(Box::new(history_actions::ShowObjectHistory)),
                );
            }
            menu
        });
        let dismiss = cx.subscribe(&menu, |this, _menu, _: &gpui::DismissEvent, cx| {
            // The menu has already handed focus back to the map.
            this.pointer.context_menu = None;
            cx.notify();
        });
        self.pointer.context_menu = Some(ContextMenuState {
            menu,
            position,
            _dismiss: dismiss,
        });
        cx.notify();
    }

    /// Where a right-click at `map_pos` (map coordinates) on `hit` would split
    /// a way: `hit` must be an open way of the active, editable layer, with
    /// the click near enough to one of its loaded segments.
    fn split_target_at(
        &self,
        hit: osm_gpui::selection::FeatureRef,
        map_pos: gpui::Point<gpui::Pixels>,
    ) -> Option<dialogs::SplitTarget> {
        if hit.kind != osm_gpui::selection::FeatureKind::Way
            || self.active_layer != Some(hit.layer_id)
        {
            return None;
        }
        let layer = self.layer_manager.find_layer(hit.layer_id)?;
        let editable = layer.as_editable()?;
        let way = WayId(hit.id);
        let nodes = editable.way_node_ids(way)?;
        if nodes.len() < 3 || (nodes.len() >= 4 && nodes.first() == nodes.last()) {
            return None;
        }
        let (_, a, b, _, at) = layer.as_osm()?.snap_to_way_where(
            &self.viewport,
            map_pos,
            osm_gpui::snap::WAY_SNAP_TOLERANCE_PX * 2.0,
            |w| w == way,
        )?;
        // `snap_to_way_where` counts only loaded nodes: find the segment by
        // its end nodes instead.
        let segment = nodes.windows(2).position(|w| w[0] == a && w[1] == b)?;
        Some(dialogs::SplitTarget {
            layer_id: hit.layer_id,
            way,
            segment,
            at,
        })
    }

    /// Context menu "Split Way Here": ask which part keeps the way's history.
    fn on_split_way_here(&mut self, _: &SplitWayHere, window: &mut Window, cx: &mut Context<Self>) {
        use osm_gpui::ui::split_way_dialog::{DialogEvent, KeepPart, SplitWayDialog};

        if self.dialogs.split_way_dialog.is_some() || self.edits_blocked(cx) {
            return;
        }
        let Some(target) = self.dialogs.split_target else {
            return;
        };
        let dialog = cx.new(|cx| SplitWayDialog::new(window, cx));
        self.open_dialog(
            |d| &mut d.split_way_dialog,
            dialog,
            move |this, _entity, event: &DialogEvent, cx| {
                if let DialogEvent::Chosen(part) = event {
                    // An upload may have started while the dialog was open.
                    if !this.edits_blocked(cx) {
                        let keep = match part {
                            KeepPart::First => selection_actions::KeepHistory::First,
                            KeepPart::Second => selection_actions::KeepHistory::Second,
                        };
                        this.split_way_now(target, keep);
                    }
                }
                true
            },
            cx,
        );
    }

    /// Carry out the split chosen in the dialog, as one undo step.
    fn split_way_now(&mut self, t: dialogs::SplitTarget, keep: selection_actions::KeepHistory) {
        let Some(editable) = self
            .layer_manager
            .find_layer_mut(t.layer_id)
            .and_then(|l| l.as_editable_mut())
        else {
            return;
        };
        match selection_actions::split_way_at(editable, t.layer_id, t.way, t.segment, t.at, keep) {
            Ok((ops, label)) => {
                self.undo_stack.push(UndoableAction::edit(
                    t.layer_id,
                    EditLabel::Text(label.clone()),
                    ops,
                ));
                self.set_status(label);
            }
            Err(message) => self.set_status(message),
        }
    }

    /// A click outside the open context menu closes it.
    fn dismiss_context_menu(
        &mut self,
        _: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pointer.context_menu = None;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// The open context menu as an element: a window-sized transparent
    /// backdrop that swallows the click that dismisses the menu (so it
    /// doesn't also change the selection underneath), with the menu itself
    /// anchored at the click point and nudged to stay inside the window.
    fn render_context_menu(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        use gpui::Focusable as _;

        let state = self.pointer.context_menu.as_ref()?;
        let menu = state.menu.clone();
        // The menu takes Esc and arrow keys through its own focus.
        if !menu.focus_handle(cx).contains_focused(window, cx) {
            menu.focus_handle(cx).focus(window, cx);
        }
        let size = window.viewport_size();
        Some(
            gpui::deferred(
                gpui::anchored().child(
                    div()
                        .w(size.width)
                        .h(size.height)
                        .occlude()
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(Self::dismiss_context_menu),
                        )
                        .on_mouse_down(
                            gpui::MouseButton::Right,
                            cx.listener(Self::dismiss_context_menu),
                        )
                        .child(
                            gpui::anchored()
                                .position(state.position)
                                .snap_to_window_with_margin(px(8.0))
                                .anchor(gpui::Anchor::TopLeft)
                                .child(menu),
                        ),
                ),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }

    /// Bare-key map navigation: arrows pan a quarter of the view, `+`/`=`
    /// and `-` zoom a level. Returns whether `key` was one of those.
    fn handle_navigation_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let size = self.viewport.transform.screen_size;
        if let Some((dx, dy)) =
            interaction::arrow_key_pan(key, (size.width.as_f32(), size.height.as_f32()))
        {
            self.viewport.transform.pan_by_pixels(px(dx), px(dy));
            cx.notify();
            return true;
        }
        match key {
            "=" | "+" => self.zoom_by(1.0, cx),
            "-" => self.zoom_by(-1.0, cx),
            _ => return false,
        }
        true
    }

    /// Add a newly-loaded OSM dataset as a new layer. Called directly by
    /// `menu::open_osm_file` (once its background parse completes) and by
    /// the script harness's `ScriptCommand::LoadOsm`.
    ///
    /// `edits` are the pending local edits the file recorded (empty for a
    /// plain server extract); they stay pending in the new layer.
    pub(crate) fn add_osm_dataset(
        &mut self,
        name: String,
        data: OsmData,
        edits: &osm_gpui::osm::FileEdits,
        cx: &mut Context<Self>,
    ) {
        let file_name = if name.is_empty() {
            "OSM".to_string()
        } else {
            name
        };
        let candidate = self.layer_manager.unique_name(&file_name);
        let data = Arc::new(data);
        let layer_id = self.layer_manager.alloc_id();
        let layer = OsmLayer::new_with_edits_styled(
            layer_id,
            candidate,
            data.clone(),
            edits,
            osm_gpui::style::custom::active_stylesheet(),
        );
        self.layer_manager.add_layer(Box::new(layer));
        if self.active_layer.is_none() {
            self.active_layer = Some(layer_id);
        }
        if !self.first_dataset_fitted {
            self.fit_to_osm_data(&data);
            self.first_dataset_fitted = true;
        }
        self.data_generation += 1;
        self.status_message = None;
        cx.notify();
    }

    /// Add a parsed GPX or GeoJSON file as a read-only reference layer (see
    /// `layers::reference_layer`) above the imagery and below the data
    /// layers, and zoom to its extent. It never becomes the active layer.
    pub(crate) fn add_reference_dataset(
        &mut self,
        name: String,
        data: osm_gpui::reference::ReferenceData,
        cx: &mut Context<Self>,
    ) {
        let name = if name.is_empty() {
            data.format.tag().to_string()
        } else {
            name
        };
        let candidate = self.layer_manager.unique_name(&name);
        let extent = data.extent();
        let layer_id = self.layer_manager.alloc_id();
        let layer =
            osm_gpui::layers::reference_layer::ReferenceLayer::new(layer_id, candidate, data);
        self.layer_manager.add_layer(Box::new(layer));
        if let Some(extent) = extent {
            self.fit_to_extent(extent);
        }
        self.status_message = None;
        cx.notify();
    }

    /// Pan/zoom to an extent; a single point is centred at an editing zoom
    /// (see `fit_bounds_to_viewport`).
    fn fit_to_extent(&mut self, extent: GeoBounds) {
        let size = self.viewport.transform.screen_size;
        let (center, zoom) = osm_gpui::coordinates::fit_bounds_to_viewport(
            extent,
            size.width.to_f64(),
            size.height.to_f64(),
        );
        self.jump_to(center, zoom);
    }

    /// The topmost visible reference feature under `screen_pt`, described
    /// for the status bar.
    fn reference_feature_at(&self, screen_pt: gpui::Point<gpui::Pixels>) -> Option<String> {
        self.layer_manager
            .layers()
            .iter()
            .rev()
            .filter(|layer| layer.is_visible())
            .find_map(
                |layer| match layer.hit_test_point(&self.viewport, screen_pt) {
                    Some(osm_gpui::layers::LayerHit::ReferenceFeature(i)) => {
                        layer.as_reference()?.data().features.get(i)
                    }
                    _ => None,
                },
            )
            .map(osm_gpui::reference::describe)
    }

    /// The point of a visible reference layer to snap a new node to: the
    /// nearest vertex, marker or point on a segment within the snap
    /// tolerance. Topmost layer first.
    fn reference_snap_at(&self, screen_pt: gpui::Point<gpui::Pixels>) -> Option<LatLon> {
        self.layer_manager
            .layers()
            .iter()
            .rev()
            .filter(|layer| layer.is_visible())
            .filter_map(|layer| layer.as_reference())
            .find_map(|layer| {
                layer.snap(
                    &self.viewport,
                    screen_pt,
                    osm_gpui::layers::reference_layer::HIT_TOLERANCE_PX,
                )
            })
    }

    /// The `(name, .osm document)` of the layer the script command
    /// `export_layer` writes: the active OSM layer, or with none active the
    /// first layer that has anything to export.
    fn exportable_layer(&self) -> Option<(String, String)> {
        self.active_layer
            .and_then(|id| self.layer_manager.find_layer(id))
            .into_iter()
            .chain(
                self.layer_manager
                    .layers()
                    .iter()
                    .map(|layer| layer.as_ref()),
            )
            .find_map(|layer| Some((layer.name().to_string(), layer.as_osm()?.export_xml()?)))
    }

    /// Apply a `LayerRequest`, adding the corresponding layer. Called
    /// directly by menu handlers (via `with_map_viewer`) and by the custom
    /// imagery dialog's `Submitted` event.
    fn apply_layer_request(&mut self, req: LayerRequest, cx: &mut Context<Self>) {
        match req {
            LayerRequest::OsmCarto => {
                if self
                    .layer_manager
                    .layer_named("OpenStreetMap Carto")
                    .is_none()
                {
                    let layer_id = self.layer_manager.alloc_id();
                    let tile_layer = TileLayer::new(layer_id, self.tile_cache.clone()).with_offset(
                        self.saved_imagery_offset(
                            osm_gpui::layers::tile_layer::OSM_CARTO_IMAGERY_ID,
                        ),
                    );
                    self.layer_manager.add_layer(Box::new(tile_layer));
                }
            }
            LayerRequest::Imagery {
                name,
                url_template,
                min_zoom,
                max_zoom,
                attribution,
                imagery_id,
                tile_size,
            } => {
                let candidate = self.layer_manager.unique_name(&name);
                let layer_id = self.layer_manager.alloc_id();
                let imagery_id = imagery_id.unwrap_or_else(|| format!("custom:{url_template}"));
                let offset = self.saved_imagery_offset(&imagery_id);
                let layer = TileLayer::new_with_template(
                    layer_id,
                    candidate,
                    url_template,
                    self.tile_cache.clone(),
                )
                .with_min_zoom(min_zoom)
                .with_max_zoom(max_zoom)
                .with_attribution(attribution)
                .with_imagery_id(imagery_id)
                .with_offset(offset)
                .with_tile_size(tile_size);
                self.layer_manager.add_layer(Box::new(layer));
            }
        }
        cx.notify();
    }

    fn get_layer_stats(&self) -> (usize, usize, usize) {
        let osm_gpui::layers::LayerStats {
            cached_files,
            osm_nodes,
            osm_ways,
        } = self.layer_manager.layer_stats();

        // Calculate visible tiles
        let zoom_level = self.viewport.zoom_level();
        let tile_zoom = zoom_level
            .round()
            .clamp(0.0, osm_gpui::coordinates::MAX_MAP_ZOOM) as u32;
        let bounds_geo = self.viewport.visible_bounds();
        let visible_tiles = tiles::tiles_covering_geo(&bounds_geo, tile_zoom);
        let total_tiles = visible_tiles.len();

        (total_tiles, cached_files, osm_nodes + osm_ways)
    }

    /// Begin dragging the side panel's resize handle from window x `x`.
    pub(crate) fn start_side_panel_resize(&mut self, x: f32, cx: &mut Context<Self>) {
        self.side_panel_resize = Some((x, self.side_panel_width));
        cx.notify();
    }

    fn drag_side_panel_resize(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some((start_x, start_width)) = self.side_panel_resize else {
            return;
        };
        // The button was released somewhere that never delivered the
        // mouse-up (outside the window): stop here.
        if event.pressed_button != Some(gpui::MouseButton::Left) {
            self.finish_side_panel_resize(cx);
            return;
        }
        self.side_panel_width = osm_gpui::ui::style::resized_side_panel_width(
            start_width,
            start_x,
            event.position.x.as_f32(),
        );
        cx.notify();
    }

    /// End a side panel resize drag and remember the new width.
    fn finish_side_panel_resize(&mut self, cx: &mut Context<Self>) {
        if self.side_panel_resize.take().is_none() {
            return;
        }
        let width = Some(self.side_panel_width);
        if settings_store::snapshot().side_panel_width != width {
            settings_store::update(true, |s| s.side_panel_width = width);
        }
        cx.notify();
    }

    fn set_status(&mut self, message: impl Into<SharedString>) {
        self.status_message = Some((message.into(), Instant::now()));
    }

    /// Show the newest failed save of settings, logins or other saved state
    /// (queued by the hook installed in `main`, from any thread).
    fn show_save_failures(&mut self) {
        let newest = SAVE_FAILURE_MESSAGES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .next_back();
        if let Some(message) = newest {
            self.set_status(message);
        }
    }

    fn expire_status(&mut self) {
        if let Some((_, set_at)) = &self.status_message {
            if set_at.elapsed() > Duration::from_secs(5) {
                self.status_message = None;
            }
        }
    }

    /// Flip the debug overlay. Called directly from the `View > Toggle Debug
    /// Overlay` menu handler (via `with_map_viewer`).
    pub(crate) fn toggle_debug_overlay(&mut self, cx: &mut Context<Self>) {
        self.show_debug_overlay = !self.show_debug_overlay;
        cx.notify();
    }

    /// Show or hide the downloaded-area wash and refresh the View menu so its
    /// checkmark matches. Window-scoped (see `on_toggle_downloaded_area`).
    pub(crate) fn set_show_downloaded_area(&mut self, show: bool, cx: &mut Context<Self>) {
        if self.show_downloaded_area == show {
            return;
        }
        self.show_downloaded_area = show;
        let (center, state) = self.imagery_menu_context();
        rebuild_menus(&mut *cx, center, state, self.menu_toggles());
        cx.notify();
    }

    /// View > Show Downloaded Area: flip the wash.
    fn on_toggle_downloaded_area(
        &mut self,
        _: &ToggleDownloadedArea,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_show_downloaded_area(!self.show_downloaded_area, cx);
    }

    /// Window-scoped handler for the `AddCustomImagery` action; see
    /// `on_upload_to_osm` for why the global handler alone is not enough.
    fn on_open_custom_imagery_dialog(
        &mut self,
        _: &AddCustomImagery,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_custom_imagery_dialog(window, cx);
    }

    /// Open the "Add Custom Imagery…" dialog, if one isn't already open.
    /// Called from the menu handler (via `with_map_viewer_in`). Unlike an
    /// inline tag edit, the dialog has no post-paint focus requirement, so it
    /// can be built outside a render pass.
    pub(crate) fn open_custom_imagery_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialogs.custom_imagery_dialog.is_some() {
            return;
        }
        let dialog =
            cx.new(|cx| osm_gpui::ui::custom_imagery_dialog::CustomImageryDialog::new(window, cx));
        self.open_dialog(
            |d| &mut d.custom_imagery_dialog,
            dialog,
            |this, _entity, event: &osm_gpui::ui::custom_imagery_dialog::DialogEvent, cx| {
                use osm_gpui::ui::custom_imagery_dialog::DialogEvent;
                if let DialogEvent::Submitted(entry) = event {
                    this.add_custom_imagery(entry.clone(), cx);
                }
                true
            },
            cx,
        );
    }

    /// Save a new custom imagery source, show it as a layer, and have the
    /// Imagery menu list it.
    fn add_custom_imagery(&mut self, entry: CustomImageryEntry, cx: &mut Context<Self>) {
        self.apply_layer_request(
            LayerRequest::Imagery {
                name: entry.name.clone(),
                url_template: entry.url_template.clone(),
                min_zoom: Some(entry.min_zoom),
                max_zoom: Some(entry.max_zoom),
                attribution: entry.attribution_info(),
                imagery_id: None,
                tile_size: entry.tile_size,
            },
            cx,
        );
        append_custom_imagery(entry);
        self.menu_sync.last_menu_center = None;
        cx.notify();
    }

    /// Window-scoped handler for the `AddEsriImagery` action; see
    /// `on_upload_to_osm` for why the global handler alone is not enough.
    fn on_open_esri_layer_dialog(
        &mut self,
        _: &AddEsriImagery,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_esri_layer_dialog(window, cx);
    }

    /// Open the Esri (ArcGIS REST) layer browser, if it isn't already open.
    pub(crate) fn open_esri_layer_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use osm_gpui::ui::esri_layer_dialog::{DialogEvent, EsriLayerDialog};
        if self.dialogs.esri_layer_dialog.is_some() {
            return;
        }
        let http = self.http.clone();
        let dialog = cx.new(|cx| EsriLayerDialog::new(http, window, cx));
        self.open_dialog(
            |d| &mut d.esri_layer_dialog,
            dialog,
            |this, _entity, event: &DialogEvent, cx| {
                if let DialogEvent::Submitted(entry) = event {
                    this.add_custom_imagery(entry.clone(), cx);
                }
                true
            },
            cx,
        );
    }

    /// Handle the `Quit` action. Registered as a window-scoped `.on_action` listener, not through
    /// `MAP_VIEWER_HANDLE`: GPUI checks the window out of `App` during dispatch, so
    /// `with_map_viewer_in` silently fails. The listener is handed the `&mut Window` the
    /// unsaved-changes dialog needs.
    fn on_quit(&mut self, _: &Quit, window: &mut Window, cx: &mut Context<Self>) {
        use osm_gpui::transfer::{quit_decision, QuitDecision};
        let unsaved = self
            .layer_manager
            .layers()
            .iter()
            .filter_map(|l| l.as_osm())
            .any(|l| self.has_unsaved_work(l));
        match quit_decision(
            osm_gpui::transfer::blocks_edits(self.transfer.as_ref()),
            unsaved,
        ) {
            QuitDecision::Quit => cx.quit(),
            QuitDecision::ConfirmUnsaved => self.show_quit_confirm_dialog(window, cx),
            QuitDecision::UploadInProgress => self.refuse_quit_during_upload(cx),
        }
    }

    /// Quitting mid-upload is refused: between two changesets the layer and
    /// the server would disagree, and the next upload would send the first
    /// changeset's objects again.
    pub(crate) fn refuse_quit_during_upload(&mut self, cx: &mut Context<Self>) {
        self.set_status(tr!("status.upload_blocks_quit"));
        cx.notify();
    }

    /// Open the "unsaved changes" quit-confirmation dialog, if one isn't
    /// already open. Called by `on_quit` and by the `on_window_should_close`
    /// hook. Like `open_custom_imagery_dialog`, it can be built outside a
    /// render pass.
    pub(crate) fn show_quit_confirm_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialogs.quit_confirm_dialog.is_some() {
            return;
        }
        let dialog =
            cx.new(|cx| osm_gpui::ui::quit_confirm_dialog::QuitConfirmDialog::new(window, cx));
        self.open_dialog(
            |d| &mut d.quit_confirm_dialog,
            dialog,
            |_this, _entity, event: &osm_gpui::ui::quit_confirm_dialog::DialogEvent, cx| {
                use osm_gpui::ui::quit_confirm_dialog::DialogEvent;
                if matches!(event, DialogEvent::ConfirmQuit) {
                    cx.quit();
                }
                true
            },
            cx,
        );
    }

    /// Handle the app menu's "About" item. Window-scoped (like `on_quit`)
    /// so the dialog can be built with the `Window` handed to the dispatch.
    fn on_show_about(&mut self, _: &ShowAbout, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialogs.about_dialog.is_some() {
            return;
        }
        let dialog = cx.new(|cx| osm_gpui::ui::about_dialog::AboutDialog::new(window, cx));
        self.open_dialog(
            |d| &mut d.about_dialog,
            dialog,
            |_this, _entity, _event: &osm_gpui::ui::about_dialog::DialogEvent, _cx| true,
            cx,
        );
    }

    /// Open the upload-review dialog, if one isn't already open — either
    /// showing the "nothing to upload" status or the dialog itself,
    /// depending on whether any layer has changes. Called directly by
    /// `menu::upload_to_osm` (via `with_map_viewer_in`).
    pub(crate) fn open_upload_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let signed_in_name =
            auth::stored_display_name(&auth::oauth_base_for(&settings_store::api_base_url()));
        self.open_upload_dialog_as(signed_in_name.as_deref(), window, cx);
    }

    /// Open the upload dialog again for the same set of changes, after a
    /// confirmation interrupted it.
    pub(crate) fn reopen_upload_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let signed_in_name =
            auth::stored_display_name(&auth::oauth_base_for(&settings_store::api_base_url()));
        self.open_upload_dialog_with(signed_in_name.as_deref(), false, window, cx);
    }

    /// File > Upload Selection: the upload dialog limited to the selected
    /// objects' changes and what they depend on (see `upload_scope`).
    pub(crate) fn open_upload_selection_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let signed_in_name =
            auth::stored_display_name(&auth::oauth_base_for(&settings_store::api_base_url()));
        self.open_upload_selection_dialog_as(signed_in_name.as_deref(), window, cx);
    }

    fn open_upload_selection_dialog_as(
        &mut self,
        signed_in_name: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialogs.upload_dialog.is_some() {
            return;
        }
        let mut scope = UploadScope::default();
        for layer in self
            .layer_manager
            .layers()
            .iter()
            .filter_map(|l| l.as_osm())
        {
            if let Some((current, original)) = layer.autosave_snapshot() {
                scope.add_layer(
                    layer.id(),
                    &original,
                    &current,
                    &layer.diff_for_upload(),
                    &self.selected,
                );
            }
        }
        self.upload_scope = Some(scope);
        if self.pending_uploads().is_empty() {
            self.set_status(tr!("status.nothing_selected_to_upload"));
            cx.notify();
            return;
        }
        self.open_upload_dialog_with(signed_in_name, false, window, cx);
    }

    /// What the upload being prepared would send: each modified layer's id,
    /// name and changes, limited to `upload_scope` when there is one.
    fn pending_uploads(&self) -> Vec<(LayerId, String, osm_gpui::layers::diff::LayerDiff)> {
        self.layer_manager
            .layers()
            .iter()
            .filter_map(|l| l.as_osm())
            .filter(|l| l.is_modified())
            .filter_map(|l| {
                let diff = l.diff_for_upload();
                let diff = match &self.upload_scope {
                    Some(scope) => scope.filter(l.id(), diff),
                    None => diff,
                };
                (!diff.is_empty()).then(|| (l.id(), l.name().to_string(), diff))
            })
            .collect()
    }

    /// How many pending changes an upload of the selection leaves behind;
    /// `None` when everything is being uploaded.
    fn changes_left_out_of_upload(&self) -> Option<usize> {
        self.upload_scope.as_ref()?;
        let total = |(c, m, d): (usize, usize, usize)| c + m + d;
        let all: usize = self
            .layer_manager
            .layers()
            .iter()
            .filter_map(|l| l.as_osm())
            .filter(|l| l.is_modified())
            .map(|l| total(l.diff_for_upload().counts()))
            .sum();
        let sent: usize = self
            .pending_uploads()
            .iter()
            .map(|(_, _, d)| total(d.counts()))
            .sum();
        Some(all.saturating_sub(sent))
    }

    /// Whether any layer has changes to upload (enables File > Upload to OSM).
    pub(crate) fn has_uploadable_changes(&self) -> bool {
        self.layer_manager
            .layers()
            .iter()
            .filter_map(|l| l.as_osm())
            .any(|l| l.is_modified())
    }

    /// Keep File > Upload to OSM disabled while no layer has changes. The
    /// menus are rebuilt (deferred, as this runs during a render) only when
    /// the answer differs from the one they were last built for.
    fn sync_upload_menu(&mut self, cx: &mut Context<Self>) {
        let can_upload = self.has_uploadable_changes();
        if can_upload != self.menu_sync.upload_menu_enabled {
            self.menu_sync.upload_menu_enabled = can_upload;
            cx.defer(menu::rebuild_menus_for_live_viewer);
        }
    }

    /// Keep the View > label checkmarks in step with the settings (changed
    /// from the menu, Settings or a script). Rebuilds the menus, deferred as
    /// this runs during a render, only when the toggles differ from the ones
    /// they were last built for.
    fn sync_label_menu(&mut self, cx: &mut Context<Self>) {
        let vis = osm_gpui::settings_store::snapshot().label_visibility();
        let lanes = osm_gpui::settings_store::snapshot().show_lanes_on_map;
        if vis != self.menu_sync.label_visibility || lanes != self.menu_sync.lanes {
            self.menu_sync.label_visibility = vis;
            self.menu_sync.lanes = lanes;
            cx.defer(menu::rebuild_menus_for_live_viewer);
        }
    }

    /// Keep the Imagery menu's OpenGeofiction maps in step with the server
    /// (changed in Settings, or by `--api-server`). Rebuilds the menus,
    /// deferred as this runs during a render, only when it changed.
    fn sync_server_menu(&mut self, cx: &mut Context<Self>) {
        let ogf = settings_store::is_ogf_server(&settings_store::api_base_url());
        if ogf != self.menu_sync.ogf_imagery {
            self.menu_sync.ogf_imagery = ogf;
            cx.defer(menu::rebuild_menus_for_live_viewer);
        }
    }

    /// Window-scoped handler for the `UploadToOsm` action (File > Upload to
    /// OSM and its shortcut). Registered on the render tree like `on_quit`:
    /// the global `menu::upload_to_osm` handler runs while this window is
    /// checked out for the dispatch, so its window lookup fails silently.
    fn on_upload_to_osm(&mut self, _: &UploadToOsm, window: &mut Window, cx: &mut Context<Self>) {
        // The menu item is disabled without changes; the shortcut does nothing too.
        if !self.has_uploadable_changes() {
            return;
        }
        self.open_upload_dialog(window, cx);
    }

    /// Window-scoped handler for File > Upload Selection (see
    /// `on_upload_to_osm`).
    fn on_upload_selection(
        &mut self,
        _: &UploadSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_upload_selection_dialog(window, cx);
    }

    /// Run the validator on the pending changes of every modified layer.
    /// Only created and modified objects (and what they affect) are checked.
    pub(crate) fn validation_report(&self) -> osm_gpui::validator::Report {
        let mut report = osm_gpui::validator::Report::default();
        for layer in self
            .layer_manager
            .layers()
            .iter()
            .filter_map(|l| l.as_osm())
        {
            if !layer.is_modified() {
                continue;
            }
            let Some(data) = layer.get_osm_data() else {
                continue;
            };
            report.add_layer(layer.id(), &data, &layer.diff_for_upload());
        }
        report
    }

    /// Window-scoped handler for Tools > Validate.
    fn on_validate(&mut self, _: &Validate, _window: &mut Window, cx: &mut Context<Self>) {
        self.show_validation(cx);
    }

    /// Select `features` and zoom to them (a click on a validator finding).
    fn show_features(
        &mut self,
        features: &[osm_gpui::selection::FeatureRef],
        cx: &mut Context<Self>,
    ) {
        self.set_selection(features.to_vec());
        self.fit_to_features(features);
        cx.notify();
    }

    /// `open_upload_dialog` with the signed-in account passed in (so tests
    /// don't depend on the on-disk token store). Always gives visible
    /// feedback: see `upload_dialog::plan_upload`.
    fn open_upload_dialog_as(
        &mut self,
        signed_in_name: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialogs.upload_dialog.is_none() {
            self.upload_scope = None;
        }
        self.open_upload_dialog_with(signed_in_name, false, window, cx);
    }

    /// The upload dialog as a script-only preview: it shows the pending
    /// edits and every control, needs no sign-in, and its Upload button
    /// never does anything (see `UploadDialog::set_preview`).
    pub(crate) fn open_upload_dialog_preview(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialogs.upload_dialog.is_none() {
            self.upload_scope = None;
        }
        self.open_upload_dialog_with(Some("preview"), true, window, cx);
    }

    fn open_upload_dialog_with(
        &mut self,
        signed_in_name: Option<&str>,
        preview: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialogs.upload_dialog.is_some()
            || self.dialogs.sign_in_dialog.is_some()
            || self.dialogs.notice_dialog.is_some()
        {
            return;
        }

        // A layer marked do not upload is never put in the dialog on its
        // own: its owner is asked first, naming the layer and why.
        if !preview {
            let protected = self.protected_upload_layers();
            if !protected.is_empty() {
                self.dialogs.pending_protection =
                    Some(dialogs::ProtectionPrompt::Upload(protected));
                cx.notify();
                return;
            }
        }

        let pending = self.pending_uploads();
        let summaries: Vec<osm_gpui::ui::upload_dialog::LayerSummary> = pending
            .iter()
            .map(|(_, name, diff)| {
                let (created, modified, deleted) = diff.counts();
                osm_gpui::ui::upload_dialog::LayerSummary {
                    layer_name: name.clone(),
                    created,
                    modified,
                    deleted,
                }
            })
            .collect();

        // Refuse up front what the server would reject: a way or relation
        // over its size limit. This comes before the sign-in check: it is
        // about the data, and signing in would not help. More changes than
        // one changeset holds are not refused: they are sent as several
        // changesets.
        let limits = osm_gpui::limits::Limits::for_server(&settings_store::api_base_url());
        let diffs: Vec<&osm_gpui::layers::diff::LayerDiff> =
            pending.iter().map(|(_, _, d)| d).collect();
        if let Err(violation) = osm_gpui::limits::check_upload(&diffs, &limits) {
            self.refuse_upload(
                &violation,
                pending.iter().map(|(id, ..)| *id).collect(),
                window,
                cx,
            );
            return;
        }
        use osm_gpui::ui::upload_dialog::{plan_upload, UploadPlan};
        let plan = if preview {
            UploadPlan::ShowDialog
        } else {
            plan_upload(signed_in_name, &summaries)
        };
        match plan {
            UploadPlan::SignIn => {
                // Uploading needs an OSM account; send signed-out users to
                // Settings instead of letting the upload fail for lack of a
                // token.
                self.show_sign_in_dialog(
                    osm_gpui::ui::sign_in_dialog::SignInPurpose::Upload,
                    window,
                    cx,
                );
                return;
            }
            UploadPlan::NothingToUpload => {
                self.set_status(tr!("status.nothing_to_upload"));
                cx.notify();
                return;
            }
            UploadPlan::ShowDialog => {}
        }

        let changesets =
            match osm_gpui::upload_chunks::plan_chunks(&diffs, limits.changeset_elements) {
                Ok(chunks) => chunks.len(),
                Err(e) => {
                    self.set_status(e.to_string());
                    cx.notify();
                    return;
                }
            };

        let dialog =
            cx.new(|cx| osm_gpui::ui::upload_dialog::UploadDialog::new(window, cx, summaries));
        dialog.update(cx, |dialog, cx| dialog.set_changesets(changesets, cx));
        // Layers restored from a run that died mid-upload: the same "may have
        // gone through" stop as after a lost response.
        if let Some(warning) = self.restored_upload_warning() {
            let in_flight = self.in_flight_features().len();
            dialog.update(cx, |dialog, cx| {
                dialog.fail_outcome_unknown(warning.into(), cx);
                dialog.set_in_flight(in_flight, cx);
            });
        }
        // Validated once, before the first changeset is opened.
        // An upload of the selection is checked on what it sends.
        let report = if self.upload_scope.is_some() {
            let mut report = osm_gpui::validator::Report::default();
            for (id, _, diff) in &pending {
                let layer = self.layer_manager.find_layer(*id).and_then(|l| l.as_osm());
                if let Some(data) = layer.and_then(|l| l.get_osm_data()) {
                    report.add_layer(*id, &data, diff);
                }
            }
            report
        } else {
            self.validation_report()
        };
        dialog.update(cx, |dialog, cx| dialog.set_validation(report, cx));
        let left_out = self.changes_left_out_of_upload();
        dialog.update(cx, |dialog, cx| dialog.set_selection_only(left_out, cx));
        // A draft typed earlier wins over what an extension suggests (a
        // MapRoulette challenge's check-in comment).
        let draft = if self.upload_comment_draft.is_empty() {
            self.remote_changeset_comment()
                .or_else(|| self.extension_changeset_comment())
        } else {
            Some(self.upload_comment_draft.clone())
        };
        if let Some(draft) = draft {
            dialog.update(cx, |dialog, cx| dialog.set_draft_comment(draft, window, cx));
        }
        // The sources: what was typed before the dialog was closed, else the
        // last uploaded text.
        let settings = settings_store::snapshot();
        let source = self
            .upload_source_draft
            .clone()
            .or_else(|| {
                self.remote_changeset
                    .as_ref()
                    .and_then(|h| h.source.clone())
            })
            .unwrap_or(settings.last_source);
        let imagery = self.visible_imagery_names();
        dialog.update(cx, |dialog, cx| {
            if !source.is_empty() {
                dialog.set_draft_source(source, window, cx);
            }
            dialog.set_imagery(imagery, cx);
            dialog.set_recent_comments(settings.recent_comments, cx);
            dialog.set_preview(preview, cx);
        });
        self.open_dialog(
            |d| &mut d.upload_dialog,
            dialog,
            |this, _entity, event: &osm_gpui::ui::upload_dialog::DialogEvent, cx| {
                use osm_gpui::ui::upload_dialog::DialogEvent;
                match event {
                    DialogEvent::Cancelled => {
                        this.close_upload_dialog_keeping_draft(cx);
                        true
                    }
                    DialogEvent::Upload {
                        comment,
                        source,
                        tags,
                    } => {
                        // The dialog stays open to show the upload's stage;
                        // `start_upload` closes it on success.
                        this.start_upload(comment.clone(), source.clone(), tags.clone(), cx);
                        false
                    }
                    DialogEvent::ShowInSidePanel => {
                        this.close_upload_dialog_keeping_draft(cx);
                        this.show_validation_expanded(cx);
                        true
                    }
                    DialogEvent::SelectInFlight => {
                        this.select_in_flight(cx);
                        false
                    }
                    DialogEvent::Conflict { action, conflict } => {
                        this.handle_conflict_action(*action, conflict.clone(), cx);
                        false
                    }
                }
            },
            cx,
        );
    }

    /// Report why the upload can't go ahead (see `limits::check_upload`) in
    /// a dialog that names the object and the limit (and in the status bar),
    /// and for a way or relation over its limit select it and zoom to it.
    /// `layers` are the layers the violation's `layer` index refers to, in
    /// diff order.
    fn refuse_upload(
        &mut self,
        violation: &osm_gpui::limits::LimitViolation,
        layers: Vec<LayerId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use osm_gpui::limits::LimitViolation;
        use osm_gpui::selection::{FeatureKind, FeatureRef};

        let target = match *violation {
            LimitViolation::WayTooLong { layer, id, .. } => {
                Some((layer, FeatureKind::Way, id.get()))
            }
            LimitViolation::RelationTooLarge { layer, id, .. } => {
                Some((layer, FeatureKind::Relation, id.get()))
            }
            LimitViolation::Unversioned { layer, kind, id } => Some((layer, kind, id)),
        };
        if let Some((layer, kind, id)) = target {
            if let Some(&layer_id) = layers.get(layer) {
                let feature = FeatureRef { layer_id, kind, id };
                self.set_selection(vec![feature]);
                self.fit_to_features(&[feature]);
            }
        }
        self.set_status(violation.message());
        let dialog = cx.new(|cx| {
            osm_gpui::ui::notice_dialog::NoticeDialog::new(
                tr!("dialog.upload.refused_title"),
                violation.message(),
                window,
                cx,
            )
        });
        self.open_dialog(
            |d| &mut d.notice_dialog,
            dialog,
            |_this, _entity, _event: &osm_gpui::ui::notice_dialog::DialogEvent, _cx| true,
            cx,
        );
    }

    /// Show the sign-in prompt, worded for `purpose` (upload or notes).
    /// "Open Settings" closes it and opens the Settings window; Cancel/Esc
    /// just closes it. Nothing continues after sign-in in either flow: the
    /// user repeats the action once signed in.
    pub(crate) fn show_sign_in_dialog(
        &mut self,
        purpose: osm_gpui::ui::sign_in_dialog::SignInPurpose,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dialog =
            cx.new(|cx| osm_gpui::ui::sign_in_dialog::SignInDialog::new(purpose, window, cx));
        self.open_dialog(
            |d| &mut d.sign_in_dialog,
            dialog,
            |_this, _entity, event: &osm_gpui::ui::sign_in_dialog::DialogEvent, cx| {
                use osm_gpui::ui::sign_in_dialog::DialogEvent;
                if matches!(event, DialogEvent::OpenSettings) {
                    // Deferred so the window is opened outside this entity update.
                    cx.defer(move |cx| crate::menu::open_settings_page(None, cx));
                }
                true
            },
            cx,
        );
    }

    /// Open Settings inside the window on `page` (the first when `None`),
    /// or switch the open one to `page`.
    pub(crate) fn open_settings(
        &mut self,
        page: Option<osm_gpui::ui::settings_window::SettingsPage>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use osm_gpui::ui::settings_window::{SettingsEvent, SettingsWindow};
        if let Some(settings) = &self.dialogs.settings {
            if let Some(page) = page {
                settings.update(cx, |s, cx| s.show_page(page, cx));
            }
            return;
        }
        let view = cx.new(|cx| SettingsWindow::new(page, window, cx));
        let extensions = self.new_extensions_page(window, cx);
        view.update(cx, |s, cx| s.set_extensions_page(extensions, cx));
        self.open_dialog(
            |d| &mut d.settings,
            view,
            |this, _entity, event: &SettingsEvent, cx| {
                let closed = matches!(event, SettingsEvent::Closed);
                match event {
                    SettingsEvent::Closed => this.extensions_page_closed(),
                    SettingsEvent::KeybindingsChanged => {
                        cx.defer(crate::menu::apply_keybindings_change);
                    }
                    SettingsEvent::MapStyleChanged => this.apply_map_style(cx),
                    SettingsEvent::OverlaysChanged => this.reload_overlays(cx),
                }
                cx.notify();
                closed
            },
            cx,
        );
    }

    /// Run the full upload sequence (create changeset -> build+upload
    /// osmChange -> close changeset -> reconcile local layers) on the
    /// background executor, one changeset per chunk of the pending changes.
    ///
    /// If the changeset is created but the upload itself fails, the changeset
    /// is closed again before the failure is reported (see
    /// `osm_upload::run_upload`). A refusal by the server (409/410/412) is
    /// handed to the dialog as a conflict the user can act on; see
    /// `handle_conflict_action`.
    fn start_upload(
        &mut self,
        comment: String,
        source: String,
        tags: osm_gpui::changeset_tags::ChangesetTags,
        cx: &mut Context<Self>,
    ) {
        let Some((layer_ids, diffs)) = self.upload_preflight(cx) else {
            return;
        };

        let progress = TransferHandle::new(TransferKind::Upload, TransferPhase::OpeningChangeset);
        self.status_message = None;
        self.transfer = Some(progress.clone());
        if let Some(dialog) = &self.dialogs.upload_dialog {
            dialog.update(cx, |dialog, cx| dialog.begin_transfer(progress.clone(), cx));
        }
        self.poll_transfer(progress.clone(), cx);
        cx.notify();

        let base_url = settings_store::api_base_url();
        let max_elements = osm_gpui::limits::Limits::for_server(&base_url).changeset_elements;
        let driver = {
            let refs: Vec<&osm_gpui::layers::diff::LayerDiff> = diffs.iter().collect();
            match osm_gpui::upload_chunks::UploadDriver::plan(&refs, max_elements, &tags) {
                Ok(driver) => driver,
                Err(e) => {
                    self.transfer = None;
                    if let Some(dialog) = &self.dialogs.upload_dialog {
                        let message = e.to_string();
                        dialog.update(cx, |dialog, cx| dialog.fail(message.into(), cx));
                    }
                    self.set_status(e.to_string());
                    cx.notify();
                    return;
                }
            }
        };
        drop(diffs);
        self.spawn_upload_task(driver, layer_ids, progress, source, comment, cx);
    }

    /// Checks that must pass before an upload starts. On success returns the
    /// ids of the modified OSM layers and their diffs; otherwise reports why
    /// (status bar and/or dialog) and returns `None`.
    fn upload_preflight(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<(Vec<LayerId>, Vec<osm_gpui::layers::diff::LayerDiff>)> {
        // The script-only preview can never upload.
        if self
            .dialogs
            .upload_dialog
            .as_ref()
            .is_some_and(|d| d.read(cx).is_preview())
        {
            return None;
        }
        // A scripted run never uploads anywhere but the development server,
        // whatever key or click reached this point.
        if let Some(refusal) =
            script_harness::scripted_upload_refusal(&settings_store::api_base_url())
        {
            if let Some(dialog) = &self.dialogs.upload_dialog {
                let message = refusal.clone();
                dialog.update(cx, |dialog, cx| dialog.fail(message.into(), cx));
            }
            self.set_status(refusal);
            cx.notify();
            return None;
        }
        // Layers are looked up by `LayerId`, not name (names aren't unique); the name is
        // captured only for the changeset XML.
        let (layer_ids, diffs): (Vec<LayerId>, Vec<osm_gpui::layers::diff::LayerDiff>) = self
            .pending_uploads()
            .into_iter()
            .map(|(id, _, diff)| (id, diff))
            .unzip();

        if diffs.is_empty() {
            self.set_status(tr!("status.nothing_to_upload"));
            cx.notify();
            return None;
        }

        // The same server object edited in two layers would be modified
        // twice in one changeset (the server answers 409), or one layer's
        // copy would get the other's new version. Refuse and say why.
        // Every pending edit counts, sent or not: applying the result to one
        // layer would also mark the other layer's edit as uploaded.
        let shared = {
            let all: Vec<osm_gpui::layers::diff::LayerDiff> = self
                .layer_manager
                .layers()
                .iter()
                .filter_map(|l| l.as_osm())
                .filter(|l| l.is_modified())
                .map(|l| l.diff_for_upload())
                .collect();
            let refs: Vec<&osm_gpui::layers::diff::LayerDiff> = all.iter().collect();
            osm_gpui::layers::diff::LayerDiff::shared_real_ids(&refs)
        };
        if let Some(&(kind, id)) = shared.first() {
            self.set_status(tr!(
                "status.upload_shared_objects",
                kind = kind,
                id = id,
                count = shared.len()
            ));
            cx.notify();
            return None;
        }

        if self.transfer.is_some() {
            self.set_status(tr!("transfer.busy"));
            cx.notify();
            return None;
        }

        Some((layer_ids, diffs))
    }

    /// Drive the upload chunk loop on a detached foreground task and report
    /// the outcome through `finish_upload`.
    fn spawn_upload_task(
        &mut self,
        mut driver: osm_gpui::upload_chunks::UploadDriver,
        layer_ids: Vec<LayerId>,
        progress: TransferHandle,
        source: String,
        comment: String,
        cx: &mut Context<Self>,
    ) {
        let base_url = settings_store::api_base_url();
        let oauth_base = auth::oauth_base_for(&base_url);
        // The chunks go one at a time: each is sent on the background
        // executor, and when it is accepted the layers are updated HERE, on
        // the foreground, before the next chunk is handed out. So the driver's
        // id map and the layers never disagree, and if the app is lost
        // between two chunks, what the layers still hold as pending is
        // exactly what the server has not got.
        let http = self.http.clone();
        cx.spawn(async move |this, cx| {
            let stop: Option<UploadStop> = loop {
                let Some(request) = driver.next_request() else {
                    break None;
                };
                // Durable before the first request of the chunk leaves: if the
                // app dies from here until the result is applied and
                // autosaved, the next start must know the server may have it.
                let marker_write = this
                    .update(cx, |this, _| {
                        this.upload_marker_prepare(osm_gpui::autosave::UploadMarker::for_request(
                            &base_url,
                            &request,
                            crate::autosave_driver::now_unix(),
                        ))
                    })
                    .ok()
                    .flatten();
                let (oauth_base, base_url, progress, http) = (
                    oauth_base.clone(),
                    base_url.clone(),
                    progress.clone(),
                    http.clone(),
                );
                let outcome = cx
                    .background_executor()
                    .spawn(async move {
                        if let Some(write) = &marker_write {
                            write.run();
                        }
                        osm_gpui::upload_chunks::send(
                            request,
                            http.as_ref(),
                            &base_url,
                            // May block on the system keychain's access prompt
                            // the first time; say so while it does (and only
                            // then). A refusal stops the upload with the edits
                            // and the saved login untouched.
                            &mut || {
                                auth::ensure_fresh_token_notify(
                                    http.as_ref(),
                                    &oauth_base,
                                    &mut || {
                                        progress.set_upload_phase(
                                            None,
                                            TransferPhase::WaitingForKeychain,
                                        )
                                    },
                                )
                                .map(|token| token.access_token)
                                .map_err(|e| e.to_string())
                            },
                            &mut |part, phase| {
                                // The changeset id goes to disk before the
                                // upload request is sent: a crash while it is
                                // in flight then still names the changeset.
                                if let Some(write) = &marker_write {
                                    write.observe(&phase);
                                }
                                progress.set_upload_phase(part, phase)
                            },
                        )
                    })
                    .await;
                let step = driver.record(outcome);
                let marker_after = osm_gpui::upload_chunks::marker_after(&step);
                match step {
                    osm_gpui::upload_chunks::Step::Apply(done) => {
                        let layer_ids = layer_ids.clone();
                        let applied = this.update(cx, |this, cx| {
                            // What stays behind may refer to a new object by
                            // its placeholder id in an undo step; find those
                            // before the ids change.
                            let orphaned = this.referrers_left_behind(&layer_ids, &done.chunk);
                            if let Some(scope) = &mut this.upload_scope {
                                scope.remap(&done.result);
                            }
                            for id in &layer_ids {
                                if let Some(layer) = this.layer_manager.find_layer_mut(*id) {
                                    osm_gpui::upload_chunks::apply_to_layer(layer, &done);
                                }
                            }
                            // To-do entries for created objects follow them
                            // to their new ids.
                            this.todo.list.remap_uploaded(&layer_ids, &done.result);
                            // The uploaded objects were last edited by the
                            // signed-in user, just now.
                            let now = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map_or(0, |d| d.as_secs() as i64);
                            this.remember_uploaded_edits(&done.result, done.changeset_id, now);
                            let (c, m, d) = done.chunk.counts();
                            this.live_announce_upload(done.changeset_id, c + m + d);
                            // History that names objects the server has now
                            // created or deleted can't be replayed (it holds
                            // placeholder ids or deleted objects).
                            let mut taint = uploaded_taint(&layer_ids, &done.chunk);
                            taint.extend(orphaned);
                            this.undo_stack.remove_touching(&taint);
                            this.data_generation += 1;
                            // The autosave must reflect the chunk just
                            // applied, now: a crash from here on must not
                            // offer the accepted objects for upload again.
                            this.autosave_now(cx);
                            this.upload_marker_after(marker_after, cx);
                            cx.notify();
                        });
                        if applied.is_err() {
                            // The view is gone; nothing more to update.
                            return;
                        }
                    }
                    osm_gpui::upload_chunks::Step::Stop(stopped) => {
                        let _ =
                            this.update(cx, |this, cx| this.upload_marker_after(marker_after, cx));
                        break Some(stopped.reason);
                    }
                }
            };
            let (total, accepted, last_changeset) =
                (driver.total(), driver.accepted(), driver.last_changeset());

            let _ = this.update(cx, |this, cx| {
                this.finish_upload(
                    stop,
                    UploadTally {
                        total,
                        accepted,
                        last_changeset,
                    },
                    &source,
                    &comment,
                    cx,
                );
            });
        })
        .detach();
    }

    /// For an upload of the selection: the ways and relations staying behind
    /// that refer to an object `chunk` creates, whose history can't be
    /// replayed once that object has its server id.
    fn referrers_left_behind(
        &self,
        layers: &[LayerId],
        chunk: &osm_gpui::layers::diff::LayerDiff,
    ) -> Vec<osm_gpui::selection::FeatureRef> {
        use osm_gpui::selection::{FeatureKind, FeatureRef};
        if self.upload_scope.is_none() {
            return Vec::new();
        }
        let nodes: std::collections::HashSet<NodeId> =
            chunk.created_nodes.iter().map(|n| n.id).collect();
        let ways: std::collections::HashSet<i64> =
            chunk.created_ways.iter().map(|w| w.id.get()).collect();
        let mut out = Vec::new();
        for &layer_id in layers {
            let layer = self.layer_manager.find_layer(layer_id);
            let Some(data) = layer.and_then(|l| l.as_osm()?.get_osm_data()) else {
                continue;
            };
            out.extend(
                data.ways
                    .values()
                    .filter(|w| w.nodes.iter().any(|n| nodes.contains(n)))
                    .map(|w| FeatureRef {
                        layer_id,
                        kind: FeatureKind::Way,
                        id: w.id.get(),
                    }),
            );
            out.extend(
                data.relations
                    .iter()
                    .filter(|r| {
                        r.members.iter().any(|m| match m.member_type {
                            osm_gpui::MemberType::Node => nodes.contains(&NodeId(m.reference)),
                            osm_gpui::MemberType::Way => ways.contains(&m.reference),
                            osm_gpui::MemberType::Relation => false,
                        })
                    })
                    .map(|r| FeatureRef {
                        layer_id,
                        kind: FeatureKind::Relation,
                        id: r.id.get(),
                    }),
            );
        }
        out
    }

    /// Final step of `start_upload`, run on the foreground once the chunk loop
    /// ends: on success, close the dialog and report the changeset; on a stop,
    /// leave the dialog open on the conflict or error.
    fn finish_upload(
        &mut self,
        stop: Option<UploadStop>,
        tally: UploadTally,
        source: &str,
        comment: &str,
        cx: &mut Context<Self>,
    ) {
        let UploadTally {
            total,
            accepted,
            last_changeset,
        } = tally;
        let this = self;
        this.transfer = None;
        this.data_generation += 1;
        match stop {
            None => {
                this.dialogs.upload_dialog = None;
                this.upload_comment_draft.clear();
                // What an outside program suggested still applies to the
                // changes an upload of the selection left behind.
                if this.upload_scope.take().is_none() || !this.has_uploadable_changes() {
                    this.remote_changeset = None;
                }
                this.last_uploaded_changeset = Some(last_changeset).filter(|&c| c > 0);
                if last_changeset > 0 {
                    this.extensions_upload_finished(vec![last_changeset as i64], cx);
                }
                this.upload_source_draft = None;
                // Remember the source and comment for next time. Never
                // written to disk from a script run or a test.
                settings_store::remember_upload_text(source, comment, may_persist_settings());
                if accepted > 1 {
                    this.set_status(tr_count!(
                        "status.uploaded_many",
                        accepted,
                        changeset = last_changeset
                    ));
                } else {
                    this.set_status(tr!("status.uploaded", changeset = last_changeset));
                }
            }
            Some(why) => {
                // Every changeset accepted so far is already in the
                // layers (applied as it landed), so what is pending
                // is exactly what was not sent.
                if let Some(dialog) = this.dialogs.upload_dialog.clone() {
                    if accepted > 0 {
                        this.refresh_upload_dialog(&dialog, cx);
                    }
                    let partial = (total > 1).then_some((accepted, total));
                    dialog.update(cx, |dialog, _| dialog.set_partial(partial));
                }
                match why {
                    UploadStop::Refused(conflict) => {
                        // Keep the dialog open: it names the object
                        // and offers the ways forward.
                        let message = conflict.describe();
                        let view = this.conflict_view(conflict);
                        if let Some(dialog) = &this.dialogs.upload_dialog {
                            dialog.update(cx, |dialog, cx| dialog.fail_with_conflict(view, cx));
                        }
                        this.set_status(message);
                    }
                    UploadStop::OutcomeUnknown(message) => {
                        // The dialog says to check the server first
                        // and does not offer a plain retry.
                        if let Some(dialog) = &this.dialogs.upload_dialog {
                            dialog.update(cx, |dialog, cx| {
                                dialog.fail_outcome_unknown(message.clone().into(), cx)
                            });
                        }
                        this.set_status(message);
                    }
                    UploadStop::Failed(e) => {
                        // Keep the dialog open on the error so it can
                        // be read and the upload retried; the status
                        // bar gets the message too.
                        if let Some(dialog) = &this.dialogs.upload_dialog {
                            dialog.update(cx, |dialog, cx| dialog.fail(e.clone().into(), cx));
                        }
                        this.set_status(e);
                    }
                }
            }
        }
        cx.notify();
    }

    /// Close the upload dialog without uploading, remembering what was typed
    /// in the comment field so reopening it restores it.
    fn close_upload_dialog_keeping_draft(&mut self, cx: &mut Context<Self>) {
        if let Some(dialog) = self.dialogs.upload_dialog.take() {
            self.upload_comment_draft = dialog.read(cx).draft_comment(cx);
            self.upload_source_draft = Some(dialog.read(cx).draft_source(cx));
        }
    }

    /// Names of the visible imagery layers (tile layers other than the
    /// built-in OSM Carto map, which is the map style rather than imagery),
    /// in layer order, for the changeset's `imagery_used` tag.
    fn visible_imagery_names(&self) -> Vec<String> {
        self.layer_manager
            .layers()
            .iter()
            .filter(|l| {
                l.is_visible()
                    && l.as_imagery().is_some_and(|i| {
                        i.imagery_id() != osm_gpui::layers::tile_layer::OSM_CARTO_IMAGERY_ID
                    })
            })
            .map(|l| l.name().to_string())
            .collect()
    }

    /// Bring an open upload dialog's pending counts and changeset count up to
    /// date with the layers (after part of an upload went through).
    fn refresh_upload_dialog(
        &self,
        dialog: &gpui::Entity<osm_gpui::ui::upload_dialog::UploadDialog>,
        cx: &mut Context<Self>,
    ) {
        let pending = self.pending_uploads();
        let summaries: Vec<osm_gpui::ui::upload_dialog::LayerSummary> = pending
            .iter()
            .map(|(_, name, diff)| {
                let (created, modified, deleted) = diff.counts();
                osm_gpui::ui::upload_dialog::LayerSummary {
                    layer_name: name.clone(),
                    created,
                    modified,
                    deleted,
                }
            })
            .filter(|s| !s.is_empty())
            .collect();
        let limits = osm_gpui::limits::Limits::for_server(&settings_store::api_base_url());
        let diffs: Vec<&osm_gpui::layers::diff::LayerDiff> =
            pending.iter().map(|(_, _, d)| d).collect();
        let changesets = osm_gpui::upload_chunks::plan_chunks(&diffs, limits.changeset_elements)
            .map(|c| c.len())
            .unwrap_or(1);
        let left_out = self.changes_left_out_of_upload();
        dialog.update(cx, |dialog, cx| {
            dialog.set_pending(summaries, changesets, cx);
            dialog.set_selection_only(left_out, cx);
        });
    }

    /// The layer that holds `(kind, id)` or has it as a local deletion.
    fn conflict_layer(&self, kind: osm_gpui::selection::FeatureKind, id: i64) -> Option<LayerId> {
        self.layer_manager
            .layers()
            .iter()
            .find(|l| {
                l.as_editable()
                    .is_some_and(|e| e.has_feature(kind, id) || e.is_locally_deleted(kind, id))
            })
            .map(|l| l.id())
    }

    /// A refused upload plus what the loaded data says about its object:
    /// whether it can be shown, and whether the user deleted it.
    fn conflict_view(
        &self,
        conflict: osm_upload::UploadConflict,
    ) -> osm_gpui::ui::upload_dialog::ConflictView {
        let editables = || {
            self.layer_manager
                .layers()
                .iter()
                .filter_map(|l| l.as_editable())
        };
        let (located, deleted_locally) = match conflict.object {
            Some((kind, id)) => (
                editables().any(|e| e.has_feature(kind, id)),
                editables().any(|e| e.is_locally_deleted(kind, id)),
            ),
            None => (false, false),
        };
        osm_gpui::ui::upload_dialog::ConflictView {
            conflict,
            located,
            deleted_locally,
        }
    }

    /// Carry out the way forward the user picked for a refused upload.
    ///
    /// - Show: select the object and zoom to it. The dialog is closed so the
    ///   map is visible (File > Upload reopens it with the comment restored).
    /// - Keep mine / Use theirs: ask the server for the object's current
    ///   state on a worker thread (reading is public: no sign-in needed),
    ///   then `apply_resolution`; the dialog returns to its ready state.
    /// - Drop my change: forget the local delete, no network needed.
    fn handle_conflict_action(
        &mut self,
        action: osm_gpui::ui::upload_dialog::ConflictAction,
        conflict: osm_upload::UploadConflict,
        cx: &mut Context<Self>,
    ) {
        use osm_gpui::osm_api::ServerElement;
        use osm_gpui::ui::upload_dialog::ConflictAction;

        let Some((kind, id)) = conflict.object else {
            return;
        };
        match action {
            ConflictAction::Show => {
                if let Some(layer_id) = self.conflict_layer(kind, id) {
                    let feature = osm_gpui::selection::FeatureRef { layer_id, kind, id };
                    self.set_selection(vec![feature]);
                    self.fit_to_features(&[feature]);
                }
                self.close_upload_dialog_keeping_draft(cx);
                self.set_status(conflict.describe());
                cx.notify();
            }
            ConflictAction::DropMyChange => {
                let result = self.apply_resolution(action, kind, id, ServerElement::Gone);
                self.finish_resolution(conflict, result, cx);
            }
            ConflictAction::KeepMine | ConflictAction::UseTheirs => {
                let label = if action == ConflictAction::KeepMine {
                    tr!("dialog.upload.conflict.checking")
                } else {
                    tr!("dialog.upload.conflict.fetching")
                };
                if let Some(dialog) = &self.dialogs.upload_dialog {
                    dialog.update(cx, |dialog, cx| dialog.begin_resolving(label, cx));
                }
                cx.notify();
                let base_url = settings_store::api_base_url();
                let full = action == ConflictAction::UseTheirs;
                let http = self.http.clone();
                cx.spawn(async move |this, cx| {
                    let fetched = cx
                        .background_executor()
                        .spawn(async move {
                            osm_gpui::osm_api::fetch_element_with(
                                http.as_ref(),
                                &base_url,
                                None,
                                kind,
                                id,
                                full,
                            )
                        })
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        let result = match fetched {
                            Ok(server) => this.apply_resolution(action, kind, id, server),
                            Err(e) => Err(e.to_string().into()),
                        };
                        this.finish_resolution(conflict, result, cx);
                    });
                })
                .detach();
            }
        }
    }

    /// Show how resolving went: back to the ready dialog with a note, or the
    /// conflict again with the reason it didn't work.
    fn finish_resolution(
        &mut self,
        conflict: osm_upload::UploadConflict,
        result: Result<SharedString, SharedString>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(notice) => {
                if let Some(dialog) = &self.dialogs.upload_dialog {
                    dialog.update(cx, |dialog, cx| dialog.resolved(notice.clone(), cx));
                }
                self.set_status(notice);
            }
            Err(error) => {
                let view = self.conflict_view(conflict);
                if let Some(dialog) = &self.dialogs.upload_dialog {
                    dialog.update(cx, |dialog, cx| {
                        dialog.resolve_failed(view, error.clone(), cx)
                    });
                }
                self.set_status(error);
            }
        }
        cx.notify();
    }

    /// Change the loaded data to resolve a conflict on `(kind, id)`, given
    /// what the server has (`server`; ignored by "drop my change").
    ///
    /// - Keep mine moves the object's base version to the server's current
    ///   one; the local edit stays and so does the undo history (a version
    ///   isn't part of any history entry's effect, except that undoing a
    ///   delete restores the version it had then).
    /// - Use theirs replaces the object (and, for a way, its nodes) with the
    ///   server's copy, or removes it if the server deleted it. History steps
    ///   that name the object (for a way, also its old and new nodes) refer
    ///   to rewritten data and are removed, whole batches included; other
    ///   steps stay. The note says when steps were removed.
    /// - Drop my change forgets a local delete the server already did; the
    ///   steps naming the object go the same way (undoing the delete would
    ///   bring back an object the server no longer has).
    fn apply_resolution(
        &mut self,
        action: osm_gpui::ui::upload_dialog::ConflictAction,
        kind: osm_gpui::selection::FeatureKind,
        id: i64,
        server: osm_gpui::osm_api::ServerElement,
    ) -> Result<SharedString, SharedString> {
        use osm_gpui::ui::upload_dialog::ConflictAction;

        let name = osm_upload::describe_object(kind, id);
        let not_found = || tr!("upload_conflict.not_found", object = name);
        let layer_id = self.conflict_layer(kind, id).ok_or_else(not_found)?;

        let mut tainted: Vec<osm_gpui::selection::FeatureRef> = Vec::new();
        let changed = match action {
            ConflictAction::KeepMine => {
                let Some(version) = server.version(kind, id) else {
                    return Err(tr!("upload_conflict.keep_gone", object = name));
                };
                let layer = self.layer_manager.find_layer_mut(layer_id);
                let known = layer
                    .and_then(|l| l.as_editable_mut())
                    .is_some_and(|e| e.set_base_version(kind, id, version));
                if !known {
                    return Err(not_found());
                }
                return Ok(tr!("upload_conflict.kept_mine", object = name));
            }
            ConflictAction::UseTheirs => {
                // Which features' history can no longer be trusted: the
                // object, and for a way both its old local nodes and the
                // nodes of the server's copy (they are rewritten, restored
                // or dropped along with it).
                tainted.extend(self.resolution_taint(layer_id, kind, id, &server));
                self.layer_manager
                    .find_layer_mut(layer_id)
                    .and_then(|l| l.as_editable_mut())
                    .is_some_and(|e| e.adopt_server_element(kind, id, server))
            }
            ConflictAction::DropMyChange => {
                tainted.push(osm_gpui::selection::FeatureRef { layer_id, kind, id });
                self.layer_manager
                    .find_layer_mut(layer_id)
                    .and_then(|l| l.as_editable_mut())
                    .is_some_and(|e| e.forget_local_delete(kind, id))
            }
            ConflictAction::Show => return Err(not_found()),
        };
        if !changed {
            return Err(not_found());
        }

        let cleared = self.undo_stack.remove_touching(&tainted);
        self.data_generation += 1;
        self.pointer.hovered = None;
        // Drop anything selected that is no longer in the data.
        let still_there: Vec<osm_gpui::selection::FeatureRef> = self
            .selected
            .iter()
            .copied()
            .filter(|f| {
                self.layer_manager
                    .find_layer(f.layer_id)
                    .and_then(|l| l.as_editable())
                    .is_some_and(|e| e.has_feature(f.kind, f.id))
            })
            .collect();
        if still_there.len() != self.selected.len() {
            self.set_selection(still_there);
        }

        let mut note = match action {
            ConflictAction::DropMyChange => tr!("upload_conflict.dropped", object = name),
            _ => tr!("upload_conflict.used_theirs", object = name),
        }
        .to_string();
        if cleared > 0 {
            note.push(' ');
            note.push_str(&tr!("upload_conflict.undo_trimmed"));
        }
        Ok(note.into())
    }

    /// The features whose undo steps stop being sound when "Use theirs"
    /// replaces `(kind, id)` with `server`.
    fn resolution_taint(
        &self,
        layer_id: LayerId,
        kind: osm_gpui::selection::FeatureKind,
        id: i64,
        server: &osm_gpui::osm_api::ServerElement,
    ) -> Vec<osm_gpui::selection::FeatureRef> {
        use osm_gpui::selection::{FeatureKind, FeatureRef};
        let mut out = vec![FeatureRef { layer_id, kind, id }];
        if kind == FeatureKind::Way {
            let mut nodes: Vec<NodeId> = self
                .layer_manager
                .find_layer(layer_id)
                .and_then(|l| l.as_editable())
                .and_then(|e| e.way_node_ids(WayId(id)))
                .unwrap_or_default();
            if let osm_gpui::osm_api::ServerElement::Present(data) = server {
                if let Some(way) = data.ways.get(&WayId(id)) {
                    nodes.extend(way.nodes.iter().copied());
                }
            }
            out.extend(nodes.into_iter().map(|n| FeatureRef {
                layer_id,
                kind: FeatureKind::Node,
                id: n.get(),
            }));
        }
        out
    }

    /// Debug builds only, and only when `OSM_GPUI_DEBUG_TRANSFER` is set:
    /// freeze the UI in a transfer state so progress rendering can be
    /// screenshotted without a network. `upload` opens the upload dialog
    /// mid-upload; `download` / `download-total` show a running download
    /// (without / with a known size). Nothing is ever sent: the handles
    /// have no worker, and the dialog has no event subscription.
    #[cfg(debug_assertions)]
    fn debug_show_transfer_demo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(demo) = std::env::var("OSM_GPUI_DEBUG_TRANSFER") else {
            return;
        };
        match demo.as_str() {
            "upload" => {
                let handle = TransferHandle::new(
                    TransferKind::Upload,
                    TransferPhase::UploadingChanges {
                        count: 12,
                        changeset_id: 1,
                    },
                );
                let summaries = vec![osm_gpui::ui::upload_dialog::LayerSummary {
                    layer_name: "OSM data".to_string(),
                    created: 3,
                    modified: 8,
                    deleted: 1,
                }];
                let dialog = cx.new(|cx| {
                    osm_gpui::ui::upload_dialog::UploadDialog::new(window, cx, summaries)
                });
                dialog.update(cx, |dialog, cx| dialog.begin_transfer(handle.clone(), cx));
                self.dialogs.upload_dialog = Some(dialog);
                self.transfer = Some(handle);
            }
            "conflict" => {
                let summaries = vec![osm_gpui::ui::upload_dialog::LayerSummary {
                    layer_name: "OSM data".to_string(),
                    created: 3,
                    modified: 8,
                    deleted: 1,
                }];
                let view = osm_gpui::ui::upload_dialog::ConflictView {
                    conflict: osm_upload::UploadConflict::parse(
                        409,
                        "Version mismatch: Provided 3, server had: 4 of Node 12345",
                    ),
                    located: true,
                    deleted_locally: false,
                };
                let dialog = cx.new(|cx| {
                    osm_gpui::ui::upload_dialog::UploadDialog::new(window, cx, summaries)
                });
                dialog.update(cx, |dialog, cx| dialog.fail_with_conflict(view, cx));
                self.dialogs.upload_dialog = Some(dialog);
            }
            "download" | "download-total" => {
                let handle =
                    TransferHandle::new(TransferKind::Download, TransferPhase::Downloading);
                let total = (demo == "download-total").then_some(2_800_000);
                handle.set_bytes(1_400_000, total);
                self.transfer = Some(handle);
            }
            _ => {}
        }
    }

    /// Re-render about every `POLL_INTERVAL` (the status bar and, for an
    /// upload, its dialog) for as long as `progress` is the running
    /// transfer. The worker writes into the shared handle; this is the only
    /// thing that turns those writes into frames.
    fn poll_transfer(&mut self, progress: TransferHandle, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(osm_gpui::transfer::POLL_INTERVAL)
                .await;
            let still_running = this.update(cx, |this, cx| {
                let running = this
                    .transfer
                    .as_ref()
                    .is_some_and(|current| current.is_same(&progress));
                if running {
                    if let Some(dialog) = &this.dialogs.upload_dialog {
                        dialog.update(cx, |_, cx| cx.notify());
                    }
                    cx.notify();
                }
                running
            });
            if !still_running.unwrap_or(false) {
                break;
            }
        })
        .detach();
    }

    /// Abandon the running download (the status bar's Cancel button). The
    /// worker notices between chunks and drops the connection. Uploads are
    /// never cancellable (see `TransferProgress::is_cancellable`).
    pub(crate) fn cancel_transfer(&mut self, cx: &mut Context<Self>) {
        if let Some(transfer) = &self.transfer {
            if transfer.snapshot().is_cancellable() {
                transfer.cancel();
                cx.notify();
            }
        }
    }

    /// Restyle every open layer with the active MapCSS style (the built-in
    /// one when no custom style is active) and repaint.
    pub(crate) fn apply_map_style(&mut self, cx: &mut Context<Self>) {
        let sheet = osm_gpui::style::custom::active_stylesheet();
        for layer in self
            .layer_manager
            .layers_mut()
            .iter_mut()
            .filter_map(|l| l.as_osm_mut())
        {
            layer.set_stylesheet(sheet.clone());
        }
        cx.notify();
    }

    /// Kick off a background fetch of the OSM data within the current
    /// viewport bounds, applying the result to `self` on completion. Called
    /// from the `File > Download from OSM` menu handler (via
    /// `with_map_viewer`).
    pub(crate) fn request_download(&mut self, cx: &mut Context<Self>) {
        let bounds = self.viewport.visible_bounds();
        self.request_download_of(bounds, cx);
    }

    /// Download the OSM data in `bounds` into the editing layer.
    pub(crate) fn request_download_of(&mut self, bounds: GeoBounds, cx: &mut Context<Self>) {
        let base_url = settings_store::api_base_url();
        // Lazily (re)fetch the server's capabilities if there are none or the
        // server last reported itself offline; never blocks.
        osm_gpui::capabilities::ensure_fetched(self.http.clone(), &base_url);

        if osm_gpui::capabilities::for_server(&base_url).is_offline() {
            self.set_status(tr!("status.api_offline"));
            cx.notify();
            return;
        }

        if let Err(e) = osm_api::check_area(&bounds, &base_url) {
            self.set_status(e.to_string());
            cx.notify();
            return;
        }

        if self.transfer.is_some() {
            self.set_status(tr!("transfer.busy"));
            cx.notify();
            return;
        }

        let progress = TransferHandle::new(TransferKind::Download, TransferPhase::Requesting);
        self.status_message = None;
        self.transfer = Some(progress.clone());
        self.poll_transfer(progress.clone(), cx);
        cx.notify();

        let http = self.http.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    // Signed in when there is a login: the token may need a
                    // keychain read or a refresh over the network, hence this
                    // background thread. Without a login, or on any error, the
                    // request goes out anonymously (see `auth::read_token`).
                    let token = auth::read_token(http.as_ref(), &base_url);
                    osm_api::fetch_bbox_tracked_with(
                        http.as_ref(),
                        bounds,
                        &base_url,
                        token.as_deref(),
                        &progress,
                    )
                })
                .await;

            let _ = this.update(cx, |this, cx| match result {
                // The transfer stays "running" until the data is on the map,
                // so downloads stay one at a time and the next queued tile
                // sees the area this one added.
                Ok(data) => this.apply_download_off_thread(data, cx),
                Err(e) => {
                    this.transfer = None;
                    this.remote_pending = None;
                    this.data_generation += 1;
                    this.auto_fetch_queue.clear();
                    this.set_status(e.to_string());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Called every frame: when automatic downloading is on, start a settle
    /// timer whenever the view changes (see `osm_gpui::auto_fetch`).
    fn auto_fetch_frame(&mut self, cx: &mut Context<Self>) {
        let on = settings_store::snapshot().auto_fetch_data;
        let view = on.then(|| osm_gpui::auto_fetch::ViewKey::of(&self.viewport.transform));
        if let Some(started) = self.auto_fetch.frame(view) {
            self.start_auto_fetch_timer(started, cx);
        }
    }

    fn start_auto_fetch_timer(
        &mut self,
        started: osm_gpui::auto_fetch::ViewKey,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(osm_gpui::auto_fetch::SETTLE_DELAY)
                .await;
            let _ = this.update(cx, |this, cx| this.auto_fetch_settled(started, cx));
        })
        .detach();
    }

    /// The settle timer fired: if the view held still, download it when the
    /// layer does not already hold it.
    fn auto_fetch_settled(
        &mut self,
        started: osm_gpui::auto_fetch::ViewKey,
        cx: &mut Context<Self>,
    ) {
        use osm_gpui::auto_fetch::{tiles_to_fetch, Settled};
        let view = match self.auto_fetch.timer_fired(started) {
            Settled::Nothing => return,
            Settled::Wait(view) => {
                self.start_auto_fetch_timer(view, cx);
                return;
            }
            Settled::Check(view) => view,
        };
        if !settings_store::snapshot().auto_fetch_data {
            return;
        }
        self.auto_fetch.attempted(view);
        // The tiles of this view replace whatever the last view left queued.
        let known = self.auto_fetch_known_rects();
        self.auto_fetch_queue = tiles_to_fetch(&view, known.as_deref()).into();
        // If something is being transferred, its completion starts the queue.
        self.auto_fetch_next(cx);
    }

    /// The downloaded area of the layer a download would merge into: the
    /// active one if it is an OSM layer, otherwise `None` (the download
    /// creates one).
    fn auto_fetch_known_rects(&self) -> Option<Vec<osm_gpui::download_bounds::MercRect>> {
        self.active_layer
            .and_then(|id| self.layer_manager.find_layer(id))
            .and_then(|layer| layer.as_osm())
            .map(|osm| osm.download_rects().to_vec())
    }

    /// Download the next queued tile the layer does not already hold. Quiet:
    /// this is not something the user asked for, so an offline server or an
    /// unexpected refusal just drops the queue instead of nagging.
    fn auto_fetch_next(&mut self, cx: &mut Context<Self>) {
        if !settings_store::snapshot().auto_fetch_data {
            self.auto_fetch_queue.clear();
            return;
        }
        if self.transfer.is_some() {
            return;
        }
        let known = self.auto_fetch_known_rects();
        if matches!(known.as_deref(), Some([])) {
            self.auto_fetch_queue.clear();
            return;
        }
        let base_url = settings_store::api_base_url();
        osm_gpui::capabilities::ensure_fetched(self.http.clone(), &base_url);
        while let Some(tile) = self.auto_fetch_queue.pop_front() {
            if known
                .as_deref()
                .is_some_and(|rects| osm_gpui::auto_fetch::covers(rects, &tile))
            {
                continue;
            }
            if osm_gpui::capabilities::for_server(&base_url).is_offline()
                || osm_api::check_area(&tile, &base_url).is_err()
            {
                self.auto_fetch_queue.clear();
                return;
            }
            self.request_download_of(tile, cx);
            return;
        }
    }

    /// File > "Revert Changeset…": ask which changeset (`render` opens the
    /// dialog, which needs the window).
    ///
    /// `answer` is what to type into it and submit, for a script: a changeset
    /// number, or `last` for the changeset this session uploaded last.
    pub(crate) fn request_revert_dialog(&mut self, answer: Option<String>, cx: &mut Context<Self>) {
        if self.refuse_edit_during_upload() {
            cx.notify();
            return;
        }
        let answer = match answer.as_deref() {
            Some("last") => match self.last_uploaded_changeset {
                Some(id) => Some(id.to_string()),
                None => {
                    self.set_status("No changeset has been uploaded in this session.");
                    cx.notify();
                    return;
                }
            },
            _ => answer,
        };
        self.dialogs.request(dialogs::PendingOpen::Revert(answer));
        cx.notify();
    }

    fn open_revert_dialog(
        &mut self,
        answer: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use osm_gpui::ui::revert_changeset_dialog::{DialogEvent, RevertChangesetDialog};

        if self.dialogs.revert_dialog.is_some() {
            return;
        }
        let dialog = cx.new(|cx| RevertChangesetDialog::new(window, cx));
        self.open_dialog(
            |d| &mut d.revert_dialog,
            dialog.clone(),
            |this, entity, event: &DialogEvent, cx| match event {
                DialogEvent::Cancelled => true,
                DialogEvent::Submit(id) => {
                    this.start_revert(*id, entity.clone(), cx);
                    false
                }
            },
            cx,
        );
        if let Some(text) = answer {
            dialog.update(cx, |d, cx| {
                d.set_text(&text, window, cx);
                d.press_revert(cx);
            });
        }
    }

    /// Ask whether to run `action` (Delete, or Delete Way Segment) although
    /// that changes `names` (relations). Cancel is the default; only the
    /// confirm button runs it, and it skips this question the second time
    /// round.
    fn open_relation_delete_confirm(
        &mut self,
        action: &'static str,
        names: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use osm_gpui::ui::layer_protection_dialog::{DialogEvent, LayerProtectionDialog};

        if self.dialogs.relation_delete_dialog.is_some() {
            return;
        }
        let relations = if names.len() <= 3 {
            names
                .iter()
                .map(|n| format!("\"{n}\""))
                .collect::<Vec<_>>()
                .join(", ")
        } else {
            tr_count!("action.relation_count", names.len()).to_string()
        };
        let (title, message, button) = if action == "cut_features" {
            (
                tr!("action.cut_features.confirm.title"),
                tr!("action.cut_features.confirm.message", relations = relations),
                tr!("action.cut_features.confirm.button"),
            )
        } else if action == "delete_segment" {
            (
                tr!("action.delete_segment.confirm.title"),
                tr!(
                    "action.delete_segment.confirm.message",
                    relations = relations
                ),
                tr!("action.delete_segment.confirm.button"),
            )
        } else {
            (
                tr!("action.delete.confirm.title"),
                tr!("action.delete.confirm.message", relations = relations),
                tr!("action.delete.confirm.button"),
            )
        };
        let dialog = cx.new(|cx| LayerProtectionDialog::new(title, message, button, window, cx));
        self.open_dialog(
            |d| &mut d.relation_delete_dialog,
            dialog,
            |this, _entity, event: &DialogEvent, cx| {
                if matches!(event, DialogEvent::Confirmed) {
                    this.relation_delete_confirmed = true;
                    this.run_selection_action(action, cx);
                    this.relation_delete_confirmed = false;
                }
                true
            },
            cx,
        );
    }

    fn open_notice(
        &mut self,
        title: String,
        message: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use osm_gpui::ui::notice_dialog::{DialogEvent, NoticeDialog};

        if self.dialogs.notice_dialog.is_some() {
            // One notice at a time; try again next frame.
            self.dialogs
                .pending_opens
                .push(dialogs::PendingOpen::Notice(title, message));
            return;
        }
        let dialog = cx.new(|cx| NoticeDialog::new(title, message, window, cx));
        self.open_dialog(
            |d| &mut d.notice_dialog,
            dialog,
            |_, _, _: &DialogEvent, _| true,
            cx,
        );
    }

    /// Fetch changeset `id` and what it needs (in the background), then make
    /// the edits that undo it. The dialog stays open, busy, until then; a
    /// failure is shown in it.
    fn start_revert(
        &mut self,
        id: i64,
        dialog: Entity<osm_gpui::ui::revert_changeset_dialog::RevertChangesetDialog>,
        cx: &mut Context<Self>,
    ) {
        if self.transfer.is_some() {
            let busy = tr!("revert.busy").to_string();
            dialog.update(cx, |d, cx| d.fail(busy.into(), cx));
            return;
        }
        let base_url = settings_store::api_base_url();
        osm_gpui::capabilities::ensure_fetched(self.http.clone(), &base_url);
        if osm_gpui::capabilities::for_server(&base_url).is_offline() {
            let offline = tr!("status.api_offline").to_string();
            dialog.update(cx, |d, cx| d.fail(offline.into(), cx));
            return;
        }
        dialog.update(cx, |d, cx| d.begin(cx));

        let http = self.http.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    // Reading a changeset is public: like a download (see
                    // `auth::read_token`).
                    let token = auth::read_token(http.as_ref(), &base_url);
                    osm_gpui::changeset_revert::prepare(
                        http.as_ref(),
                        &base_url,
                        token.as_deref(),
                        id,
                    )
                })
                .await;

            let _ = this.update(cx, |this, cx| match result {
                Ok(prepared) => {
                    this.dialogs.revert_dialog = None;
                    this.apply_revert(prepared, cx);
                }
                Err(e) => {
                    let message = e.to_string();
                    dialog.update(cx, |d, cx| d.fail(message.into(), cx));
                }
            });
        })
        .detach();
    }

    /// Make the edits that undo a prepared changeset revert, in the active
    /// layer (or a new one) as one undo step, and say what was left alone.
    fn apply_revert(
        &mut self,
        prepared: osm_gpui::changeset_revert::Prepared,
        cx: &mut Context<Self>,
    ) {
        use osm_gpui::changeset_revert::apply;

        if self.refuse_edit_during_upload() {
            cx.notify();
            return;
        }
        let id = prepared.changeset;
        if prepared.plan.steps.is_empty() {
            let skipped = osm_gpui::changeset_revert::Report {
                skipped: prepared
                    .plan
                    .skipped
                    .iter()
                    .map(|(k, i, c)| {
                        (
                            *k,
                            *i,
                            osm_gpui::changeset_revert::SkipReason::Conflict(c.clone()),
                        )
                    })
                    .collect(),
                ..Default::default()
            };
            self.set_status(tr!("revert.nothing", id = id));
            self.queue_skipped_notice(&skipped);
            cx.notify();
            return;
        }

        let active = self.active_layer;
        let layer_id = match active.filter(|&l| {
            self.layer_manager
                .find_layer_mut(l)
                .is_some_and(|layer| layer.as_editable_mut().is_some())
        }) {
            Some(layer_id) => layer_id,
            None => {
                let name = self.layer_manager.unique_name(download_layer_name());
                let layer_id = self.layer_manager.alloc_id();
                let layer = OsmLayer::new_with_data_styled(
                    layer_id,
                    name,
                    Arc::new(OsmData::default()),
                    osm_gpui::style::custom::active_stylesheet(),
                );
                self.layer_manager.add_layer(Box::new(layer));
                self.note_download_origin(layer_id);
                self.active_layer = Some(layer_id);
                layer_id
            }
        };
        let Some(editable) = self
            .layer_manager
            .find_layer_mut(layer_id)
            .and_then(|l| l.as_editable_mut())
        else {
            return;
        };
        let (ops, report) = apply(layer_id, editable, &prepared);
        self.data_generation += 1;
        if !ops.is_empty() {
            self.undo_stack.push(UndoableAction::edit(
                layer_id,
                EditLabel::Text(tr!("revert.label", id = id).to_string()),
                ops,
            ));
        }
        let status = if report.skipped.is_empty() {
            tr!("revert.done_all", id = id, reverted = report.reverted)
        } else {
            tr!(
                "revert.done",
                id = id,
                reverted = report.reverted,
                skipped = report.skipped.len()
            )
        };
        self.set_status(status);
        self.queue_skipped_notice(&report);
        cx.notify();
    }

    /// Have `render` list the objects a revert left alone, if there were any.
    fn queue_skipped_notice(&mut self, report: &osm_gpui::changeset_revert::Report) {
        if report.skipped.is_empty() {
            return;
        }
        let message = format!(
            "{}\n\n{}",
            tr!("revert.notice_intro"),
            report.skipped_text(15)
        );
        self.dialogs.request(dialogs::PendingOpen::Notice(
            tr!("revert.notice_title").to_string(),
            message,
        ));
    }

    /// Put a finished download on the map without stalling the UI. Merging
    /// into an existing layer copies the whole dataset and rebuilds every
    /// derived table and spatial index, so that runs on a background thread
    /// (`OsmLayer::begin_download_merge`) and only the swap happens here. A
    /// result made stale by an edit in the meantime is redone from the new
    /// state. Without a layer to merge into, the data becomes a new layer
    /// the same way (`create_download_layer_off_thread`).
    fn apply_download_off_thread(&mut self, data: OsmData, cx: &mut Context<Self>) {
        // A Remote Control request for a new layer: never merge.
        if let Some(name) = self.remote_new_layer_name() {
            self.create_download_layer_off_thread(Arc::new(data), Some(name), cx);
            return;
        }
        // A layer marked "do not download into", or one downloaded from
        // another server (OpenStreetMap data while OpenHistoricalMap is in
        // use), never takes a merge: the data gets a layer of its own.
        let api_base_url = settings_store::api_base_url();
        let mergeable = self.active_layer.filter(|&id| {
            !self
                .layer_manager
                .find_layer(id)
                .and_then(|l| l.as_osm())
                .is_some_and(|o| o.protection().no_download)
                && !self.layer_from_other_server(id, &api_base_url)
        });
        if self.active_layer.is_some() && mergeable.is_none() {
            self.create_download_layer_off_thread(
                Arc::new(data),
                Some(crate::download_layer_name().to_string()),
                cx,
            );
            return;
        }
        let target = mergeable.and_then(|id| {
            let job = self
                .layer_manager
                .find_layer_mut(id)?
                .as_osm_mut()?
                .begin_download_merge();
            Some((id, job))
        });
        let data = Arc::new(data);
        let Some((layer_id, mut job)) = target else {
            self.create_download_layer_off_thread(data, None, cx);
            return;
        };
        cx.spawn(async move |this, cx| {
            loop {
                let incoming = data.clone();
                let merged = cx
                    .background_executor()
                    .spawn(async move { job.run((*incoming).clone()) })
                    .await;
                let retry = this.update(cx, |this, cx| {
                    let layer = this
                        .layer_manager
                        .find_layer_mut(layer_id)
                        .and_then(|l| l.as_osm_mut());
                    match layer {
                        Some(layer) => match swap_in(layer, merged) {
                            Ok(stats) => {
                                this.set_status(tr!(
                                    "status.downloaded",
                                    summary = stats.summary()
                                ));
                                this.finish_download(cx);
                                None
                            }
                            Err(_stale) => Some(layer.begin_download_merge()),
                        },
                        None => {
                            // The layer was closed meanwhile.
                            this.apply_download((*data).clone());
                            this.finish_download(cx);
                            None
                        }
                    }
                });
                match retry {
                    Ok(Some(next)) => job = next,
                    _ => break,
                }
            }
        })
        .detach();
    }

    /// Build the layer for a download that has nothing to merge into (every
    /// derived table and index) on a background thread, then add it and make
    /// it active. Its id and name are taken now; the stylesheet too. With
    /// `forced_name` the layer is always created (a request for a new layer
    /// under that name), where without it a layer that appeared meanwhile
    /// takes the data by merging.
    fn create_download_layer_off_thread(
        &mut self,
        data: Arc<OsmData>,
        forced_name: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let forced = forced_name.is_some();
        let name = self
            .layer_manager
            .unique_name(forced_name.as_deref().unwrap_or(download_layer_name()));
        let layer_id = self.layer_manager.alloc_id();
        let sheet = osm_gpui::style::custom::active_stylesheet();
        let built = data.clone();
        cx.spawn(async move |this, cx| {
            let layer = cx
                .background_executor()
                .spawn(async move { OsmLayer::new_with_data_styled(layer_id, name, built, sheet) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if !forced && this.active_layer.is_some() {
                    // A layer appeared meanwhile: merge into it instead.
                    this.apply_download_off_thread((*data).clone(), cx);
                    return;
                }
                this.install_download_layer(layer_id, layer);
                this.finish_download(cx);
            });
        })
        .detach();
    }

    /// Add a layer made from a download and make it the active one.
    fn install_download_layer(&mut self, layer_id: LayerId, layer: OsmLayer) {
        self.layer_manager.add_layer(Box::new(layer));
        self.note_download_origin(layer_id);
        self.active_layer = Some(layer_id);
        self.status_message = None;
    }

    /// The end of a successful download: the transfer is over and the data is
    /// on the map.
    fn finish_download(&mut self, cx: &mut Context<Self>) {
        self.transfer = None;
        self.data_generation += 1;
        // New data, new downloaded area: refetch the notes.
        if self.shows_notes() {
            self.refresh_notes(cx);
        }
        self.apply_remote_pending();
        self.auto_fetch_next(cx);
        cx.notify();
    }

    /// Put downloaded OSM data on the map. It is merged, by object id, into
    /// the active layer when there is one, keeping any local edits (see
    /// `osm_gpui::layers::merge`), so a second download extends the same
    /// dataset instead of duplicating objects in a new layer. With no active
    /// layer, the download becomes a new layer and is made active.
    fn apply_download(&mut self, data: OsmData) {
        let target = self
            .active_layer
            .and_then(|id| self.layer_manager.find_layer_mut(id))
            .and_then(|layer| layer.as_editable_mut());
        match target {
            Some(editable) => {
                let stats = editable.merge_download(data);
                self.set_status(tr!("status.downloaded", summary = stats.summary()));
            }
            None => {
                let name = self.layer_manager.unique_name(download_layer_name());
                let layer_id = self.layer_manager.alloc_id();
                let layer = OsmLayer::new_with_data_styled(
                    layer_id,
                    name,
                    Arc::new(data),
                    osm_gpui::style::custom::active_stylesheet(),
                );
                self.install_download_layer(layer_id, layer);
            }
        }
    }
}

/// `OsmLayer::finish_download_merge`, timed as `download.swap_in` (the one
/// part of a download merge that runs on the UI thread).
fn swap_in(
    layer: &mut OsmLayer,
    merged: osm_gpui::layers::osm_layer::MergedDownload,
) -> Result<osm_gpui::layers::merge::MergeStats, osm_gpui::layers::osm_layer::StaleMerge> {
    let _swap =
        osm_gpui::frame_stats::Scoped::new("download.swap_in", osm_gpui::frame_stats::start());
    layer.finish_download_merge(merged)
}

/// Name of the layer created by the first download: whose data it is ("OSM
/// data", "OHM data", ...), from the server in use.
fn download_layer_name() -> &'static str {
    settings_store::download_layer_name(&settings_store::api_base_url())
}

impl Render for MapViewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.window_bounds = Some(window.bounds());
        // Time between renders: while the map moves every frame, the whole
        // frame's cost (layout, paint, gpui's image uploads and drawing).
        if osm_gpui::frame_stats::enabled() {
            static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
            let now = std::time::Instant::now();
            let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(prev) = last.replace(now) {
                osm_gpui::frame_stats::record("frame.interval", now - prev);
            }
        }
        // Times building the element tree (not layout or paint).
        let _render_scope =
            osm_gpui::frame_stats::Scoped::new("view.render", osm_gpui::frame_stats::start());
        self.run_frame_syncs(window, cx);
        self.size_viewport_and_housekeep(window, cx);
        self.build_map_view(window, cx)
    }
}

impl MapViewer {
    /// Per-frame work that runs before the element tree is built: consume
    /// any pending script command, sync menus, open dialogs that need a
    /// render pass, advance the extension/overlay/notes frames, and finally
    /// signal the script bus that this frame's effects are visible.
    fn run_frame_syncs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Consume any pending script command first.
        self.process_script_command(window, cx);
        self.sync_upload_menu(cx);
        self.sync_label_menu(cx);
        self.sync_server_menu(cx);

        // Requests that need a render pass (they need the `Window`, or, for
        // inline edits, their inputs must be built in the pass that first
        // paints them — see `check_for_pending_tag_edit`). Everything else is
        // applied directly to `self` by menu handlers and task completions.
        self.check_for_pending_tag_edit(window, cx);
        self.check_for_pending_role_edit(window, cx);
        self.open_pending_dialogs(window, cx);
        self.sync_remote_consent(window, cx);
        self.check_for_pending_protection(window, cx);
        self.check_for_pending_restore(window, cx);
        self.notes_frame(window, cx);
        self.todo_frame();
        self.overlay_frame();
        self.extensions_frame(window, cx);
        self.sync_image_viewer();
        self.sweep_retired_images(window);
        self.canvas_frame(window, cx);
        self.pmtiles_frame(cx);
        self.maybe_rebuild_imagery_menu(cx);
        // Re-run the validator (debounced) if the edits changed since the
        // Validation section was last filled.
        self.watch_validation(cx);
        self.sync_history_local(cx);

        // Now it's safe to signal: the effects of this frame's commands
        // and pushes are visible.
        if let Some(bus) = SCRIPT_BUS.get() {
            bus.signal_done_and_frame();
        }
    }

    /// Size the viewport to the map area, run the per-frame auto-fetch and
    /// settings syncs, expire stale transient state, and make sure something
    /// has keyboard focus.
    fn size_viewport_and_housekeep(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Size the viewport to the map area: the window's content area (not
        // `window.bounds()`, which includes the title bar) minus the side
        // panels and the status bar.
        let window_size = window.viewport_size();
        let panel_width = px(self.side_panel_width);
        let left_panel_width = px(Self::MODE_PANEL_WIDTH);
        // A picture shown above the map takes some of its height.
        self.viewer_pane_height = self.image_viewer_pane_size(window_size).1;
        let map_size = gpui::size(
            window_size.width - panel_width - left_panel_width,
            window_size.height
                - px(status_bar::STATUS_BAR_HEIGHT)
                - menu::top_chrome_height()
                - px(self.viewer_pane_height),
        );
        self.viewport.update_size(map_size);
        self.auto_fetch_frame(cx);
        self.sync_date_filter_setting(cx);

        self.show_save_failures();
        self.expire_status();
        self.drop_stale_offset_adjust();
        self.drop_stale_photo_adjust();

        self.keep_dialog_focus(window, cx);
        self.refocus_map_after_modals(window, cx);

        // Keyboard shortcuts scoped to this view only match while focus is
        // somewhere inside it. With nothing focused at all — at launch, or
        // after a focused text input was removed — give focus to the map so
        // they (and the map's bare-key shortcuts) keep working.
        if window.focused(cx).is_none() {
            window.focus(&self.focus_handle, cx);
        }

        self.sync_selection_to_layers();
    }

    /// The map area's cursor and mouse, key, pinch and scroll handlers.
    fn attach_map_area_input(
        &self,
        area: gpui::Stateful<gpui::Div>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        area.cursor(match &self.offset_adjust {
            // Imagery is dragged with the left button: a hand.
            Some(adjust) if !self.viewport.is_dragging && !self.pointer.space_held => {
                if adjust.dragging() {
                    gpui::CursorStyle::ClosedHand
                } else {
                    gpui::CursorStyle::OpenHand
                }
            }
            _ => modes::pointer::map_cursor(
                // A New Note waiting for its click: a crosshair.
                if self.notes_armed() {
                    EditMode::Add
                } else {
                    self.mode()
                },
                self.viewport.is_dragging,
                self.pointer.space_held,
                self.pointer.hovered.is_some(),
            ),
        })
        // When the pointer leaves the map, drop everything that
        // tracks it: the hover highlight, the status bar's cursor
        // coordinates, and the drawing modes' rubber bands.
        .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
            if !*hovered {
                this.pointer.hovered = None;
                this.clear_vertex_preview();
                this.pointer.snap_preview = None;
                this.pointer.last_mouse_pos = None;
                this.live_pointer_left();
                cx.notify();
            }
        }))
        // The right and middle buttons pan the map. A right press
        // released without moving is a click instead: it opens
        // the selection-actions context menu.
        .map(|mut area| {
            for button in [gpui::MouseButton::Right, gpui::MouseButton::Middle] {
                let is_right = button == gpui::MouseButton::Right;
                area = area
                    .on_mouse_down(
                        button,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            if is_right {
                                this.pointer.right_press = Some(ev.position);
                            }
                            let position = this.window_to_map(ev.position);
                            this.start_pan_drag(position, cx);
                            // Alt-drag tilts and turns the map.
                            this.viewport.orbiting = ev.modifiers.alt;
                        }),
                    )
                    .on_mouse_up(
                        button,
                        cx.listener(move |this, ev: &MouseUpEvent, window, cx| {
                            this.end_pan_drag(cx);
                            if is_right {
                                this.finish_right_press(ev.position, window, cx);
                            }
                        }),
                    )
                    .on_mouse_up_out(
                        button,
                        cx.listener(move |this, _ev: &MouseUpEvent, _, cx| {
                            if is_right {
                                this.pointer.right_press = None;
                            }
                            this.end_pan_drag(cx);
                        }),
                    );
            }
            area
        })
        // Left button: selection, box-select, or move-drag if the
        // press lands on an already-selected feature — or a pan,
        // while Space is held.
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                this.on_left_press(ev, window, cx);
            }),
        )
        .on_mouse_up_out(
            gpui::MouseButton::Left,
            cx.listener(|this, _ev: &MouseUpEvent, _, cx| {
                if this.viewport.is_dragging {
                    this.end_pan_drag(cx);
                }
            }),
        )
        .on_key_up(cx.listener(|this, ev: &gpui::KeyUpEvent, _, cx| {
            if ev.keystroke.key == "space" && this.pointer.space_held {
                this.pointer.space_held = false;
                cx.notify();
            }
            if this.transform_key_released(&ev.keystroke.key) {
                cx.notify();
            }
        }))
        .on_pinch(cx.listener(|this, ev: &gpui::PinchEvent, _, cx| {
            this.handle_pinch(ev, cx);
        }))
        .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, window, cx| {
            this.on_map_key_down(ev, window, cx);
        }))
        .on_mouse_up(
            gpui::MouseButton::Left,
            cx.listener(|this, ev: &MouseUpEvent, _, cx| {
                this.on_left_release(ev, cx);
            }),
        )
        .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
            this.handle_mouse_move(ev, cx);
        }))
        .on_scroll_wheel(cx.listener(|this, ev: &ScrollWheelEvent, _, cx| {
            this.handle_scroll(ev, cx);
        }))
    }

    /// Register the window-level action handlers (menu and shortcut actions)
    /// on the root element.
    fn attach_view_actions(root: gpui::Div, cx: &mut Context<Self>) -> gpui::Div {
        root.on_action(cx.listener(Self::on_new_osm_layer))
            .on_action(cx.listener(Self::on_save_osm_file))
            .on_action(cx.listener(Self::on_save_osm_file_as))
            .on_action(cx.listener(Self::on_select_all))
            .on_action(cx.listener(Self::on_deselect_all))
            .on_action(cx.listener(Self::on_find))
            .on_action(cx.listener(Self::on_show_command_palette))
            .on_action(cx.listener(Self::on_go_to_place))
            .on_action(cx.listener(Self::on_show_object_history))
            .on_action(cx.listener(Self::on_delete_selection))
            .on_action(cx.listener(Self::on_zoom_in))
            .on_action(cx.listener(Self::on_set_camera))
            .on_action(cx.listener(|this, _: &SplitPartAcross, _, cx| {
                this.arm_part_tool(modes::part_tool::PartToolKind::SplitAcross);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &SplitPartAtHeight, _, cx| {
                this.arm_part_tool(modes::part_tool::PartToolKind::SplitHeight);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &AddBuildingPart, _, cx| {
                this.arm_part_tool(modes::part_tool::PartToolKind::AddPart);
                cx.notify();
            }))
            .on_action(cx.listener(Self::on_zoom_out))
            .on_action(cx.listener(Self::on_zoom_to_data))
            .on_action(cx.listener(Self::on_zoom_to_selection))
            .on_action(cx.listener(Self::on_zoom_to_active_layer))
            .on_action(cx.listener(Self::on_previous_view))
            .on_action(cx.listener(Self::on_next_view))
            .on_action(cx.listener(Self::on_zoom_to_layer))
            .on_action(cx.listener(Self::on_toggle_downloaded_area))
            .on_action(cx.listener(Self::on_download_gps_traces))
            .on_action(cx.listener(Self::on_toggle_notes))
            .on_action(cx.listener(Self::on_toggle_todo_list))
            .on_action(cx.listener(Self::on_start_live_session))
            .on_action(cx.listener(Self::on_join_live_session))
            .on_action(cx.listener(Self::on_open_join_live_session))
            .on_action(cx.listener(Self::on_copy_live_session_link))
            .on_action(cx.listener(Self::on_leave_live_session))
            .on_action(cx.listener(Self::on_set_overlay))
            .on_action(cx.listener(Self::on_manage_overlays))
            .on_action(cx.listener(Self::on_run_extension_command))
            .on_action(cx.listener(Self::on_install_dev_extension))
            .on_action(cx.listener(Self::on_manage_extensions))
            .on_action(cx.listener(Self::on_refresh_notes))
            .on_action(cx.listener(Self::on_new_note))
            .on_action(cx.listener(Self::on_minimize_window))
            .on_action(cx.listener(Self::on_zoom_window))
            .on_action(cx.listener(Self::on_move_layer))
            .on_action(cx.listener(Self::on_delete_layer))
            .on_action(cx.listener(Self::on_toggle_feature_filter))
            .on_action(cx.listener(Self::on_hide_other_feature_filters))
            .on_action(cx.listener(Self::on_edit_feature_filter))
            .on_action(cx.listener(Self::on_remove_feature_filter))
            .on_action(cx.listener(Self::on_reset_feature_filter))
            .on_action(cx.listener(Self::on_set_active_layer))
            .on_action(cx.listener(Self::on_find_tag_query))
            .on_action(cx.listener(Self::on_download_relation_members))
            .on_action(cx.listener(Self::on_open_tag_url))
            .on_action(cx.listener(Self::on_toggle_layer_visibility))
            .on_action(cx.listener(Self::on_clear_layer_protection))
            .on_action(cx.listener(Self::on_protect_layer))
            .on_action(cx.listener(Self::on_show_remote_consent_preview))
            .on_action(cx.listener(
                |this, _: &OpenSettingsEditing, window: &mut Window, cx: &mut Context<Self>| {
                    this.open_settings(
                        Some(osm_gpui::ui::settings_window::SettingsPage::Editing),
                        window,
                        cx,
                    );
                },
            ))
            .on_action(cx.listener(
                |this, _: &OpenSettingsAppearance, window: &mut Window, cx: &mut Context<Self>| {
                    this.open_settings(
                        Some(osm_gpui::ui::settings_window::SettingsPage::Appearance),
                        window,
                        cx,
                    );
                },
            ))
            .on_action(cx.listener(
                |this, _: &OpenSettingsShortcuts, window: &mut Window, cx: &mut Context<Self>| {
                    this.open_settings(
                        Some(osm_gpui::ui::settings_window::SettingsPage::Shortcuts),
                        window,
                        cx,
                    );
                },
            ))
            .on_action(cx.listener(
                |this, _: &OpenSettingsPresets, window: &mut Window, cx: &mut Context<Self>| {
                    this.open_settings(
                        Some(osm_gpui::ui::settings_window::SettingsPage::Presets),
                        window,
                        cx,
                    );
                },
            ))
            .on_action(cx.listener(Self::on_adjust_imagery_offset))
            .on_action(cx.listener(Self::on_adjust_layer_imagery_offset))
            .on_action(cx.listener(Self::on_set_gps_trace_style))
            .on_action(cx.listener(Self::on_reset_imagery_offset))
            .on_action(cx.listener(Self::on_reset_layer_imagery_offset))
            .on_action(cx.listener(Self::on_set_imagery_offset))
            .on_action(cx.listener(Self::on_add_photo_overlay))
            .on_action(cx.listener(Self::on_open_photo_overlay))
            .on_action(cx.listener(Self::on_adjust_layer_photo))
            .on_action(cx.listener(Self::on_set_mode))
            .on_action(cx.listener(Self::on_run_selection_action))
            .on_action(cx.listener(Self::on_run_lane_menu_item))
            .on_action(cx.listener(Self::on_split_way_here))
            .on_action(cx.listener(Self::on_undo))
            .on_action(cx.listener(Self::on_redo))
            .on_action(cx.listener(Self::on_apply_nsi_preset))
            .on_action(cx.listener(Self::on_change_feature_type))
            .on_action(cx.listener(Self::on_add_tag))
            .on_action(cx.listener(Self::on_quit))
            .on_action(cx.listener(Self::on_upload_to_osm))
            .on_action(cx.listener(Self::on_upload_selection))
            .on_action(cx.listener(Self::on_validate))
            .on_action(cx.listener(Self::on_open_custom_imagery_dialog))
            .on_action(cx.listener(Self::on_open_esri_layer_dialog))
            .on_action(cx.listener(Self::on_open_pmtiles_dialog))
            .on_action(cx.listener(Self::on_show_about))
            .on_action(cx.listener(Self::on_check_for_updates))
    }

    /// The map's canvas: the layer stack below the topmost canvas run, then a
    /// paint-time canvas for that run, the selection and hover highlights,
    /// labels and the active mode's preview.
    fn render_map_canvas(
        &self,
        background: Option<u32>,
        map_layers: Vec<gpui::AnyElement>,
        top_run: osm_gpui::layers::CanvasRun,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        div()
            .size_full()
            .relative()
            .overflow_hidden()
            .when_some(background, |d, color| d.bg(rgb(color)))
            // The layer stack below its topmost canvas run, in
            // drawing order (see `render_map_layers`).
            .children(map_layers)
            // The topmost run of canvas layers, then the
            // overlays above every layer.
            .child(
                canvas(|_, _, _| {}, {
                    let viewport_clone = self.viewport.clone();
                    // The paint closure runs after `render` returns,
                    // so it can't borrow `self`; it holds an
                    // `Entity<Self>` and reads through it at paint time.
                    let entity = cx.entity();
                    let selected = self.selected.clone();
                    // An already-selected feature keeps its
                    // selection highlight under the cursor.
                    let hovered = self.pointer.hovered.filter(|h| !self.selected.contains(h));
                    let fs_frame = osm_gpui::frame_stats::start();
                    move |bounds, _, window, cx| {
                        let fs_paint = osm_gpui::frame_stats::start();
                        let _paint_scope =
                            osm_gpui::frame_stats::Scoped::new("canvas.paint", fs_paint);
                        let _frame_scope = osm_gpui::frame_stats::Scoped::new(
                            "frame.render_start_to_canvas_end",
                            fs_frame,
                        );
                        osm_gpui::frame_stats::interval("frame.interval");
                        let this = entity.read(cx);
                        this.paint_layer_run(&top_run, &viewport_clone, bounds, window);
                        // A selection of tens of thousands (Edit >
                        // Find) highlights only its first
                        // `MAX_SELECTION_HIGHLIGHTS`; features off
                        // screen cost almost nothing.
                        for sel in selected.iter().take(MAX_SELECTION_HIGHLIGHTS) {
                            this.layer_manager.render_highlight(
                                sel,
                                HighlightKind::Selected,
                                &viewport_clone,
                                bounds,
                                window,
                                cx,
                            );
                        }

                        // Hover goes after the selection so a hovered
                        // vertex of a selected way shows above the way.
                        if let Some(hovered) = &hovered {
                            this.layer_manager.render_highlight(
                                hovered,
                                HighlightKind::Hovered,
                                &viewport_clone,
                                bounds,
                                window,
                                cx,
                            );
                        }

                        // The top run's labels; lower runs
                        // paint theirs on their own canvas.
                        this.layer_manager.render_run_labels(
                            &top_run.layers,
                            &viewport_clone,
                            bounds,
                            &selected,
                            hovered.as_ref(),
                            osm_gpui::settings_store::snapshot().label_visibility(),
                            window,
                            cx,
                        );

                        this.paint_history_geometry(&viewport_clone, bounds, window, cx);

                        this.paint_mode_preview(
                            &modes::PreviewFrame {
                                viewport: &viewport_clone,
                                bounds,
                                cx,
                            },
                            window,
                        );
                    }
                })
                .absolute()
                .size_full(),
            )
    }

    /// Debug info overlay (toggleable via View menu); an empty element when
    /// hidden.
    fn render_debug_overlay(&self, stats: DebugStats, cx: &mut Context<Self>) -> gpui::AnyElement {
        if self.show_debug_overlay {
            div()
                .absolute()
                .top_4()
                .left_4()
                .p_3()
                .bg(cx.theme().popover)
                .border_1()
                .border_color(cx.theme().border)
                .rounded_lg()
                .text_color(cx.theme().popover_foreground)
                .opacity(0.9)
                .min_w_64()
                .child(format!("Zoom: {:.1}", stats.zoom_level))
                .child(format!(
                    "Center: {:.4}, {:.4}",
                    stats.center_lat, stats.center_lon
                ))
                .child(format!("Objects: {}", stats.osm_objects))
                .child(format!("Tiles: {} visible", stats.total_tiles))
                .child(format!("Cache: {} files", stats.cached_files))
                .child(format!("FPS: {:.0}", stats.fps))
                .into_any_element()
        } else {
            div().into_any_element()
        }
    }

    /// The rubber-band rectangle of an in-progress box select; an empty
    /// element when none is active.
    fn render_box_select_rect(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        if let Some((start, current)) = self.pointer.interaction.box_select_rect() {
            let rect = normalize_rect(from_pt(start), from_pt(current));
            div()
                .absolute()
                .left(rect.origin.x)
                .top(rect.origin.y)
                .w(rect.size.width)
                .h(rect.size.height)
                // The same theme color as the selection
                // highlight it will become.
                .bg(cx.theme().selection)
                .border_1()
                .border_color(cx.theme().selection)
                .opacity(0.35)
                .into_any_element()
        } else {
            div().into_any_element()
        }
    }

    /// Legally-required attribution for every visible layer that has one,
    /// deduplicated. Linked entries open in the system browser.
    fn render_attribution(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let raw_credits = self.layer_manager.layers().iter().filter_map(|layer| {
            if !layer.is_visible() {
                return None;
            }
            layer
                .as_imagery()?
                .attribution()
                .map(|a| (a.text.clone(), a.url.clone()))
        });
        let credits = interaction::dedupe_attributions(raw_credits);
        if credits.is_empty() {
            div().into_any_element()
        } else {
            let n = credits.len();
            let link_hover = cx.theme().link_hover;
            // Small and in the corner, so it covers as
            // little of the map as it can.
            div()
                .absolute()
                .bottom_0()
                .right_0()
                .px_1()
                .bg(cx.theme().popover)
                .rounded_tl_sm()
                .text_color(cx.theme().popover_foreground)
                .text_size(px(10.0))
                .opacity(0.75)
                .flex()
                .flex_row()
                .children(credits.into_iter().enumerate().map(|(i, (text, url))| {
                    let separator = if i + 1 < n { " | " } else { "" };
                    let label = format!("{text}{separator}");
                    if let Some(url) = url {
                        div()
                            .id(("attribution-link", i))
                            .cursor_pointer()
                            .hover(move |this| this.text_color(link_hover))
                            .on_mouse_down(
                                gpui::MouseButton::Left,
                                move |_ev: &MouseDownEvent, _, _| {
                                    let _ = open::that(&url);
                                },
                            )
                            .child(label)
                            .into_any_element()
                    } else {
                        div().child(label).into_any_element()
                    }
                }))
                .into_any_element()
        }
    }

    /// Distance reference: metric over imperial, sized from the ground scale
    /// at the view centre.
    fn render_scale_bar(&self, cx: &mut Context<Self>) -> gpui::Div {
        let mpp = osm_gpui::scale_bar::ground_meters_per_pixel_at(
            self.viewport.transform.pixels_per_meter_x,
            self.viewport.center(),
        );
        let bars: Vec<_> = [
            osm_gpui::scale_bar::metric_bar(mpp),
            osm_gpui::scale_bar::imperial_bar(mpp),
        ]
        .into_iter()
        .flatten()
        .collect();
        let line = cx.theme().popover_foreground;
        div()
            .absolute()
            .bottom_1()
            .left_1()
            .px_1()
            .bg(cx.theme().popover)
            .rounded_sm()
            .text_color(cx.theme().popover_foreground)
            .text_size(px(10.0))
            .opacity(0.8)
            .flex()
            .flex_col()
            .gap_0p5()
            .children(bars.into_iter().map(|bar| {
                div()
                    .flex()
                    .flex_row()
                    .items_end()
                    .gap_1()
                    .child(
                        div()
                            .w(px(bar.width_px))
                            .h(px(5.0))
                            .border_b_1()
                            .border_l_1()
                            .border_r_1()
                            .border_color(line),
                    )
                    .child(bar.label)
            }))
    }

    /// Build the element tree for the whole window: the map area with its
    /// overlays, the mode and side panels, the status bar and the action
    /// handlers.
    fn build_map_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let LatLon {
            lat: center_lat,
            lon: center_lon,
        } = self.viewport.center();
        let zoom_level = self.viewport.zoom_level();
        let (total_tiles, cached_files, osm_objects) = self.get_layer_stats();
        let fps = self.tick_fps();
        let status_bar = self.render_status_bar(cx);

        // The stylesheet can set the map's background colour and hide the
        // imagery (`canvas { fill-color: ..; show-imagery: no; }`).
        let canvas_style = osm_gpui::style::custom::active_stylesheet().canvas_style();
        let (map_layers, top_run) = self.render_map_layers(canvas_style.show_imagery, window, cx);
        // A photo or picture shown above the map (see `image_viewer`).
        let viewer_pane = self
            .render_image_viewer(window, cx)
            .or_else(|| self.render_extension_canvas(window, cx));
        let main_row = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_row()
            .child(self.render_mode_panel(cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .children(viewer_pane)
                    .child(
                        // Map area
                        div()
                            .id("map-area")
                            .flex_1()
                            .min_h_0()
                            .relative()
                            .track_focus(&self.focus_handle)
                            .map(|area| self.attach_map_area_input(area, cx))
                            .child(self.render_map_canvas(
                                canvas_style.background,
                                map_layers,
                                top_run,
                                cx,
                            ))
                            .child(self.render_debug_overlay(
                                DebugStats {
                                    zoom_level,
                                    center_lat,
                                    center_lon,
                                    osm_objects,
                                    total_tiles,
                                    cached_files,
                                    fps,
                                },
                                cx,
                            ))
                            .child(self.render_box_select_rect(cx))
                            .children(self.object_history.view.clone())
                            .children(self.render_imagery_offset_panel(window, cx))
                            .children(self.render_photo_adjust_handles(cx))
                            .children(self.render_photo_adjust_panel(cx))
                            .children(self.render_gps_traces_legend(cx))
                            .children(self.render_overlay_legend(cx))
                            .children(self.render_overlay_popup(cx))
                            .children(self.render_lane_end_markers())
                            .children(self.render_live_panel(window, cx))
                            .child(self.render_attribution(cx))
                            .child(self.render_scale_bar(cx))
                            .child(self.render_camera_controls(cx))
                            // Last, so it paints over every other map overlay.
                            .children(self.render_welcome(cx)),
                    ),
            )
            .child(
                // Right panel with layer controls
                self.render_side_panel(window, cx),
            );

        div()
            .size_full()
            .key_context(MAP_VIEWER_KEY_CONTEXT)
            .bg(cx.theme().background)
            .text_size(osm_gpui::ui::style::current_text_scale().body)
            .flex()
            .flex_col()
            // First in paint order, so its capture-phase listeners see each
            // mouse event before the rest of the window does.
            .child(script_harness::stray_mouse_guard())
            // Seen in the capture phase, before the open menu dismisses
            // itself on this same press.
            .capture_any_mouse_down(cx.listener(|this, ev: &MouseDownEvent, window, _| {
                this.pointer.menu_swallow_press =
                    ev.button == gpui::MouseButton::Left && menu::in_window_menu_open(window);
            }))
            // Windows/Linux (or macOS with OSM_GPUI_IN_WINDOW_MENU=1): the
            // menu bar is a row inside the window, above everything else.
            .children(menu::in_window_menu_bar(cx).map(|bar| {
                div()
                    .h(px(menu::IN_WINDOW_MENU_BAR_HEIGHT))
                    .w_full()
                    .flex_none()
                    .px_1()
                    .flex()
                    .items_center()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().background)
                    .child(bar)
            }))
            .child(main_row)
            .child(status_bar)
            // Files dragged in from Finder open as if picked with File >
            // Open: `.gpx` and `.geojson` as reference layers, the rest as
            // OSM data.
            .on_drop(cx.listener(|_, paths: &gpui::ExternalPaths, _, cx| {
                for path in paths.paths().iter().filter(|p| !p.is_dir()) {
                    menu::open_osm_path(path.clone(), cx);
                }
            }))
            // A side panel resize drag is tracked here, on the window-sized
            // root, so it keeps following the pointer over the map and the
            // panel alike.
            .when(self.side_panel_resize.is_some(), |root| {
                root.cursor_col_resize()
                    .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                        this.drag_side_panel_resize(ev, cx);
                    }))
                    .on_mouse_up(
                        gpui::MouseButton::Left,
                        cx.listener(|this, _ev: &MouseUpEvent, _, cx| {
                            this.finish_side_panel_resize(cx);
                        }),
                    )
            })
            // Alt / Ctrl switch snapping off: update the highlight when one
            // is pressed or released, without a mouse move.
            .on_modifiers_changed(
                cx.listener(|this, ev: &gpui::ModifiersChangedEvent, _, cx| {
                    this.handle_modifiers_changed(ev.modifiers, cx);
                }),
            )
            .map(|root| Self::attach_view_actions(root, cx))
            .map(|root| Self::attach_camera_actions(root, cx))
            .children(self.open_modals(cx).into_iter().map(|m| m.view))
            .children(self.render_context_menu(window, cx))
    }
}

fn main() {
    eprintln!("🚀 Starting OSM-GPUI Map Viewer with Tile Loading");

    let args = parse_cli_args();
    if args.script.is_none() {
        osm_gpui::frame_stats::spawn_periodic_report();
    }
    let window_size_given = args.window_size.is_some();
    let (win_w, win_h) = args.window_size.unwrap_or((1200, 800));
    let cli_language = args.language.clone();
    let cli_theme = args.theme;
    let cli_background = args.background;
    let autosave_root = init_run_policy_and_http(&args);

    // Initialize the global idle tracker before the app starts so TileCache
    // picks up the same Arc.
    let idle = IdleTracker::new();
    GLOBAL_IDLE.set(idle.clone()).ok();

    let bus = ScriptBus::new();
    SCRIPT_BUS.set(bus.clone()).ok();
    KEYSTROKE_QUEUE.set(Arc::new(Mutex::new(Vec::new()))).ok();

    IMAGERY_INDEX.set(Arc::new(Mutex::new(Vec::new()))).unwrap();

    if let Some(script_path) = args.script {
        spawn_script_thread(script_path, args.keep_open, args.script_delay, &idle, &bus);
    }

    // Files to open: command-line paths now, and on macOS whatever Finder
    // hands over later (or at launch, before the window exists). They all
    // wait in `open_queue` until the window is up; `open_wake` tells the
    // foreground task that something new arrived.
    let open_queue = Arc::new(Mutex::new(osm_gpui::open_files::OpenQueue::default()));
    let (open_wake_tx, open_wake_rx) = futures::channel::mpsc::unbounded::<()>();
    open_queue.lock().unwrap().push(args.files.clone());
    let _ = open_wake_tx.unbounded_send(());

    let app = gpui_platform::application().with_assets(osm_gpui::assets::AppAssets);
    {
        let open_queue = open_queue.clone();
        app.on_open_urls(move |urls| {
            let paths = osm_gpui::open_files::urls_to_paths(&urls);
            if paths.is_empty() {
                return;
            }
            open_queue.lock().unwrap().push(paths);
            let _ = open_wake_tx.unbounded_send(());
        });
    }
    app.run(move |cx: &mut App| {
        gpui_component::init(cx);
        // `--theme` overrides the saved appearance for this run only.
        osm_gpui::appearance::set_run_override(cli_theme);

        if !cli_background {
            cx.activate(true);
        }
        if script_harness::SCRIPT_MODE.load(std::sync::atomic::Ordering::Relaxed) {
            script_harness::ignore_stray_keystrokes(cx);
        }

        register_global_actions(cx);
        init_persisted_stores(cli_language.as_deref(), cx);
        load_saved_map_style(cx);

        // Initial menu (before ELI loads). MapViewer's render loop will call
        // rebuild_menus again whenever the load state or viewport changes.
        rebuild_menus(
            cx,
            LatLon::new(40.7128, -74.0060),
            ImageryLoadState::Loading,
            menu::MenuToggles::default(),
        );

        spawn_nsi_load(cx);

        let map_window = open_map_window(
            window_size_given,
            (win_w, win_h),
            autosave_root,
            cli_background,
            cx,
        );

        // Keep a script advancing while the window gets no frames (covered,
        // minimised, on another Space).
        if script_harness::script_mode() {
            script_harness::spawn_frame_watchdog(map_window.into(), cx);
        }

        let map_window_id = map_window.window_id();
        cx.on_window_closed(move |cx, window_id| {
            if window_id == map_window_id {
                cx.quit();
            }
        })
        .detach();

        serve_open_queue(open_queue, open_wake_rx, cx);
    });
}

/// Once the single window exists, open everything queued so far
/// (command-line files, a launch-by-Finder document), then keep serving files
/// that arrive while the app runs. They become layers of this window; no
/// second window is ever opened.
fn serve_open_queue(
    open_queue: Arc<Mutex<osm_gpui::open_files::OpenQueue>>,
    mut open_wake_rx: futures::channel::mpsc::UnboundedReceiver<()>,
    cx: &mut App,
) {
    open_queue.lock().unwrap().mark_ready();
    remote_control_ui::start(cx);
    cx.spawn(async move |cx| {
        use futures::StreamExt;
        while open_wake_rx.next().await.is_some() {
            let paths = open_queue.lock().unwrap().take_ready();
            if paths.is_empty() {
                continue;
            }
            cx.update(|cx| {
                for path in paths {
                    menu::open_osm_path(path, cx);
                }
                // Bring an already-running app forward.
                cx.activate(true);
            });
        }
    })
    .detach();
}

/// Set the persistence policy, the API-server override and the default HTTP
/// client for this run, and return where autosaves go (if anywhere).
fn init_run_policy_and_http(args: &CliArgs) -> Option<PathBuf> {
    // The one place the persistence policy is raised above its safe default
    // (`Disabled`, which every test binary keeps). A normal run reads and
    // writes the user's saved state; a scripted run reads it but never
    // writes it. The single exception is the OAuth file, which auth narrows
    // to the development server's login so the live-test sign-in persists
    // and no production login can be touched.
    if args.script.is_some() {
        persist::set_policy(persist::Policy::ReadOnly);
        if let Some(oauth_file) = auth::default_path() {
            persist::allow_read_only_writes_to(oauth_file);
        }
    } else {
        persist::set_policy(persist::Policy::Normal);
    }
    persist::set_save_failure_hook(queue_save_failure);
    // Where autosaves go (and are looked for): the app-data directory, except
    // in a scripted run, which has none unless `--autosave-dir` names one.
    let autosave_root = osm_gpui::autosave::resolve_root(
        args.script.is_some(),
        args.autosave_dir.clone(),
        osm_gpui::autosave::default_root(),
    );
    // `--api-server` applies to this run only: it lives outside the settings
    // store, so nothing here is ever saved to settings.json.
    settings_store::set_run_override(args.api_server.clone());

    let real_client: Arc<dyn osm_gpui::http::HttpClient> =
        Arc::new(osm_gpui::http::UreqClient::new());
    let client = if args.script.is_some() {
        let mut rules = match &args.http_fixtures {
            Some(path) => osm_gpui::http::load_manifest(path).unwrap_or_else(|e| {
                eprintln!("{e}");
                std::process::exit(2);
            }),
            None => Vec::new(),
        };
        // Canned taginfo answers (see docs/osmscript.md) are one more rule.
        if let Some(path) = std::env::var_os(osm_gpui::taginfo::FIXTURE_ENV) {
            let fixture = std::fs::read_to_string(path)
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or(serde_json::Value::Null);
            rules.push(osm_gpui::taginfo::fixture_rule(fixture));
        }
        osm_gpui::http::script_client(args.offline, rules, real_client)
    } else {
        real_client
    };
    osm_gpui::http::install_default_client(client);
    autosave_root
}

/// Spawn the script runner on a background OS thread before the app starts.
/// The thread blocks until the window is visible, then drives the live app
/// via the `ScriptBus`.
fn spawn_script_thread(
    script_path: PathBuf,
    keep_open: bool,
    script_delay: Option<Duration>,
    idle: &Arc<IdleTracker>,
    bus: &Arc<ScriptBus>,
) {
    script_harness::SCRIPT_MODE.store(true, std::sync::atomic::Ordering::Relaxed);
    let script_delay = script_delay.unwrap_or_default();
    let idle = idle.clone();
    let idle_for_runner = idle.clone();
    let bus_for_runner = bus.clone();

    std::thread::spawn(move || {
        SCRIPT_ACTIVE.store(true, std::sync::atomic::Ordering::Relaxed);
        // Wait for the app to complete its first render pass.
        std::thread::sleep(Duration::from_millis(500));

        let script_text = match std::fs::read_to_string(&script_path) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("script: could not read {:?}: {}", script_path, e);
                std::process::exit(1);
            }
        };
        let steps = match script::parse(&script_text) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("script: parse error: {}", e);
                std::process::exit(1);
            }
        };

        let runner = Runner {
            idle: idle_for_runner,
            step_delay: script_delay,
        };

        let mut live_app = LiveApp {
            _idle: idle.clone(),
            bus: bus_for_runner,
        };

        match runner.run(&mut live_app, &steps) {
            Ok(()) => {
                SCRIPT_ACTIVE.store(false, std::sync::atomic::Ordering::Relaxed);
                if !keep_open {
                    // A script that ends normally is a clean exit (one
                    // that ends with `crash` never gets here).
                    autosave_driver::finish_clean();
                    std::process::exit(0);
                }
            }
            Err(e) => {
                SCRIPT_ACTIVE.store(false, std::sync::atomic::Ordering::Relaxed);
                eprintln!("script error: {}", e);
                std::process::exit(1);
            }
        }
    });
}

/// Register the app-wide (non-window) action handlers and the quit hook.
fn register_global_actions(cx: &mut App) {
    cx.on_action(open_osm_file);
    cx.on_action(add_osm_carto);
    cx.on_action(download_from_osm);
    cx.on_action(revert_changeset);
    cx.on_action(download_object::download_object);
    cx.on_action(toggle_debug_overlay);
    cx.on_action(add_imagery_layer);
    cx.on_action(add_saved_custom_imagery);
    cx.on_action(no_op_imagery_info);
    cx.on_action(open_custom_imagery_dialog);
    cx.on_action(open_esri_layer_dialog);
    cx.on_action(open_pmtiles_dialog);
    cx.on_action(menu::add_photo_overlay);
    cx.on_action(open_settings);
    cx.on_action(upload_to_osm);
    cx.on_action(upload_selection);
    cx.on_action(validate);
    cx.on_action(quit);
    menu::register_app_actions(cx);
    // Any normal quit (the user confirmed discarding unsaved edits, or
    // there were none) removes this run's autosaves. A crash, a force
    // quit or a power cut never gets here, which is what leaves them for
    // the next start.
    cx.on_app_quit(|_| async {
        autosave_driver::finish_clean();
    })
    .detach();
}

/// Load the persisted stores (custom imagery, validator rules, imagery
/// offsets, settings, OAuth login) and apply the language and appearance.
/// Scripted runs skip the user's files so captures stay deterministic.
fn init_persisted_stores(cli_language: Option<&str>, cx: &mut App) {
    // Load persisted custom imagery entries. Scripted runs start with an
    // empty list instead, so captures never show the user's own entries
    // (the list is never written in a scripted run either: see
    // `ScriptSeedCustomImagery`).
    let loaded = if script_harness::script_mode() {
        Vec::new()
    } else {
        custom_imagery_store::load()
    };
    custom_imagery_store::init_store(loaded);
    // The validator rule files the user added (never in a scripted run).
    if !script_harness::script_mode() {
        osm_gpui::validator::rule_store::init();
        osm_gpui::josm_preset_store::init();
    }
    // Remembered imagery offsets. Scripted runs neither read nor write the
    // user's file: their offsets live for the run only.
    osm_gpui::imagery_offset::init_store(if script_harness::script_mode() {
        Default::default()
    } else {
        osm_gpui::imagery_offset::load()
    });

    // Load persisted app settings (OSM API server choice, cache budget) and
    // OAuth login. Seed the tile cache's live budget from the persisted value
    // before the cache does any work.
    let mut app_settings = settings_store::load();
    // Script runs always start with the welcome card showing, whatever
    // the user saved, so captures are deterministic. (In memory only.)
    if script_harness::script_mode() {
        app_settings.welcome_dismissed = false;
    }
    osm_gpui::tile_cache::set_budget_mb(app_settings.cache_budget_mb);
    // Pick the UI language before any menu or window text is built.
    // `--language` overrides the saved setting for this run only.
    osm_gpui::i18n::init(cli_language.or(app_settings.language.as_deref()));
    settings_store::init_store(app_settings);
    // Light, dark or the OS appearance, now that the saved choice is known.
    osm_gpui::appearance::apply(cx);
    auth::init_store(auth::load());
    // Learn the server's limits (max download area etc.) in the
    // background; defaults apply until it answers.
    osm_gpui::capabilities::ensure_fetched(
        osm_gpui::http::default_client(),
        &settings_store::api_base_url(),
    );
}

/// Kick off the background fetch and parse of the Name Suggestion Index.
fn spawn_nsi_load(cx: &mut App) {
    let startup_http = osm_gpui::http::default_client();
    osm_gpui::nsi::init_store();
    cx.background_executor()
        .spawn(async move {
            match osm_gpui::nsi::fetch_and_cache(startup_http.as_ref())
                .and_then(|body| osm_gpui::nsi::parse(&body))
            {
                Ok(entries) => {
                    eprintln!("nsi: loaded {} brand entries", entries.len());
                    osm_gpui::nsi::set_index(osm_gpui::nsi::NsiIndex::from_entries(entries));
                }
                Err(e) => {
                    eprintln!("nsi: failed to load NSI data: {}", e);
                }
            }
        })
        .detach();
}

/// Open the single map window: the saved (or given) size and place, key
/// bindings, appearance, the `MapViewer` with its startup loads, and the
/// close-button veto for unsaved changes.
fn open_map_window(
    window_size_given: bool,
    (win_w, win_h): (u32, u32),
    autosave_root: Option<PathBuf>,
    cli_background: bool,
    cx: &mut App,
) -> gpui::WindowHandle<gpui_component::Root> {
    // Reopen the window where it was left, unless the command line or a
    // script sets the size, or the saved place is no longer on a screen.
    let displays: Vec<(f32, f32, f32, f32)> = cx
        .displays()
        .iter()
        .map(|d| {
            let b = d.bounds();
            (
                b.origin.x.as_f32(),
                b.origin.y.as_f32(),
                b.size.width.as_f32(),
                b.size.height.as_f32(),
            )
        })
        .collect();
    let saved_rect = if script_harness::script_mode() || window_size_given {
        None
    } else {
        settings_store::snapshot()
            .window_bounds
            .and_then(|r| r.validated(&displays))
    };
    let initial_bounds = match saved_rect {
        Some(r) => Bounds {
            origin: point(px(r.x), px(r.y)),
            size: size(px(r.width), px(r.height)),
        },
        None => Bounds {
            origin: point(px(100.0), px(100.0)),
            size: size(px(win_w as f32), px(win_h as f32)),
        },
    };
    cx.open_window(
        WindowOptions {
            window_bounds: Some(gpui::WindowBounds::Windowed(initial_bounds)),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some(window_title(&settings_store::api_base_url()).into()),
                appears_transparent: false,
                traffic_light_position: None,
            }),
            focus: !cli_background,
            ..Default::default()
        },
        |window, cx| {
            // Built from the user's effective shortcut settings
            // (defaults, overridden by Settings > Keyboard Shortcuts).
            //
            // The bare-letter mode-switch shortcuts are deliberately
            // not bound here: unmodified letter keys would fire while
            // the user types into a text input. The map area's
            // `on_key_down` handler (`on_map_key_down`) takes them
            // instead, and only runs when the map has focus.
            cx.bind_keys(key_bindings_from_settings(
                &osm_gpui::settings_store::snapshot(),
                cfg!(target_os = "macos"),
            ));
            // Follow live OS light/dark changes while on System.
            osm_gpui::appearance::observe_system_appearance(window);
            osm_gpui::appearance::apply_with_system(
                gpui_component::ThemeMode::from(window.appearance()),
                cx,
            );
            let view = cx.new(|cx| {
                let mut viewer = MapViewer::new(window, cx);
                // Start on the standard map, not a blank canvas.
                viewer.add_default_layers();
                viewer.init_autosave(autosave_root.clone(), cx);
                viewer
            });
            #[cfg(debug_assertions)]
            view.update(cx, |v, cx| v.debug_show_transfer_demo(window, cx));
            // Download and parse the Editor Layer Index in the
            // background; the viewer is told when it is done.
            view.update(cx, |v, cx| v.load_imagery_index(cx));
            // Overlays from the overlays folder, for View > Overlay.
            view.update(cx, |v, cx| v.reload_overlays(cx));

            // The `on_window_should_close` closure below only has
            // `&mut Window`/`&mut App`, so it reaches the view through
            // this handle and reads its state live at decision time.
            let _ = MAP_VIEWER_HANDLE.set(view.downgrade());

            // The OS close button: returning `false` vetoes the close
            // (unlike `on_window_closed`, which fires after). With
            // unsaved changes, show the same confirmation as Cmd+Q;
            // otherwise let it close and `on_window_closed` quits.
            window.on_window_should_close(cx, |window, cx| {
                if let Some(view) = MAP_VIEWER_HANDLE.get().and_then(|h| h.upgrade()) {
                    if osm_gpui::transfer::blocks_edits(view.read(cx).transfer.as_ref()) {
                        view.update(cx, |v, cx| v.refuse_quit_during_upload(cx));
                        return false;
                    }
                }
                if has_unsaved_changes(cx) {
                    if let Some(view) = MAP_VIEWER_HANDLE.get().and_then(|h| h.upgrade()) {
                        view.update(cx, |v, cx| v.show_quit_confirm_dialog(window, cx));
                    }
                    false
                } else {
                    true
                }
            });

            cx.new(|cx| gpui_component::Root::new(view, window, cx))
        },
    )
    .unwrap()
}

/// Load the saved custom MapCSS style in the background (a URL may be slow)
/// and restyle open layers once it is in. Layers opened before then use the
/// built-in style, as does everything when the style cannot be loaded.
/// Scripted runs skip it so captures stay deterministic.
fn load_saved_map_style(cx: &mut App) {
    if script_harness::script_mode() {
        return;
    }
    let Some(location) = settings_store::snapshot().active_map_style else {
        return;
    };
    let http = osm_gpui::http::default_client();
    cx.spawn(async move |cx| {
        let result = cx
            .background_executor()
            .spawn(async move { osm_gpui::style::custom::load(&location, http.as_ref()) })
            .await;
        match result {
            Ok(sheet) => {
                cx.update(|cx| {
                    osm_gpui::style::custom::set_active(Some(std::sync::Arc::new(sheet)));
                    with_map_viewer(cx, |v, cx| v.apply_map_style(cx));
                });
            }
            Err(e) => eprintln!("MapCSS style not used, falling back to the built-in one: {e}"),
        }
    })
    .detach();
}

/// The main window's title: the app name, plus the API server's host when it
/// is not the production server, so nobody uploads to the wrong place by
/// accident.
fn window_title(api_base_url: &str) -> String {
    match settings_store::non_primary_host_label(api_base_url) {
        Some(host) => format!("{} \u{2014} {}", menu::APP_NAME, host),
        None => menu::APP_NAME.to_string(),
    }
}

fn append_custom_imagery(entry: CustomImageryEntry) {
    custom_imagery_store::append(entry);
}
