//! Selection actions: one-shot operations on the currently selected objects
//! (square, circularize, reverse, delete, ...).
//!
//! `ACTIONS` is the single table that the map's right-click context menu, the
//! "Tools" menu in the menu bar, and the bare-key shortcuts all read from. To
//! add an action, add one entry here (and a `keybindings::SHORTCUTS` entry if
//! it gets a customizable key). An `ApplyFn` gets the whole `LayerManager` and
//! returns an `ActionOutcome` carrying a single `UndoableAction`; use
//! `UndoableAction::Batch` to bundle several steps.

use std::collections::HashMap;

use gpui::SharedString;
use osm_gpui::geometry::{self, LatLon};
use osm_gpui::i18n::tr_dynamic;
use osm_gpui::ids::{NodeId, RelationId, WayId};
use osm_gpui::layers::{EditError, EditableLayer, LayerId, LayerManager};
use osm_gpui::osm::MemberType;
use osm_gpui::selection::{FeatureKind, FeatureRef};
use osm_gpui::tags::Tags;
use osm_gpui::topology::{self, JoinWay};
use osm_gpui::{tr, tr_count};

use crate::clipboard_actions::{ClipboardOp, Clipboards};
use crate::undo::{roll_back_recording, EditLabel, UndoableAction};
use osm_gpui::edit_ops::{EditOp, Recording};

/// Read-only view of what an action's `is_applicable` predicate may look at.
pub(crate) struct ActionEnv<'a> {
    pub selection: &'a [FeatureRef],
    /// The layer geometry actions are allowed to edit.
    pub active_layer: Option<LayerId>,
    pub layers: &'a LayerManager,
    /// What Copy and Copy Tags set aside; Paste and Paste Tags need it.
    pub clipboards: &'a Clipboards,
    /// The to-do list, for Add to To-do List and Mark To-do Done.
    pub todo: &'a osm_gpui::todo::TodoList,
}

impl<'a> ActionEnv<'a> {
    fn active_editable(&self) -> Option<&'a dyn EditableLayer> {
        self.layers.find_layer(self.active_layer?)?.as_editable()
    }

    /// The selected ways that live in the active layer, with their node ids
    /// and current node positions (ways with an unresolvable node are
    /// skipped).
    fn selected_ways(&self) -> Vec<WayGeometry> {
        let (Some(layer_id), Some(editable)) = (self.active_layer, self.active_editable()) else {
            return Vec::new();
        };
        selected_ways_in(editable, layer_id, self.selection)
    }
}

impl<'a> ActionEnv<'a> {
    /// The selected ways of the active layer as join candidates.
    fn selected_join_ways(&self) -> Vec<JoinWay> {
        let (Some(layer_id), Some(editable)) = (self.active_layer, self.active_editable()) else {
            return Vec::new();
        };
        join_ways_in(editable, layer_id, self.selection)
    }

    /// Whether the selection is closed ways whose areas overlap, which
    /// Join unites into one.
    fn selected_overlap_union(&self) -> bool {
        let (Some(layer_id), Some(editable)) = (self.active_layer, self.active_editable()) else {
            return false;
        };
        overlap_union(editable, layer_id, self.selection).is_some()
    }

    /// Where Extend Way would continue from, for the selection: a single
    /// open way, or a single node that ends exactly one open way.
    fn extend_target(&self) -> Option<topology::Continuation> {
        let (layer_id, editable) = (self.active_layer?, self.active_editable()?);
        extend_target(editable, layer_id, self.selection)
    }

    /// How many distinct nodes of the active layer are selected.
    fn selected_node_count(&self) -> usize {
        let (Some(layer_id), Some(editable)) = (self.active_layer, self.active_editable()) else {
            return 0;
        };
        merge_nodes_in(editable, layer_id, self.selection).len()
    }

    /// Whether the selection is a node that can be separated: one node of
    /// the active layer (plus optionally one way, to detach just that way)
    /// used in more than one place.
    fn can_separate_selection(&self) -> bool {
        let (Some(layer_id), Some(editable)) = (self.active_layer, self.active_editable()) else {
            return false;
        };
        let Some((node, way)) = separate_target(layer_id, self.selection) else {
            return false;
        };
        let ways = ways_using(editable, node);
        topology::can_separate(node.get(), &ways, way.map(WayId::get))
    }
}

struct WayGeometry {
    way_id: WayId,
    node_ids: Vec<NodeId>,
    points: Vec<LatLon>,
}

fn selected_ways_in(
    editable: &dyn EditableLayer,
    layer_id: LayerId,
    selection: &[FeatureRef],
) -> Vec<WayGeometry> {
    selection
        .iter()
        .filter(|f| f.layer_id == layer_id && f.kind == FeatureKind::Way)
        .filter_map(|f| {
            let node_ids = editable.way_node_ids(WayId(f.id))?;
            let points = node_ids
                .iter()
                .map(|&id| editable.node_lat_lon(id))
                .collect::<Option<Vec<_>>>()?;
            Some(WayGeometry {
                way_id: WayId(f.id),
                node_ids,
                points,
            })
        })
        .collect()
}

fn join_ways_in(
    editable: &dyn EditableLayer,
    layer_id: LayerId,
    selection: &[FeatureRef],
) -> Vec<JoinWay> {
    let mut seen = Vec::new();
    let mut ways = Vec::new();
    for f in selection
        .iter()
        .filter(|f| f.layer_id == layer_id && f.kind == FeatureKind::Way)
    {
        if seen.contains(&f.id) {
            continue;
        }
        seen.push(f.id);
        if let Some(nodes) = editable.way_node_ids(WayId(f.id)) {
            ways.push(JoinWay {
                id: f.id,
                nodes: NodeId::to_raw_vec(&nodes),
                tags: editable.feature_tags(f).unwrap_or_default(),
            });
        }
    }
    ways
}

/// The node to separate, and the way to detach it from if one is selected
/// too. `None` unless the active layer's part of the selection is exactly one
/// node and at most one way.
fn separate_target(layer_id: LayerId, selection: &[FeatureRef]) -> Option<(NodeId, Option<WayId>)> {
    let mut nodes = selection
        .iter()
        .filter(|f| f.layer_id == layer_id && f.kind == FeatureKind::Node);
    let node = NodeId(nodes.next()?.id);
    if nodes.next().is_some() {
        return None;
    }
    let mut ways = selection
        .iter()
        .filter(|f| f.layer_id == layer_id && f.kind == FeatureKind::Way);
    let way = ways.next().map(|f| WayId(f.id));
    if ways.next().is_some() {
        return None;
    }
    Some((node, way))
}

fn extend_target(
    editable: &dyn EditableLayer,
    layer_id: LayerId,
    selection: &[FeatureRef],
) -> Option<topology::Continuation> {
    let [feature] = selection else {
        return None;
    };
    if feature.layer_id != layer_id {
        return None;
    }
    match feature.kind {
        FeatureKind::Way => topology::continue_way(
            feature.id,
            &NodeId::to_raw_vec(&editable.way_node_ids(WayId(feature.id))?),
        ),
        FeatureKind::Node => {
            editable.node_lat_lon(NodeId(feature.id))?;
            topology::continue_from_node(feature.id, &ways_using(editable, NodeId(feature.id)))
        }
        FeatureKind::Relation => None,
    }
}

/// `(way id, node ids)` for every way that uses `node`.
pub(crate) fn ways_using(editable: &dyn EditableLayer, node: NodeId) -> Vec<(i64, Vec<i64>)> {
    editable
        .ways_using_node(node)
        .into_iter()
        .filter_map(|id| Some((id.get(), NodeId::to_raw_vec(&editable.way_node_ids(id)?))))
        .collect()
}

/// The selected objects of the active layer (only those of `kind`, if
/// given) that have an identity Select Connected / Similar can match.
fn related_seeds(
    editable: &dyn EditableLayer,
    layer_id: Option<LayerId>,
    selection: &[FeatureRef],
    kind: Option<FeatureKind>,
) -> Vec<(FeatureRef, Tags)> {
    let Some(layer_id) = layer_id else {
        return Vec::new();
    };
    selection
        .iter()
        .filter(|f| f.layer_id == layer_id && f.kind != FeatureKind::Relation)
        .filter(|f| kind.is_none_or(|k| f.kind == k))
        .filter_map(|f| {
            let tags = editable.feature_tags(f)?;
            osm_gpui::select_related::Identity::of(&tags)?;
            Some((*f, tags))
        })
        .collect()
}

/// `selection` plus `found` that it doesn't hold yet, and the status line
/// naming what was matched (when every seed is the same kind of thing).
fn grown_selection(
    selection: &[FeatureRef],
    found: Vec<FeatureRef>,
    seeds: &[(FeatureRef, Tags)],
    done: fn(usize) -> String,
) -> (Vec<FeatureRef>, String) {
    let mut out = selection.to_vec();
    let mut held: std::collections::HashSet<FeatureRef> = selection.iter().copied().collect();
    out.extend(found.iter().filter(|f| held.insert(**f)));
    let mut ids: Vec<_> = seeds
        .iter()
        .filter_map(|(_, t)| osm_gpui::select_related::Identity::of(t))
        .collect();
    ids.dedup();
    let status = match ids.as_slice() {
        [one] => format!("{} ({})", done(found.len()), one.describe()),
        _ => done(found.len()),
    };
    (out, status)
}

/// Select Connected: the ways reachable from the selected ways through
/// shared nodes and matching ways (see `select_related`).
fn select_connected(
    editable: &dyn EditableLayer,
    layer_id: LayerId,
    selection: &[FeatureRef],
) -> Result<(Vec<FeatureRef>, String), String> {
    let seeds = related_seeds(editable, Some(layer_id), selection, Some(FeatureKind::Way));
    let way_ref = |id| FeatureRef {
        layer_id,
        kind: FeatureKind::Way,
        id,
    };
    let seed_ids: Vec<i64> = seeds.iter().map(|(f, _)| f.id).collect();
    let ways = osm_gpui::select_related::connected_ways(
        &seed_ids,
        |w| editable.feature_tags(&way_ref(w)),
        |w| {
            editable
                .way_node_ids(WayId(w))
                .map(|n| NodeId::to_raw_vec(&n))
                .unwrap_or_default()
        },
        |n| {
            editable
                .ways_using_node(NodeId(n))
                .into_iter()
                .map(WayId::get)
                .collect()
        },
    );
    if ways.is_empty() {
        return Err(tr!("action.select_connected.hint").to_string());
    }
    let found = ways.into_iter().map(way_ref).collect();
    Ok(grown_selection(selection, found, &seeds, |n| {
        tr_count!("action.select_connected.done", n).to_string()
    }))
}

/// Select Similar: every node or way of the layer (of the kinds selected)
/// with the identity of a selected one, connected or not.
fn select_similar(
    editable: &dyn EditableLayer,
    layer_id: LayerId,
    selection: &[FeatureRef],
) -> Result<(Vec<FeatureRef>, String), String> {
    let seeds = related_seeds(editable, Some(layer_id), selection, None);
    let mut found = Vec::new();
    for kind in [FeatureKind::Node, FeatureKind::Way] {
        let seed_tags: Vec<Tags> = seeds
            .iter()
            .filter(|(f, _)| f.kind == kind)
            .map(|(_, t)| t.clone())
            .collect();
        if seed_tags.is_empty() {
            continue;
        }
        let candidates: Vec<(i64, Tags)> = editable
            .all_features()
            .into_iter()
            .filter(|f| f.kind == kind)
            .filter_map(|f| Some((f.id, editable.feature_tags(&f)?)))
            .collect();
        found.extend(
            osm_gpui::select_related::similar(
                &seed_tags,
                candidates.iter().map(|(id, t)| (*id, t)),
            )
            .into_iter()
            .map(|id| FeatureRef { layer_id, kind, id }),
        );
    }
    if found.is_empty() {
        return Err(tr!("action.select_similar.hint").to_string());
    }
    Ok(grown_selection(selection, found, &seeds, |n| {
        tr_count!("action.select_similar.done", n).to_string()
    }))
}

/// What running an action produced; the caller records `undo` as one step.
pub(crate) struct ActionOutcome {
    /// The undo step to record; `None` if the action changed no data (Extend
    /// Way only switches mode).
    pub undo: Option<UndoableAction>,
    /// Short status-bar message, e.g. "Squared 1 way".
    pub status: String,
    /// Whether the selection no longer makes sense (e.g. after a delete).
    pub clear_selection: bool,
    /// Replace the selection with these features (e.g. the surviving way
    /// after a join). Takes effect after `clear_selection`.
    pub select: Option<Vec<FeatureRef>>,
    /// Hand the user a way to keep drawing: switch to Add mode, continuing
    /// this way from this end.
    pub continue_way: Option<topology::Continuation>,
}

pub(crate) struct SelectionAction {
    /// Stable id; also the catalog key of its texts (`action.<id>.label`,
    /// `action.<id>.hint`).
    pub id: &'static str,
    /// Id of this action's customizable shortcut in `keybindings::SHORTCUTS`.
    pub shortcut_id: Option<&'static str>,
    /// Display text of a fixed (non-customizable) shortcut, if any.
    pub fixed_shortcut: Option<&'static str>,
    /// Whether the action needs an active editable layer to do anything.
    pub needs_active_layer: bool,
    /// Which menu-bar section lists it (Delete lives in Edit through its own
    /// menu action instead).
    pub menu: MenuSlot,
    /// Whether the context menu sets it apart from the other edits.
    pub destructive: bool,
    /// What is wrong with the selection, when the generic hint would not say.
    pub problem: Option<ProblemFn>,
    pub is_applicable: fn(&ActionEnv) -> bool,
    pub run: Run,
}

/// Which section of the menu bar lists an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MenuSlot {
    Tools,
    /// Edit menu: Copy, Paste, Paste at Source Position, Duplicate.
    EditClipboard,
    /// Edit menu: Copy Tags, Paste Tags.
    EditTags,
    /// Edit menu, after Select All: Select Connected, Select Similar.
    EditSelect,
    None,
}

/// The block of the context menu an action is listed in. Blocks are shown
/// in this order, with a separator between them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ContextGroup {
    /// Square, Circularize, Straighten, Simplify, Reverse, Align, Distribute.
    Shape,
    /// Rotate, Scale, Create Parallel Way, Terrace.
    Transform,
    /// Join, Split, Merge, Extend and the other connectivity edits.
    Structure,
    Clipboard,
    Relations,
    Todo,
    /// Purge and Delete, set apart at the end.
    Delete,
}

impl SelectionAction {
    /// Where the context menu lists this action.
    pub(crate) fn context_group(&self) -> ContextGroup {
        if self.destructive {
            return ContextGroup::Delete;
        }
        match self.id {
            "square" | "circularize" | "straighten" | "simplify" | "reverse" | "align"
            | "distribute" => ContextGroup::Shape,
            "rotate" | "scale" | "parallel" | "terrace" => ContextGroup::Transform,
            "copy_features"
            | "paste_features"
            | "paste_features_source"
            | "duplicate_features"
            | "copy_tags"
            | "paste_tags" => ContextGroup::Clipboard,
            "add_to_relation" | "new_relation" | "create_multipolygon" => ContextGroup::Relations,
            "todo_add" | "todo_done" => ContextGroup::Todo,
            "purge" => ContextGroup::Delete,
            _ => ContextGroup::Structure,
        }
    }
}

/// How `MapViewer::run_selection_action` carries an action out.
#[derive(Clone, Copy)]
pub(crate) enum Run {
    /// Change the layers right away.
    Apply(ApplyFn),
    /// Like `Apply`, and reads or writes the tag clipboard.
    TagClipboard(TagClipboardFn),
    /// Needs the pointer position and the system clipboard.
    Clipboard(ClipboardOp),
    /// Needs an answer from a dialog first.
    Dialog(Dialog),
    /// Runs a session that follows the pointer.
    Interactive(Interactive),
    /// Changes the to-do list (never the layers).
    Todo(TodoOp),
    /// Grows the selection (never the layers).
    Select(SelectFn),
}

/// What a to-do action does with the selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TodoOp {
    Add,
    Done,
}

impl Run {
    /// Whether running it changes the layers, and so is refused while an
    /// upload runs. Copy only reads.
    pub(crate) fn edits(self) -> bool {
        !matches!(
            self,
            Run::Clipboard(ClipboardOp::Copy) | Run::Todo(_) | Run::Select(_)
        )
    }
}

/// The dialog an action opens, whose answer is applied separately.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dialog {
    /// Add to Relation: pick the relation (see `add_to_relation`).
    RelationPicker,
    /// Create Parallel Way: enter the offset (see `create_parallel_ways`).
    ParallelOffset,
    /// Terrace: enter how many parts to cut into (see `create_terrace`).
    TerraceParts,
}

/// The interactive session an action starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Interactive {
    /// The selection turns with the pointer until clicked or Enter; see
    /// `MapViewer::start_transform`.
    Rotate,
    /// The selection grows or shrinks with the pointer's distance from its
    /// centre until clicked or Enter; see `MapViewer::start_transform`.
    Scale,
}

/// What is wrong with the selection for an action, if anything.
pub(crate) type ProblemFn = fn(&dyn EditableLayer, LayerId, &[FeatureRef]) -> Option<String>;

/// An `ApplyFn` that also gets the clipboards.
pub(crate) type TagClipboardFn = fn(
    &mut LayerManager,
    &[FeatureRef],
    Option<LayerId>,
    &mut Clipboards,
) -> Result<ActionOutcome, String>;

/// Performs an action on the selection in the active layer (if any). `Err`
/// carries a short message for the status bar and means nothing changed.
pub(crate) type ApplyFn =
    fn(&mut LayerManager, &[FeatureRef], Option<LayerId>) -> Result<ActionOutcome, String>;

/// Works out a new selection from the current one in the active layer,
/// without changing any data: `Ok((selection, status))`, or `Err(status)`.
pub(crate) type SelectFn =
    fn(&dyn EditableLayer, LayerId, &[FeatureRef]) -> Result<(Vec<FeatureRef>, String), String>;

pub(crate) const ACTIONS: &[SelectionAction] = &[
    SelectionAction {
        id: "square",
        shortcut_id: Some("action_square"),
        fixed_shortcut: None,
        needs_active_layer: true,
        menu: MenuSlot::Tools,
        destructive: false,
        problem: None,
        is_applicable: |env| {
            env.selected_ways()
                .iter()
                .any(|w| geometry::can_square(&w.points))
        },
        run: Run::Apply(apply_square),
    },
    SelectionAction {
        id: "circularize",
        shortcut_id: Some("action_circularize"),
        fixed_shortcut: None,
        needs_active_layer: true,
        menu: MenuSlot::Tools,
        destructive: false,
        problem: None,
        is_applicable: |env| {
            env.selected_ways()
                .iter()
                .any(|w| geometry::can_circularize(&w.points))
        },
        run: Run::Apply(apply_circularize),
    },
    SelectionAction {
        id: "reverse",
        shortcut_id: Some("action_reverse"),
        fixed_shortcut: None,
        needs_active_layer: true,
        menu: MenuSlot::Tools,
        destructive: false,
        problem: None,
        is_applicable: |env| env.selected_ways().iter().any(|w| w.node_ids.len() >= 2),
        run: Run::Apply(apply_reverse),
    },
    SelectionAction {
        id: "join",
        shortcut_id: Some("action_join"),
        fixed_shortcut: None,
        needs_active_layer: true,
        menu: MenuSlot::Tools,
        destructive: false,
        problem: None,
        is_applicable: |env| {
            topology::can_chain(&env.selected_join_ways()) || env.selected_overlap_union()
        },
        run: Run::Apply(apply_join),
    },
    SelectionAction {
        id: "separate",
        shortcut_id: Some("action_separate"),
        fixed_shortcut: None,
        needs_active_layer: true,
        menu: MenuSlot::Tools,
        destructive: false,
        problem: None,
        is_applicable: |env| env.can_separate_selection(),
        run: Run::Apply(apply_separate),
    },
    SelectionAction {
        id: "unjoin",
        shortcut_id: None,
        fixed_shortcut: None,
        needs_active_layer: true,
        menu: MenuSlot::Tools,
        destructive: false,
        problem: Some(unjoin_problem),
        is_applicable: |env| {
            let (Some(layer_id), Some(editable)) = (env.active_layer, env.active_editable()) else {
                return false;
            };
            unjoin_problem(editable, layer_id, env.selection).is_none()
        },
        run: Run::Apply(apply_unjoin),
    },
    SelectionAction {
        id: "delete_segment",
        shortcut_id: None,
        fixed_shortcut: None,
        needs_active_layer: true,
        menu: MenuSlot::Tools,
        destructive: false,
        problem: Some(|editable, layer, selection| segment_plan(editable, layer, selection).err()),
        is_applicable: |env| {
            let (Some(layer_id), Some(editable)) = (env.active_layer, env.active_editable()) else {
                return false;
            };
            segment_plan(editable, layer_id, env.selection).is_ok()
        },
        run: Run::Apply(apply_delete_segment),
    },
    SelectionAction {
        id: "extend",
        shortcut_id: Some("action_extend"),
        fixed_shortcut: None,
        needs_active_layer: true,
        menu: MenuSlot::Tools,
        destructive: false,
        problem: None,
        is_applicable: |env| env.extend_target().is_some(),
        run: Run::Apply(apply_extend),
    },
    SelectionAction {
        id: "split",
        shortcut_id: Some("action_split"),
        fixed_shortcut: None,
        needs_active_layer: true,
        menu: MenuSlot::Tools,
        destructive: false,
        problem: None,
        is_applicable: |env| {
            let (Some(layer_id), Some(editable)) = (env.active_layer, env.active_editable()) else {
                return false;
            };
            !split_plans(editable, layer_id, env.selection).is_empty()
        },
        run: Run::Apply(apply_split),
    },
    SelectionAction {
        id: "merge",
        shortcut_id: Some("action_merge"),
        fixed_shortcut: None,
        needs_active_layer: true,
        menu: MenuSlot::Tools,
        destructive: false,
        problem: None,
        is_applicable: |env| env.selected_node_count() >= 2,
        run: Run::Apply(apply_merge),
    },
    SelectionAction {
        id: "create_junction",
        shortcut_id: None,
        fixed_shortcut: None,
        needs_active_layer: true,
        menu: MenuSlot::Tools,
        destructive: false,
        problem: Some(|editable, layer, selection| junction_plan(editable, layer, selection).err()),
        is_applicable: |env| {
            let (Some(layer_id), Some(editable)) = (env.active_layer, env.active_editable()) else {
                return false;
            };
            junction_plan(editable, layer_id, env.selection).is_ok()
        },
        run: Run::Apply(apply_create_junction),
    },
    SelectionAction {
        id: "straighten",
        shortcut_id: Some("action_straighten"),
        fixed_shortcut: None,
        needs_active_layer: true,
        menu: MenuSlot::Tools,
        destructive: false,
        problem: None,
        is_applicable: |env| {
            env.selected_ways()
                .iter()
                .any(|w| geometry::can_straighten(&w.points))
        },
        run: Run::Apply(apply_straighten),
    },
    SelectionAction {
        id: "simplify",
        shortcut_id: None,
        fixed_shortcut: None,
        needs_active_layer: true,
        menu: MenuSlot::Tools,
        destructive: false,
        problem: None,
        is_applicable: |env| env.selected_ways().iter().any(|w| w.node_ids.len() >= 3),
        run: Run::Apply(apply_simplify),
    },
    SelectionAction {
        id: "extract",
        shortcut_id: None,
        fixed_shortcut: None,
        needs_active_layer: true,
        menu: MenuSlot::Tools,
        destructive: false,
        problem: None,
        is_applicable: |env| {
            let (Some(layer_id), Some(editable)) = (env.active_layer, env.active_editable()) else {
                return false;
            };
            !extract_plans(editable, layer_id, env.selection).is_empty()
        },
        run: Run::Apply(apply_extract),
    },
    SelectionAction {
        id: "replace_geometry",
        shortcut_id: None,
        fixed_shortcut: None,
        needs_active_layer: true,
        menu: MenuSlot::Tools,
        destructive: false,
        problem: None,
        is_applicable: |env| {
            let (Some(layer_id), Some(editable)) = (env.active_layer, env.active_editable()) else {
                return false;
            };
            replace_geometry_pair(editable, layer_id, env.selection).is_some()
        },
        run: Run::Apply(apply_replace_geometry),
    },
    SelectionAction {
        id: "copy_features",
        shortcut_id: Some("copy_features"),
        fixed_shortcut: None,
        needs_active_layer: false,
        menu: MenuSlot::EditClipboard,
        destructive: false,
        problem: None,
        is_applicable: crate::clipboard_actions::can_copy,
        run: Run::Clipboard(ClipboardOp::Copy),
    },
    SelectionAction {
        id: "paste_features",
        shortcut_id: Some("paste_features"),
        fixed_shortcut: None,
        needs_active_layer: true,
        menu: MenuSlot::EditClipboard,
        destructive: false,
        problem: None,
        is_applicable: crate::clipboard_actions::can_paste,
        run: Run::Clipboard(ClipboardOp::Paste),
    },
    SelectionAction {
        id: "paste_features_source",
        shortcut_id: None,
        fixed_shortcut: None,
        needs_active_layer: true,
        menu: MenuSlot::EditClipboard,
        destructive: false,
        problem: None,
        is_applicable: crate::clipboard_actions::can_paste,
        run: Run::Clipboard(ClipboardOp::PasteAtSource),
    },
    SelectionAction {
        id: "duplicate_features",
        shortcut_id: Some("duplicate_features"),
        fixed_shortcut: None,
        needs_active_layer: false,
        menu: MenuSlot::EditClipboard,
        destructive: false,
        problem: None,
        is_applicable: crate::clipboard_actions::can_copy,
        run: Run::Clipboard(ClipboardOp::Duplicate),
    },
    SelectionAction {
        id: "align",
        shortcut_id: Some("action_align"),
        fixed_shortcut: None,
        needs_active_layer: true,
        menu: MenuSlot::Tools,
        destructive: false,
        problem: None,
        is_applicable: |env| env.selected_node_count() >= 3,
        run: Run::Apply(apply_align),
    },
    SelectionAction {
        id: "rotate",
        shortcut_id: None,
        // Hold the chord and move the pointer; not a keystroke, so it is
        // not customizable (see `is_rotate_chord` in main.rs).
        fixed_shortcut: Some(if cfg!(target_os = "macos") {
            "⇧⌘"
        } else {
            "Ctrl+Shift"
        }),
        needs_active_layer: true,
        menu: MenuSlot::Tools,
        destructive: false,
        problem: None,
        is_applicable: |env| {
            let (Some(layer_id), Some(editable)) = (env.active_layer, env.active_editable()) else {
                return false;
            };
            let points: Vec<LatLon> = rotatable_nodes(editable, layer_id, env.selection)
                .into_iter()
                .map(|(_, p)| p)
                .collect();
            osm_gpui::rotate::can_rotate(&points)
        },
        run: Run::Interactive(Interactive::Rotate),
    },
    SelectionAction {
        id: "scale",
        shortcut_id: Some("action_scale"),
        fixed_shortcut: None,
        needs_active_layer: true,
        menu: MenuSlot::Tools,
        destructive: false,
        problem: None,
        is_applicable: |env| {
            let (Some(layer_id), Some(editable)) = (env.active_layer, env.active_editable()) else {
                return false;
            };
            let points: Vec<LatLon> = rotatable_nodes(editable, layer_id, env.selection)
                .into_iter()
                .map(|(_, p)| p)
                .collect();
            osm_gpui::rotate::can_rotate(&points)
        },
        run: Run::Interactive(Interactive::Scale),
    },
    SelectionAction {
        id: "join_node_way",
        shortcut_id: None,
        fixed_shortcut: None,
        needs_active_layer: true,
        menu: MenuSlot::Tools,
        destructive: false,
        problem: None,
        is_applicable: |env| {
            let (Some(layer_id), Some(editable)) = (env.active_layer, env.active_editable()) else {
                return false;
            };
            join_node_way_target(editable, layer_id, env.selection).is_some()
        },
        run: Run::Apply(apply_join_node_way),
    },
    SelectionAction {
        id: "distribute",
        shortcut_id: None,
        fixed_shortcut: None,
        needs_active_layer: true,
        menu: MenuSlot::Tools,
        destructive: false,
        problem: None,
        is_applicable: |env| env.selected_node_count() >= 3,
        run: Run::Apply(apply_distribute),
    },
    SelectionAction {
        id: "parallel",
        shortcut_id: None,
        fixed_shortcut: None,
        needs_active_layer: true,
        menu: MenuSlot::Tools,
        destructive: false,
        problem: None,
        is_applicable: |env| env.selected_ways().iter().any(|w| w.node_ids.len() >= 2),
        // The dialog's answer is applied by `create_parallel_ways`.
        run: Run::Dialog(Dialog::ParallelOffset),
    },
    SelectionAction {
        id: "terrace",
        shortcut_id: None,
        fixed_shortcut: None,
        needs_active_layer: true,
        menu: MenuSlot::Tools,
        destructive: false,
        problem: None,
        is_applicable: |env| !env.selected_ways().iter().all(|w| !is_four_cornered(w)),
        // The dialog's answer is applied by `create_terrace`.
        run: Run::Dialog(Dialog::TerraceParts),
    },
    SelectionAction {
        id: "copy_tags",
        shortcut_id: Some("copy_tags"),
        fixed_shortcut: None,
        needs_active_layer: true,
        menu: MenuSlot::EditTags,
        destructive: false,
        problem: None,
        is_applicable: |env| {
            let (Some(layer_id), Some(editable)) = (env.active_layer, env.active_editable()) else {
                return false;
            };
            copy_source(editable, layer_id, env.selection).is_some()
        },
        run: Run::TagClipboard(apply_copy_tags),
    },
    SelectionAction {
        id: "paste_tags",
        shortcut_id: Some("paste_tags"),
        fixed_shortcut: None,
        needs_active_layer: true,
        menu: MenuSlot::EditTags,
        destructive: false,
        problem: None,
        is_applicable: |env| {
            env.active_layer.is_some_and(|layer_id| {
                env.active_editable().is_some()
                    && !env.clipboards.tags.is_empty()
                    && !paste_targets(layer_id, env.selection).is_empty()
            })
        },
        run: Run::TagClipboard(apply_paste_tags),
    },
    SelectionAction {
        id: "add_to_relation",
        shortcut_id: None,
        fixed_shortcut: None,
        needs_active_layer: true,
        menu: MenuSlot::Tools,
        destructive: false,
        problem: None,
        is_applicable: |env| {
            let (Some(layer_id), Some(editable)) = (env.active_layer, env.active_editable()) else {
                return false;
            };
            !member_candidates(editable, layer_id, env.selection).is_empty()
                && !editable.relation_ids().is_empty()
        },
        // The chosen relation is applied by `add_to_relation`.
        run: Run::Dialog(Dialog::RelationPicker),
    },
    SelectionAction {
        id: "new_relation",
        shortcut_id: None,
        fixed_shortcut: None,
        needs_active_layer: true,
        menu: MenuSlot::Tools,
        destructive: false,
        problem: None,
        is_applicable: |env| {
            let (Some(layer_id), Some(editable)) = (env.active_layer, env.active_editable()) else {
                return false;
            };
            !relation_member_candidates(editable, layer_id, env.selection).is_empty()
        },
        run: Run::Apply(apply_new_relation),
    },
    SelectionAction {
        id: "create_multipolygon",
        shortcut_id: None,
        fixed_shortcut: None,
        needs_active_layer: true,
        menu: MenuSlot::Tools,
        destructive: false,
        problem: None,
        // A lone open way can never close into a ring.
        is_applicable: |env| {
            let ways = env.selected_ways();
            ways.len() >= 2
                || ways
                    .iter()
                    .any(|w| w.node_ids.len() >= 4 && w.node_ids.first() == w.node_ids.last())
        },
        run: Run::Apply(apply_create_multipolygon),
    },
    SelectionAction {
        id: "purge",
        shortcut_id: None,
        fixed_shortcut: None,
        needs_active_layer: false,
        menu: MenuSlot::Tools,
        destructive: false,
        problem: None,
        is_applicable: |env| {
            env.selection.iter().any(|f| {
                env.layers
                    .find_layer(f.layer_id)
                    .is_some_and(|l| l.as_editable().is_some())
            })
        },
        run: Run::Apply(apply_purge),
    },
    SelectionAction {
        id: "select_connected",
        shortcut_id: None,
        fixed_shortcut: None,
        needs_active_layer: true,
        menu: MenuSlot::EditSelect,
        destructive: false,
        problem: None,
        is_applicable: |env| {
            env.active_editable().is_some_and(|e| {
                !related_seeds(e, env.active_layer, env.selection, Some(FeatureKind::Way))
                    .is_empty()
            })
        },
        run: Run::Select(select_connected),
    },
    SelectionAction {
        id: "select_similar",
        shortcut_id: None,
        fixed_shortcut: None,
        needs_active_layer: true,
        menu: MenuSlot::EditSelect,
        destructive: false,
        problem: None,
        is_applicable: |env| {
            env.active_editable().is_some_and(|e| {
                !related_seeds(e, env.active_layer, env.selection, None).is_empty()
            })
        },
        run: Run::Select(select_similar),
    },
    SelectionAction {
        id: "todo_add",
        shortcut_id: None,
        fixed_shortcut: None,
        needs_active_layer: false,
        menu: MenuSlot::Tools,
        destructive: false,
        problem: None,
        is_applicable: |env| env.selection.iter().any(|f| !env.todo.contains(f)),
        run: Run::Todo(TodoOp::Add),
    },
    SelectionAction {
        id: "todo_done",
        shortcut_id: None,
        fixed_shortcut: None,
        needs_active_layer: false,
        menu: MenuSlot::Tools,
        destructive: false,
        problem: None,
        is_applicable: |env| env.selection.iter().any(|f| env.todo.contains(f)),
        run: Run::Todo(TodoOp::Done),
    },
    SelectionAction {
        id: "delete",
        shortcut_id: None,
        fixed_shortcut: Some("⌫"),
        needs_active_layer: false,
        menu: MenuSlot::None,
        destructive: true,
        problem: None,
        is_applicable: |env| {
            env.selection.iter().any(|f| {
                env.layers
                    .find_layer(f.layer_id)
                    .is_some_and(|l| l.as_editable().is_some())
            })
        },
        run: Run::Apply(apply_delete),
    },
];

/// The named submenu of the Tools menu that lists an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolsGroup {
    Shape,
    Transform,
    Ways,
    Relations,
}

impl ToolsGroup {
    pub(crate) const ALL: [ToolsGroup; 4] = [
        ToolsGroup::Shape,
        ToolsGroup::Transform,
        ToolsGroup::Ways,
        ToolsGroup::Relations,
    ];

    /// Catalog key of the submenu's title.
    pub(crate) fn title_key(self) -> &'static str {
        match self {
            ToolsGroup::Shape => "menu.tools.shape",
            ToolsGroup::Transform => "menu.tools.transform",
            ToolsGroup::Ways => "menu.tools.ways",
            ToolsGroup::Relations => "menu.tools.relations",
        }
    }
}

/// The Tools submenu holding the action `id`; `None` for the few Tools
/// actions that stay at the top level of the menu.
pub(crate) fn tools_group(id: &str) -> Option<ToolsGroup> {
    Some(match id {
        "square" | "circularize" | "straighten" | "simplify" => ToolsGroup::Shape,
        "rotate" | "scale" | "align" | "distribute" | "parallel" | "terrace" => {
            ToolsGroup::Transform
        }
        "reverse" | "join" | "separate" | "unjoin" | "delete_segment" | "extend" | "split"
        | "merge" | "create_junction" | "extract" | "replace_geometry" | "join_node_way" => {
            ToolsGroup::Ways
        }
        "add_to_relation" | "new_relation" | "create_multipolygon" => ToolsGroup::Relations,
        _ => return None,
    })
}

/// The actions the menu bar lists in `slot`, in table order.
pub(crate) fn in_menu(slot: MenuSlot) -> impl Iterator<Item = &'static SelectionAction> {
    ACTIONS.iter().filter(move |a| a.menu == slot)
}

pub(crate) fn find(id: &str) -> Option<&'static SelectionAction> {
    ACTIONS.iter().find(|a| a.id == id)
}

/// The action whose customizable shortcut currently resolves to the bare key
/// `key`, if any.
pub(crate) fn find_by_key(
    settings: &osm_gpui::settings_store::AppSettings,
    key: &str,
) -> Option<&'static SelectionAction> {
    ACTIONS.iter().find(|a| {
        a.shortcut_id.is_some_and(|sid| {
            // Only the bare-key shortcuts; Copy/Paste Tags are key bindings.
            osm_gpui::keybindings::def(sid)
                .category
                .is_bare_key_category()
                && osm_gpui::keybindings::effective_spec(settings, sid) == key
        })
    })
}

impl SelectionAction {
    /// The actions applicable to `env`, in table order.
    pub(crate) fn applicable<'a>(
        env: &'a ActionEnv<'a>,
    ) -> impl Iterator<Item = &'static Self> + 'a {
        ACTIONS.iter().filter(|a| (a.is_applicable)(env))
    }

    /// The function of an action that runs as `Run::Apply`, for tests that
    /// drive it without a viewer.
    #[cfg(test)]
    pub(crate) fn apply(&self) -> ApplyFn {
        match self.run {
            Run::Apply(apply) => apply,
            _ => panic!("{} does not run as Run::Apply", self.id),
        }
    }

    /// Run an action that changes layers directly (`Apply` or `TagClipboard`),
    /// for tests that drive actions without a viewer.
    #[cfg(test)]
    pub(crate) fn run_direct(
        &self,
        layers: &mut LayerManager,
        selection: &[FeatureRef],
        active: Option<LayerId>,
        clipboards: &mut Clipboards,
    ) -> Result<ActionOutcome, String> {
        match self.run {
            Run::Apply(apply) => apply(layers, selection, active),
            Run::TagClipboard(apply) => apply(layers, selection, active, clipboards),
            _ => panic!("{} does not run directly", self.id),
        }
    }

    /// Catalog key of [`Self::label`].
    pub(crate) fn label_key(&self) -> String {
        format!("action.{}.label", self.id)
    }

    /// Localized menu label, e.g. "Square".
    pub(crate) fn label(&self) -> SharedString {
        tr_dynamic(&self.label_key())
    }

    /// Localized status-bar message when run with an unsuitable selection.
    pub(crate) fn hint(&self) -> SharedString {
        tr_dynamic(&format!("action.{}.hint", self.id))
    }

    /// Why this action can't run with `env`, for the status bar.
    pub(crate) fn why_not(&self, env: &ActionEnv) -> SharedString {
        if self.needs_active_layer && env.active_editable().is_none() {
            return tr!("action.no_data");
        }
        let specific = match (self.problem, env.active_layer, env.active_editable()) {
            (Some(problem), Some(layer), Some(editable)) => problem(editable, layer, env.selection),
            _ => None,
        };
        specific.map_or_else(|| self.hint(), SharedString::from)
    }

    /// The shortcut to show next to this action, under the user's settings.
    pub(crate) fn shortcut_label(
        &self,
        settings: &osm_gpui::settings_store::AppSettings,
    ) -> Option<String> {
        if let Some(sid) = self.shortcut_id {
            return Some(display_shortcut(&osm_gpui::keybindings::effective_spec(
                settings, sid,
            )));
        }
        self.fixed_shortcut.map(str::to_string)
    }
}

/// Human-readable form of a keystroke spec: a bare letter shows uppercase,
/// as in menus ("q" -> "Q"). Modifiers follow the running platform's
/// conventions (see [`display_shortcut_for`]).
pub(crate) fn display_shortcut(spec: &str) -> String {
    display_shortcut_for(spec, cfg!(target_os = "macos"))
}

/// [`display_shortcut`] for an explicit platform. On macOS the modifiers show
/// as symbols in the order macOS menus use ("cmd-shift-c" -> "⇧⌘C") and
/// `secondary` is Cmd. Elsewhere they are spelled out in the usual
/// Windows/Linux order ("secondary-shift-c" -> "Ctrl+Shift+C"), `secondary`
/// is Ctrl, and `cmd` is the Windows/Super key.
pub(crate) fn display_shortcut_for(spec: &str, mac: bool) -> String {
    // Slots: ctrl, alt, shift, platform (Cmd / Win key).
    const PREFIXES: [(&str, Option<usize>); 7] = [
        ("ctrl-", Some(0)),
        ("alt-", Some(1)),
        ("shift-", Some(2)),
        ("cmd-", Some(3)),
        ("super-", Some(3)),
        ("win-", Some(3)),
        ("secondary-", None),
    ];
    let mut held = [false; 4];
    let mut key = spec;
    'strip: loop {
        for (prefix, slot) in PREFIXES {
            if let Some(rest) = key.strip_prefix(prefix) {
                let slot = slot.unwrap_or(if mac { 3 } else { 0 });
                held[slot] = true;
                key = rest;
                continue 'strip;
            }
        }
        break;
    }
    let key = match key {
        "backspace" | "delete" => "⌫".to_string(),
        k if k.chars().count() == 1 => k.to_uppercase(),
        k => k.to_string(),
    };
    let labels: [&str; 4] = if mac {
        ["⌃", "⌥", "⇧", "⌘"]
    } else {
        ["Ctrl+", "Alt+", "Shift+", "Win+"]
    };
    let modifiers: String = labels
        .iter()
        .zip(held)
        .filter(|(_, held)| *held)
        .map(|(label, _)| *label)
        .collect();
    format!("{modifiers}{key}")
}

/// The message for an edit the layer refused. Callers have checked what
/// they can beforehand, so this is not expected to reach the user.
pub(crate) fn refused(e: EditError) -> String {
    tr!("action.edit_refused", detail = e.to_string()).to_string()
}

/// Edit `editable` through a recording. If `edit` fails, everything it did is
/// undone and the layer is as it was; if it succeeds, the recorded ops come
/// back for the undo step.
pub(crate) fn record_edit<T>(
    layer_id: LayerId,
    editable: &mut dyn EditableLayer,
    edit: impl FnOnce(&mut Recording<'_>) -> Result<T, String>,
) -> Result<(T, Vec<EditOp>), String> {
    let mut rec = Recording::new(layer_id, editable);
    match edit(&mut rec) {
        Ok(value) => Ok((value, rec.into_ops())),
        Err(message) => {
            roll_back_recording(rec);
            Err(message)
        }
    }
}

/// Set tag `key` of a feature to `value`, or remove it when `value` is `None`.
fn write_tag(
    rec: &mut Recording<'_>,
    kind: FeatureKind,
    id: i64,
    key: &str,
    value: Option<&str>,
) -> Result<(), String> {
    match value {
        Some(value) => rec.set_tag(kind, id, key, value),
        None => rec.remove_tag(kind, id, key),
    }
    .map_err(refused)
}

fn active_editable_mut(
    layers: &mut LayerManager,
    active: Option<LayerId>,
) -> Result<(LayerId, &mut dyn EditableLayer), String> {
    let id = active.ok_or_else(|| tr!("action.no_data").to_string())?;
    let editable = layers
        .find_layer_mut(id)
        .and_then(|l| l.as_editable_mut())
        .ok_or_else(|| tr!("action.not_editable").to_string())?;
    Ok((id, editable))
}

/// Computes new positions for a way's points; see `reshape_ways`.
type ReshapeFn = fn(&[LatLon]) -> Result<Option<Vec<LatLon>>, String>;

/// Move nodes by running `reshape` over each selected way's positions.
/// `reshape` returns new positions for every point of the way, `Ok(None)` to
/// leave the way alone, or `Err` with a message to refuse the whole action.
/// Nodes shared between selected ways see each other's moves, and the whole
/// thing is recorded as one `MoveNodes` step.
fn reshape_ways(
    layers: &mut LayerManager,
    selection: &[FeatureRef],
    active: Option<LayerId>,
    reshape: ReshapeFn,
    none_changed: fn() -> SharedString,
    done: fn(usize) -> SharedString,
) -> Result<ActionOutcome, String> {
    let (layer_id, editable) = active_editable_mut(layers, active)?;
    let ways = selected_ways_in(editable, layer_id, selection);

    let mut original: HashMap<NodeId, LatLon> = HashMap::new();
    let mut current: HashMap<NodeId, LatLon> = HashMap::new();
    let mut changed_ways = 0usize;
    for way in &ways {
        let points: Vec<LatLon> = way
            .node_ids
            .iter()
            .zip(&way.points)
            .map(|(id, p)| *current.get(id).unwrap_or(p))
            .collect();
        let Some(new_points) = reshape(&points)? else {
            continue;
        };
        for ((&id, &old), new) in way.node_ids.iter().zip(&way.points).zip(new_points) {
            original.entry(id).or_insert(old);
            current.insert(id, new);
        }
        changed_ways += 1;
    }
    if changed_ways == 0 {
        return Err(none_changed().to_string());
    }

    let mut moves: Vec<(NodeId, LatLon)> = current
        .iter()
        .filter(|(id, after)| original[id] != **after)
        .map(|(&id, &p)| (id, p))
        .collect();
    moves.sort_by_key(|m| m.0);
    if moves.is_empty() {
        return Err(none_changed().to_string());
    }
    let ((), ops) = record_edit(layer_id, editable, |rec| {
        rec.commit_node_moves(&moves).map_err(refused)
    })?;

    Ok(ActionOutcome {
        undo: Some(UndoableAction::edit(
            layer_id,
            EditLabel::MovedNodes(moves.len()),
            ops,
        )),
        status: done(changed_ways).to_string(),
        clear_selection: false,
        select: None,
        continue_way: None,
    })
}

fn apply_square(
    layers: &mut LayerManager,
    selection: &[FeatureRef],
    active: Option<LayerId>,
) -> Result<ActionOutcome, String> {
    reshape_ways(
        layers,
        selection,
        active,
        |points| Ok(geometry::orthogonalize(points)),
        || tr!("action.square.none"),
        |n| tr_count!("action.square.done", n),
    )
}

/// Straighten the selected open ways (iD "Straighten"): see
/// `geometry::straighten`. A way that bends more than
/// `geometry::STRAIGHTEN_MAX_DEVIATION` of its length refuses the whole
/// action, so a curved road is never flattened by accident.
fn apply_straighten(
    layers: &mut LayerManager,
    selection: &[FeatureRef],
    active: Option<LayerId>,
) -> Result<ActionOutcome, String> {
    reshape_ways(
        layers,
        selection,
        active,
        |points| match geometry::straighten(points) {
            Ok(straight) => Ok(Some(straight)),
            Err(geometry::StraightenError::NotApplicable) => Ok(None),
            Err(geometry::StraightenError::NoLine) => {
                Err(tr!("action.straighten.error.no_line").to_string())
            }
            Err(geometry::StraightenError::TooCurved) => Err(tr!(
                "action.straighten.error.too_curved",
                percent = (geometry::STRAIGHTEN_MAX_DEVIATION * 100.0).round()
            )
            .to_string()),
        },
        || tr!("action.straighten.none"),
        |n| tr_count!("action.straighten.done", n),
    )
}

/// The vertices of `way_id` that Simplify Way must keep, one flag per entry
/// of `node_ids`: shared with another way (or visited twice by this one),
/// tagged, or a relation member. (The end nodes are always kept by
/// `geometry::simplify_keep`.)
fn simplify_pins(
    editable: &dyn EditableLayer,
    layer_id: LayerId,
    node_ids: &[NodeId],
) -> Vec<bool> {
    node_ids
        .iter()
        .map(|&id| {
            let node = FeatureRef {
                layer_id,
                kind: FeatureKind::Node,
                id: id.get(),
            };
            node_ids.iter().filter(|&&n| n == id).count() > 1
                || editable.ways_using_node(id).len() > 1
                || !editable.relations_containing_node(id).is_empty()
                || editable
                    .feature_tags(&node)
                    .is_some_and(|tags| !tags.is_empty())
        })
        .collect()
}

/// Simplify Way: Douglas-Peucker-drop the vertices of each selected way within the "Simplify Way
/// tolerance" setting (read on every run) of the line through their neighbours, keeping those
/// `simplify_pins` marks and enough for a closed way to keep 4 entries. Dropped nodes are deleted.
/// One undo step: the way edits, then the node deletions.
fn apply_simplify(
    layers: &mut LayerManager,
    selection: &[FeatureRef],
    active: Option<LayerId>,
) -> Result<ActionOutcome, String> {
    let tolerance = osm_gpui::settings_store::snapshot().simplify_tolerance();
    simplify_ways(layers, selection, active, tolerance)
}

/// Simplify Way with an explicit tolerance in metres; see [`apply_simplify`].
pub(crate) fn simplify_ways(
    layers: &mut LayerManager,
    selection: &[FeatureRef],
    active: Option<LayerId>,
    tolerance: f64,
) -> Result<ActionOutcome, String> {
    let (layer_id, editable) = active_editable_mut(layers, active)?;
    let mut way_edits: Vec<(WayId, Vec<NodeId>)> = Vec::new();
    let mut dropped: Vec<NodeId> = Vec::new();
    let mut done_ways: Vec<WayId> = Vec::new();
    for way in selected_ways_in(editable, layer_id, selection) {
        if done_ways.contains(&way.way_id) {
            continue;
        }
        done_ways.push(way.way_id);
        let pins = simplify_pins(editable, layer_id, &way.node_ids);
        let keep = geometry::simplify_keep(&way.points, &pins, tolerance);
        let after: Vec<NodeId> = way
            .node_ids
            .iter()
            .zip(&keep)
            .filter(|(_, &k)| k)
            .map(|(&id, _)| id)
            .collect();
        let closed = way.node_ids.len() > 1 && way.node_ids.first() == way.node_ids.last();
        if after.len() == way.node_ids.len() || (closed && after.len() < 4) {
            continue;
        }
        way_edits.push((way.way_id, after));
        dropped.extend(
            way.node_ids
                .iter()
                .zip(&keep)
                .filter(|(_, &k)| !k)
                .map(|(&id, _)| id),
        );
    }
    if dropped.is_empty() {
        return Err(tr!("action.simplify.none", tolerance = tolerance).to_string());
    }
    let status =
        tr_count!("action.simplify.done", dropped.len(), tolerance = tolerance).to_string();
    let ((), ops) = record_edit(layer_id, editable, |rec| {
        for (way_id, after) in way_edits {
            rec.set_way_nodes(way_id, after).map_err(refused)?;
        }
        for &id in &dropped {
            // A dropped node another way still uses is refused, and stays.
            let _ = rec.delete_feature(FeatureKind::Node, id.get());
        }
        Ok(())
    })?;
    let select = selection
        .iter()
        .filter(|f| {
            !(f.layer_id == layer_id
                && f.kind == FeatureKind::Node
                && dropped.contains(&NodeId(f.id)))
        })
        .cloned()
        .collect();
    Ok(ActionOutcome {
        undo: Some(UndoableAction::edit(
            layer_id,
            EditLabel::Text(status.clone()),
            ops,
        )),
        status,
        clear_selection: false,
        select: Some(select),
        continue_way: None,
    })
}

fn apply_circularize(
    layers: &mut LayerManager,
    selection: &[FeatureRef],
    active: Option<LayerId>,
) -> Result<ActionOutcome, String> {
    reshape_ways(
        layers,
        selection,
        active,
        |points| Ok(geometry::circularize(points)),
        || tr!("action.circularize.hint"),
        |n| tr_count!("action.circularize.done", n),
    )
}

/// The most characters the server allows in a tag key or value.
const MAX_TAG_CHARS: usize = 255;

fn apply_reverse(
    layers: &mut LayerManager,
    selection: &[FeatureRef],
    active: Option<LayerId>,
) -> Result<ActionOutcome, String> {
    let (layer_id, editable) = active_editable_mut(layers, active)?;
    let ways = selected_ways_in(editable, layer_id, selection);
    // Renaming `:forward` to `:backward` or negating an incline can push a
    // key or value past the server's limit; refuse before changing anything.
    let too_long = |changes: Vec<topology::TagChange>| {
        changes.iter().any(|(key, _, after)| {
            after.is_some()
                && (key.chars().count() > MAX_TAG_CHARS
                    || after
                        .as_ref()
                        .is_some_and(|v| v.chars().count() > MAX_TAG_CHARS))
        })
    };
    for way in ways.iter().filter(|w| w.node_ids.len() >= 2) {
        let way_ref = FeatureRef {
            layer_id,
            kind: FeatureKind::Way,
            id: way.way_id.get(),
        };
        let mut over = too_long(topology::reversed_tag_changes(
            &editable.feature_tags(&way_ref).unwrap_or_default(),
        ));
        for &node_id in &way.node_ids {
            let node_ref = FeatureRef {
                layer_id,
                kind: FeatureKind::Node,
                id: node_id.get(),
            };
            over |= too_long(topology::reversed_node_tag_changes(
                &editable.feature_tags(&node_ref).unwrap_or_default(),
            ));
        }
        if over {
            return Err(tr!("action.reverse.error.tag_too_long", way = way.way_id).to_string());
        }
    }
    let targets: Vec<&WayGeometry> = ways.iter().filter(|w| w.node_ids.len() >= 2).collect();
    if targets.is_empty() {
        return Err(tr!("action.reverse.hint").to_string());
    }
    let (reversed, ops) = record_edit(layer_id, editable, |rec| {
        let mut reversed = Vec::new();
        for way in &targets {
            rec.reverse_way(way.way_id).map_err(refused)?;
            reversed.push(way.way_id);
            // Keep direction-dependent tags meaning the same thing.
            let way_ref = FeatureRef {
                layer_id,
                kind: FeatureKind::Way,
                id: way.way_id.get(),
            };
            let tags = rec.layer().feature_tags(&way_ref).unwrap_or_default();
            for (key, _, after) in topology::reversed_tag_changes(&tags) {
                write_tag(
                    rec,
                    FeatureKind::Way,
                    way.way_id.get(),
                    &key,
                    after.as_deref(),
                )?;
            }
        }
        // Facing tags on the ways' nodes (a stop sign's `direction=forward`,
        // `traffic_sign:forward`) flip too. A node shared by several reversed
        // ways is flipped once; a node that is also used by a way that is not
        // being reversed keeps its tags, since it still faces the right way
        // for that way.
        let mut seen_nodes = std::collections::HashSet::new();
        for way in targets.iter().filter(|w| reversed.contains(&w.way_id)) {
            for &node_id in &way.node_ids {
                if !seen_nodes.insert(node_id) {
                    continue;
                }
                if rec
                    .layer()
                    .ways_using_node(node_id)
                    .iter()
                    .any(|w| !reversed.contains(w))
                {
                    continue;
                }
                let node_ref = FeatureRef {
                    layer_id,
                    kind: FeatureKind::Node,
                    id: node_id.get(),
                };
                let tags = rec.layer().feature_tags(&node_ref).unwrap_or_default();
                for (key, _, after) in topology::reversed_node_tag_changes(&tags) {
                    write_tag(
                        rec,
                        FeatureKind::Node,
                        node_id.get(),
                        &key,
                        after.as_deref(),
                    )?;
                }
            }
        }
        // Route relations: a member's `forward`/`backward` role swaps with its way.
        let mut relation_ids: Vec<RelationId> = reversed
            .iter()
            .flat_map(|id| rec.layer().relations_containing_way(*id))
            .collect();
        relation_ids.sort_unstable();
        relation_ids.dedup();
        for relation_id in relation_ids {
            let Some(relation) = rec.layer().relation(relation_id) else {
                continue;
            };
            let mut after = relation.members.clone();
            let mut changed = false;
            for member in after.iter_mut() {
                if member.member_type == osm_gpui::osm::MemberType::Way
                    && reversed.contains(&WayId(member.reference))
                {
                    let flipped = match member.role.as_str() {
                        "forward" => "backward",
                        "backward" => "forward",
                        _ => continue,
                    };
                    member.role = flipped.to_string();
                    changed = true;
                }
            }
            if changed {
                rec.set_relation_members(relation_id, after)
                    .map_err(refused)?;
            }
        }
        Ok(reversed)
    })?;
    // The node order, the tag flips and the role swaps are one undo step.
    let status = tr_count!("action.reverse.done", reversed.len()).to_string();
    Ok(ActionOutcome {
        undo: Some(UndoableAction::edit(
            layer_id,
            EditLabel::Reversed(reversed.len()),
            ops,
        )),
        status,
        clear_selection: false,
        select: None,
        continue_way: None,
    })
}

/// Where a vertex of the growing union outline comes from.
#[derive(Clone, Copy, PartialEq)]
enum Slot {
    /// An existing node.
    Existing(i64),
    /// The `n`th entry of `OverlapUnion::new_nodes`.
    New(usize),
}

/// The outline around two or more overlapping closed ways, when the
/// selection is all closed ways that unite into a single outline.
struct OverlapUnion {
    ways: Vec<JoinWay>,
    /// The union outline, open (the first vertex is not repeated).
    ring: Vec<Slot>,
    /// Where the outlines cross, in the plane the union was built in.
    new_nodes: Vec<osm_gpui::polygon_union::Pt>,
    /// Longitude scale that makes the plane the union was built in roughly
    /// metric.
    lon_scale: f64,
}

fn overlap_union(
    editable: &dyn EditableLayer,
    layer_id: LayerId,
    selection: &[FeatureRef],
) -> Option<OverlapUnion> {
    use osm_gpui::polygon_union::{self, Pt, Vertex};

    let ways = join_ways_in(editable, layer_id, selection);
    if ways.len() < 2
        || ways
            .iter()
            .any(|w| w.nodes.len() < 4 || w.nodes.first() != w.nodes.last())
    {
        return None;
    }
    let positions = |which: usize| -> Option<Vec<LatLon>> {
        ids_of_ring(&ways, which)
            .iter()
            .map(|&id| editable.node_lat_lon(NodeId(id)))
            .collect()
    };
    let points = (0..ways.len()).map(positions).collect::<Option<Vec<_>>>()?;
    let mean_lat = points[0].iter().map(|p| p.lat).sum::<f64>() / points[0].len() as f64;
    let lon_scale = mean_lat.to_radians().cos();
    let plane: Vec<Vec<Pt>> = points
        .iter()
        .map(|ring| ring.iter().map(|p| (p.lon * lon_scale, p.lat)).collect())
        .collect();

    // Fold the ways into the first one's outline, each step uniting it with
    // any remaining way that overlaps the outline so far.
    let mut acc: Vec<(Pt, Slot)> = plane[0]
        .iter()
        .zip(ids_of_ring(&ways, 0))
        .map(|(&p, &id)| (p, Slot::Existing(id)))
        .collect();
    let mut new_nodes: Vec<Pt> = Vec::new();
    let mut remaining: Vec<usize> = (1..ways.len()).collect();
    while !remaining.is_empty() {
        let acc_pts: Vec<Pt> = acc.iter().map(|&(p, _)| p).collect();
        let (pos, union) = remaining.iter().enumerate().find_map(|(pos, &w)| {
            let ids = ids_of_ring(&ways, w);
            polygon_union::union(&acc_pts, &plane[w], |i, j| {
                acc[i].1 == Slot::Existing(ids[j])
            })
            .ok()
            .map(|u| (pos, u))
        })?;
        let w = remaining.remove(pos);
        let ids = ids_of_ring(&ways, w);
        let next: Vec<(Pt, Slot)> = union
            .ring
            .iter()
            .map(|v| match *v {
                Vertex::Original { which: 0, index } => acc[index],
                Vertex::Original { index, .. } => (plane[w][index], Slot::Existing(ids[index])),
                Vertex::Crossing(k) => {
                    new_nodes.push(union.crossings[k]);
                    (union.crossings[k], Slot::New(new_nodes.len() - 1))
                }
            })
            .collect();
        acc = next;
    }
    Some(OverlapUnion {
        ways,
        ring: acc.into_iter().map(|(_, s)| s).collect(),
        new_nodes,
        lon_scale,
    })
}

/// Join overlapping closed ways into one: the first selected way takes the
/// outline around all of them and the others are deleted.
fn apply_overlap_union(
    editable: &mut dyn EditableLayer,
    layer_id: LayerId,
    ov: OverlapUnion,
) -> Result<ActionOutcome, String> {
    let keep = ov.ways[0].id;
    let drops: Vec<i64> = ov.ways[1..].iter().map(|w| w.id).collect();
    let tags = topology::merge_way_tags(&ov.ways).map_err(|e| e.message())?;
    let ring_len = ov.ring.len() + 1;
    if let Some(m) = osm_gpui::limits::way_over_limit(ring_len, osm_gpui::limits::join_message) {
        return Err(m);
    }
    // Relations the dropped ways are in: their place goes to the kept way.
    let keep_way = WayId(keep);
    let drop_ways: Vec<WayId> = drops.iter().map(|&id| WayId(id)).collect();
    let mut relation_ids: Vec<RelationId> = drop_ways
        .iter()
        .flat_map(|&id| editable.relations_containing_way(id))
        .collect();
    relation_ids.sort_unstable();
    relation_ids.dedup();
    let mut relation_edits = Vec::new();
    for relation_id in relation_ids {
        let Some(relation) = editable.relation(relation_id) else {
            continue;
        };
        let after = osm_gpui::relations::join_members(&relation, keep_way, &drop_ways)
            .map_err(|e| e.message())?;
        if let Some(after) = after {
            relation_edits.push((relation_id, after));
        }
    }
    // Corners that end up inside the union, and so off the outline: they go
    // too unless something else still uses them.
    let on_outline: std::collections::HashSet<i64> = ov
        .ring
        .iter()
        .filter_map(|s| match *s {
            Slot::Existing(id) => Some(id),
            Slot::New(_) => None,
        })
        .collect();
    let ours: std::collections::HashSet<i64> = ov.ways.iter().map(|w| w.id).collect();
    let mut dropped_nodes: Vec<i64> = Vec::new();
    for which in 0..ov.ways.len() {
        for &id in ids_of_ring(&ov.ways, which) {
            let only_ours = editable
                .ways_using_node(NodeId(id))
                .iter()
                .all(|w| ours.contains(&w.get()));
            let plain = editable
                .feature_tags(&FeatureRef {
                    layer_id,
                    kind: FeatureKind::Node,
                    id,
                })
                .is_none_or(|t| t.is_empty())
                && editable.relations_containing_node(NodeId(id)).is_empty();
            if !on_outline.contains(&id) && only_ours && plain && !dropped_nodes.contains(&id) {
                dropped_nodes.push(id);
            }
        }
    }
    let kept_tags = ov.ways[0].tags.clone();
    let count = ov.ways.len();
    let (lon_scale, new_nodes, ring) = (ov.lon_scale, ov.new_nodes, ov.ring);

    let ((), ops) = record_edit(layer_id, editable, |rec| {
        let new_ids: Vec<NodeId> = new_nodes
            .iter()
            .map(|&(x, y)| rec.add_node(LatLon::new(y, x / lon_scale)))
            .collect();
        let mut nodes: Vec<NodeId> = ring
            .iter()
            .map(|s| match *s {
                Slot::Existing(id) => NodeId(id),
                Slot::New(k) => new_ids[k],
            })
            .collect();
        nodes.push(nodes[0]);
        rec.set_way_nodes(keep_way, nodes).map_err(refused)?;
        for (key, value) in tags.sorted() {
            if !kept_tags.contains_key(key) {
                rec.set_tag(FeatureKind::Way, keep, key, value)
                    .map_err(refused)?;
            }
        }
        for (relation_id, after) in relation_edits {
            rec.set_relation_members(relation_id, after)
                .map_err(refused)?;
        }
        for id in &drops {
            rec.delete_feature(FeatureKind::Way, *id).map_err(refused)?;
        }
        for id in &dropped_nodes {
            rec.delete_feature(FeatureKind::Node, *id)
                .map_err(refused)?;
        }
        Ok(())
    })?;

    let label = tr_count!("action.join.done", count).to_string();
    Ok(ActionOutcome {
        undo: Some(UndoableAction::edit(
            layer_id,
            EditLabel::Text(label.clone()),
            ops,
        )),
        status: label,
        clear_selection: false,
        select: Some(vec![FeatureRef {
            layer_id,
            kind: FeatureKind::Way,
            id: keep,
        }]),
        continue_way: None,
    })
}

fn ids_of_ring(ways: &[JoinWay], which: usize) -> &[i64] {
    &ways[which].nodes[..ways[which].nodes.len() - 1]
}

/// The way that keeps its identity and the way whose shape it takes, when the
/// selection is exactly two ways that are both open or both closed. The way
/// from the server (positive id) is kept when only one is; otherwise the
/// first selected.
fn replace_geometry_pair(
    editable: &dyn EditableLayer,
    layer_id: LayerId,
    selection: &[FeatureRef],
) -> Option<(JoinWay, JoinWay)> {
    let mut ways = join_ways_in(editable, layer_id, selection);
    let closed = |w: &JoinWay| w.nodes.len() >= 4 && w.nodes.first() == w.nodes.last();
    if ways.len() != 2
        || ways.iter().any(|w| w.nodes.len() < 2)
        || closed(&ways[0]) != closed(&ways[1])
        || ways[0].nodes == ways[1].nodes
    {
        return None;
    }
    if ways[0].id < 0 && ways[1].id > 0 {
        ways.swap(0, 1);
    }
    let source = ways.pop()?;
    let target = ways.pop()?;
    Some((target, source))
}

/// Give one way the other's node list: the target keeps its id, tags and
/// history, gains the source's tags it lacks and takes its place in the
/// source's relations. The source way goes, and so do the target's old nodes
/// that nothing else needs. One undo step.
fn apply_replace_geometry(
    layers: &mut LayerManager,
    selection: &[FeatureRef],
    active: Option<LayerId>,
) -> Result<ActionOutcome, String> {
    let (layer_id, editable) = active_editable_mut(layers, active)?;
    let (target, source) = replace_geometry_pair(editable, layer_id, selection)
        .ok_or_else(|| tr!("action.replace_geometry.hint").to_string())?;
    if let Some(m) =
        osm_gpui::limits::way_over_limit(source.nodes.len(), osm_gpui::limits::join_message)
    {
        return Err(m);
    }
    let (target_way, source_way) = (WayId(target.id), WayId(source.id));
    let mut relation_ids = editable.relations_containing_way(source_way);
    relation_ids.sort_unstable();
    relation_ids.dedup();
    let mut relation_edits = Vec::new();
    for relation_id in relation_ids {
        let Some(relation) = editable.relation(relation_id) else {
            continue;
        };
        let after = osm_gpui::relations::join_members(&relation, target_way, &[source_way])
            .map_err(|e| e.message())?;
        if let Some(after) = after {
            relation_edits.push((relation_id, after));
        }
    }
    let mut orphans: Vec<i64> = Vec::new();
    for &id in &target.nodes {
        let node_ref = FeatureRef {
            layer_id,
            kind: FeatureKind::Node,
            id,
        };
        let unused = !source.nodes.contains(&id)
            && !orphans.contains(&id)
            && editable
                .ways_using_node(NodeId(id))
                .iter()
                .all(|w| w.get() == target.id || w.get() == source.id)
            && editable.relations_containing_node(NodeId(id)).is_empty()
            && editable
                .feature_tags(&node_ref)
                .is_none_or(|t| t.is_empty());
        if unused {
            orphans.push(id);
        }
    }

    let ((), ops) = record_edit(layer_id, editable, |rec| {
        rec.set_way_nodes(target_way, NodeId::from_raw_vec(&source.nodes))
            .map_err(refused)?;
        for (key, value) in source.tags.sorted() {
            if !target.tags.contains_key(key) {
                rec.set_tag(FeatureKind::Way, target.id, key, value)
                    .map_err(refused)?;
            }
        }
        for (relation_id, after) in relation_edits {
            rec.set_relation_members(relation_id, after)
                .map_err(refused)?;
        }
        rec.delete_feature(FeatureKind::Way, source.id)
            .map_err(refused)?;
        for id in &orphans {
            rec.delete_feature(FeatureKind::Node, *id)
                .map_err(refused)?;
        }
        Ok(())
    })?;

    let label = tr!("action.replace_geometry.done").to_string();
    Ok(ActionOutcome {
        undo: Some(UndoableAction::edit(
            layer_id,
            EditLabel::Text(label.clone()),
            ops,
        )),
        status: label,
        clear_selection: false,
        select: Some(vec![FeatureRef {
            layer_id,
            kind: FeatureKind::Way,
            id: target.id,
        }]),
        continue_way: None,
    })
}

/// Join the selected ways into one (JOSM "Combine Way"). See
/// `topology::plan_join` for the chaining, survivor and tag rules. A removed
/// way that is a relation member is folded into the survivor's membership (see
/// `relations::join_members`; roles that differ, and turn restrictions, refuse
/// the join). One undo step: the survivor's new nodes and tags, the relations'
/// new member lists, then the deletion of the rest.
fn apply_join(
    layers: &mut LayerManager,
    selection: &[FeatureRef],
    active: Option<LayerId>,
) -> Result<ActionOutcome, String> {
    let (layer_id, editable) = active_editable_mut(layers, active)?;
    if let Some(ov) = overlap_union(editable, layer_id, selection) {
        return apply_overlap_union(editable, layer_id, ov);
    }
    let ways = join_ways_in(editable, layer_id, selection);
    let plan = topology::plan_join(&ways).map_err(|e| e.message())?;
    if let Some(m) =
        osm_gpui::limits::way_over_limit(plan.nodes.len(), osm_gpui::limits::join_message)
    {
        return Err(m);
    }
    // Work out the relations' new member lists before changing anything, so
    // a refusal leaves no trace.
    let keep_way = WayId(plan.keep);
    let removed_ways: Vec<WayId> = plan.remove.iter().copied().map(WayId).collect();
    let mut relation_ids: Vec<RelationId> = removed_ways
        .iter()
        .flat_map(|&id| editable.relations_containing_way(id))
        .collect();
    relation_ids.sort_unstable();
    relation_ids.dedup();
    let mut relation_edits = Vec::new();
    for relation_id in relation_ids {
        let Some(relation) = editable.relation(relation_id) else {
            continue;
        };
        let after = osm_gpui::relations::join_members(&relation, keep_way, &removed_ways)
            .map_err(|e| e.message())?;
        if let Some(after) = after {
            relation_edits.push((relation_id, relation.members, after));
        }
    }
    let kept = ways
        .iter()
        .find(|w| w.id == plan.keep)
        .expect("the plan keeps one of the given ways");
    let way_ref = |id| FeatureRef {
        layer_id,
        kind: FeatureKind::Way,
        id,
    };

    let ((), ops) = record_edit(layer_id, editable, |rec| {
        rec.set_way_nodes(keep_way, NodeId::from_raw_vec(&plan.nodes))
            .map_err(refused)?;
        for (key, value) in plan.tags.sorted() {
            if !kept.tags.contains_key(key) {
                rec.set_tag(FeatureKind::Way, plan.keep, key, value)
                    .map_err(refused)?;
            }
        }
        for (relation_id, _, after) in relation_edits {
            rec.set_relation_members(relation_id, after)
                .map_err(refused)?;
        }
        for id in &plan.remove {
            rec.delete_feature(FeatureKind::Way, *id).map_err(refused)?;
        }
        Ok(())
    })?;

    let label = tr_count!("action.join.done", ways.len()).to_string();
    Ok(ActionOutcome {
        undo: Some(UndoableAction::edit(
            layer_id,
            EditLabel::Text(label.clone()),
            ops,
        )),
        status: label,
        clear_selection: false,
        select: Some(vec![way_ref(plan.keep)]),
        continue_way: None,
    })
}

/// One selected closed way Extract Point can pull a point out of.
struct ExtractPlan {
    way: FeatureRef,
    at: LatLon,
    split: topology::ExtractSplit,
}

/// The selected closed ways of the active layer that have tags to extract,
/// each with where the new point goes: the pole of inaccessibility, so it
/// lies inside even a concave outline.
fn extract_plans(
    editable: &dyn EditableLayer,
    layer_id: LayerId,
    selection: &[FeatureRef],
) -> Vec<ExtractPlan> {
    selected_ways_in(editable, layer_id, selection)
        .into_iter()
        .filter(|w| w.node_ids.len() >= 4 && w.node_ids.first() == w.node_ids.last())
        .filter_map(|w| {
            let way = FeatureRef {
                layer_id,
                kind: FeatureKind::Way,
                id: w.way_id.get(),
            };
            let split = topology::extract_split(&editable.feature_tags(&way)?);
            if split.moved.is_empty() {
                return None;
            }
            let projection = geometry::LocalProjection::new(w.points[0]);
            let ring: Vec<osm_gpui::polylabel::Pt> =
                w.points.iter().map(|&p| projection.project(p)).collect();
            let pole = osm_gpui::polylabel::polylabel(&[&ring], 0.05)?;
            let at = if pole.dist > 0.0 {
                projection.unproject((pole.x, pole.y))
            } else {
                geometry::mean_point(&w.points)
            };
            Some(ExtractPlan { way, at, split })
        })
        .collect()
}

/// Extract Point: for each selected closed way, a new node inside it takes
/// the tags that describe what is there (shop, name, ...) while the way
/// keeps its building and address tags. One undo step; the new points end up
/// selected.
fn apply_extract(
    layers: &mut LayerManager,
    selection: &[FeatureRef],
    active: Option<LayerId>,
) -> Result<ActionOutcome, String> {
    let (layer_id, editable) = active_editable_mut(layers, active)?;
    let plans = extract_plans(editable, layer_id, selection);
    if plans.is_empty() {
        return Err(tr!("action.extract.hint").to_string());
    }

    let (created, ops) = record_edit(layer_id, editable, |rec| {
        let mut created = Vec::new();
        for plan in &plans {
            let id = rec.add_node(plan.at);
            for (key, value) in plan
                .split
                .moved
                .sorted()
                .into_iter()
                .chain(plan.split.copied.sorted())
            {
                write_tag(rec, FeatureKind::Node, id.get(), key, Some(value.as_str()))?;
            }
            for (key, _) in plan.split.moved.sorted() {
                write_tag(rec, FeatureKind::Way, plan.way.id, key, None)?;
            }
            if plan.split.add_area {
                write_tag(rec, FeatureKind::Way, plan.way.id, "area", Some("yes"))?;
            }
            created.push(FeatureRef {
                layer_id,
                kind: FeatureKind::Node,
                id: id.get(),
            });
        }
        Ok(created)
    })?;

    let label = tr_count!("action.extract.done", created.len()).to_string();
    Ok(ActionOutcome {
        undo: Some(UndoableAction::edit(
            layer_id,
            EditLabel::Text(label.clone()),
            ops,
        )),
        status: label,
        clear_selection: true,
        select: Some(created),
        continue_way: None,
    })
}

/// Give each way but the first that uses the selected node its own copy of
/// it (iD "Disconnect", JOSM "Unglue"). With a way selected as well, only
/// that way is moved off the node. The copies are untagged, at the same
/// position, with fresh negative ids. One undo step.
fn apply_separate(
    layers: &mut LayerManager,
    selection: &[FeatureRef],
    active: Option<LayerId>,
) -> Result<ActionOutcome, String> {
    separate_node(layers, selection, active, false)
}

/// Unjoin Node from Way: the selected way gets a fresh untagged node at the same spot in place of
/// the selected node, so the other ways keep the original with its tags and relation memberships.
/// Like Disconnect with a way selected, except the node must be an inner vertex of the way (not an
/// end node of an open way) and used by another way too. One undo step: the new node, then the
/// modified way.
fn apply_unjoin(
    layers: &mut LayerManager,
    selection: &[FeatureRef],
    active: Option<LayerId>,
) -> Result<ActionOutcome, String> {
    separate_node(layers, selection, active, true)
}

/// Why Unjoin Node from Way doesn't apply to the selection (`None` when it
/// does).
fn unjoin_problem(
    editable: &dyn EditableLayer,
    layer_id: LayerId,
    selection: &[FeatureRef],
) -> Option<String> {
    let hint = || Some(tr!("action.unjoin.hint").to_string());
    let Some((node, Some(way))) = separate_target(layer_id, selection) else {
        return hint();
    };
    let Some(nodes) = editable.way_node_ids(way) else {
        return hint();
    };
    if !nodes.contains(&node) {
        return hint();
    }
    if !topology::is_unjoinable_vertex(&NodeId::to_raw_vec(&nodes), node.get()) {
        return Some(tr!("action.unjoin.error.end_node").to_string());
    }
    if !topology::can_unjoin(node.get(), &ways_using(editable, node), way.get()) {
        return Some(tr!("action.unjoin.error.not_shared").to_string());
    }
    None
}

fn separate_node(
    layers: &mut LayerManager,
    selection: &[FeatureRef],
    active: Option<LayerId>,
    unjoin: bool,
) -> Result<ActionOutcome, String> {
    let hint = || tr!("action.separate.hint").to_string();
    let (layer_id, editable) = active_editable_mut(layers, active)?;
    if unjoin {
        if let Some(problem) = unjoin_problem(editable, layer_id, selection) {
            return Err(problem);
        }
    }
    let (node, detach) = separate_target(layer_id, selection).ok_or_else(hint)?;
    let node_at = editable
        .node_lat_lon(node)
        .ok_or_else(|| tr!("action.separate.node_missing").to_string())?;
    let ways = ways_using(editable, node);

    // A turn restriction needs its `from` and `to` ways to touch the `via`
    // node. Dry-run the plan with throwaway ids, and refuse before anything
    // is created if a way it detaches is such a member.
    let mut fake = i64::MIN;
    let plan = |alloc: &mut dyn FnMut() -> i64| match (unjoin, detach) {
        (true, Some(way)) => topology::plan_unjoin(node.get(), &ways, way.get(), alloc),
        _ => topology::plan_separate(node.get(), &ways, detach.map(WayId::get), alloc),
    };
    let dry = plan(&mut || {
        fake += 1;
        fake
    })
    .ok_or_else(hint)?;
    for relation_id in editable.relations_containing_node(node) {
        let Some(relation) = editable.relation(relation_id) else {
            continue;
        };
        if !osm_gpui::relations::is_restriction(&relation)
            || !relation.members.iter().any(|m| {
                m.member_type == MemberType::Node && m.reference == node.get() && m.role == "via"
            })
        {
            continue;
        }
        for edit in &dry {
            let detached = !edit.after.contains(&node.get());
            let is_end = relation.members.iter().any(|m| {
                m.member_type == MemberType::Way
                    && m.reference == edit.way_id
                    && (m.role == "from" || m.role == "to")
            });
            if detached && is_end {
                return Err(tr!(
                    "action.separate.error.restriction",
                    way = edit.way_id,
                    relation = relation_id
                )
                .to_string());
            }
        }
    }

    let (created, ops) = record_edit(layer_id, editable, |rec| {
        let mut created = Vec::new();
        let edits = plan(&mut || {
            let id = rec.add_node(node_at);
            created.push(id);
            id.get()
        })
        .ok_or_else(hint)?;
        for edit in edits {
            rec.set_way_nodes(WayId(edit.way_id), NodeId::from_raw_vec(&edit.after))
                .map_err(refused)?;
        }
        Ok(created)
    })?;

    let label = if unjoin {
        tr!("action.unjoin.done").to_string()
    } else {
        tr_count!("action.separate.done", created.len() + 1).to_string()
    };
    Ok(ActionOutcome {
        undo: Some(UndoableAction::edit(
            layer_id,
            EditLabel::Text(label.clone()),
            ops,
        )),
        status: label,
        clear_selection: false,
        select: None,
        continue_way: None,
    })
}

/// The tags of the one selected feature, if the selection is exactly one
/// feature of the active layer and it has tags.
fn copy_source(
    editable: &dyn EditableLayer,
    layer_id: LayerId,
    selection: &[FeatureRef],
) -> Option<Tags> {
    let [feature] = selection else {
        return None;
    };
    if feature.layer_id != layer_id {
        return None;
    }
    editable
        .feature_tags(feature)
        .filter(|tags| !tags.is_empty())
}

/// The distinct selected features that live in the active layer.
fn paste_targets(layer_id: LayerId, selection: &[FeatureRef]) -> Vec<FeatureRef> {
    let mut targets: Vec<FeatureRef> = Vec::new();
    for f in selection.iter().filter(|f| f.layer_id == layer_id) {
        if !targets.contains(f) {
            targets.push(*f);
        }
    }
    targets
}

/// Remember the tags of the one selected feature on the tag clipboard.
fn apply_copy_tags(
    layers: &mut LayerManager,
    selection: &[FeatureRef],
    active: Option<LayerId>,
    clipboards: &mut Clipboards,
) -> Result<ActionOutcome, String> {
    let (layer_id, editable) = active_editable_mut(layers, active)?;
    let tags = copy_source(editable, layer_id, selection)
        .ok_or_else(|| tr!("action.copy_tags.hint").to_string())?;
    let status = tr!(
        "action.copy_tags.done",
        tags = tr_count!("action.tag_count", tags.len())
    )
    .to_string();
    clipboards.set_tags(tags);
    Ok(ActionOutcome {
        undo: None,
        status,
        clear_selection: false,
        select: None,
        continue_way: None,
    })
}

/// Apply the tag clipboard to every selected feature of the active layer:
/// the copied keys overwrite existing values, other tags stay. One undo step
/// covers every change.
fn apply_paste_tags(
    layers: &mut LayerManager,
    selection: &[FeatureRef],
    active: Option<LayerId>,
    clipboards: &mut Clipboards,
) -> Result<ActionOutcome, String> {
    let clipboard = clipboards.tags.clone();
    if clipboard.is_empty() {
        return Err(tr!("action.paste_tags.hint").to_string());
    }
    let (layer_id, editable) = active_editable_mut(layers, active)?;
    let targets = paste_targets(layer_id, selection);
    if targets.is_empty() {
        return Err(tr!("action.paste_tags.hint").to_string());
    }

    let (changed_features, ops) = record_edit(layer_id, editable, |rec| {
        let mut changed_features = 0usize;
        for feature in &targets {
            let Some(existing) = rec.layer().feature_tags(feature) else {
                continue;
            };
            let before = rec.mark();
            for (key, value) in clipboard.sorted() {
                if existing.get(key) == Some(value.as_str()) {
                    continue;
                }
                rec.set_tag(feature.kind, feature.id, key, value)
                    .map_err(refused)?;
            }
            changed_features += usize::from(rec.mark() > before);
        }
        Ok(changed_features)
    })?;
    if ops.is_empty() {
        return Err(tr!("action.paste_tags.none").to_string());
    }
    let status = tr!(
        "action.paste_tags.done",
        tags = tr_count!("action.tag_count", clipboard.len()),
        features = tr_count!("action.feature_count", changed_features)
    )
    .to_string();
    Ok(ActionOutcome {
        undo: Some(UndoableAction::edit(
            layer_id,
            EditLabel::ChangedTags(ops.len()),
            ops,
        )),
        status,
        clear_selection: false,
        select: None,
        continue_way: None,
    })
}

/// What Split Way would do for the selection: one or more nodes of the active
/// layer, plus optionally one way to restrict it to. Empty unless the
/// selection has that shape and something can be split.
fn split_plans(
    editable: &dyn EditableLayer,
    layer_id: LayerId,
    selection: &[FeatureRef],
) -> Vec<topology::SplitPlan> {
    let in_layer = |kind| {
        let mut ids: Vec<i64> = Vec::new();
        for f in selection
            .iter()
            .filter(|f| f.layer_id == layer_id && f.kind == kind)
        {
            if !ids.contains(&f.id) {
                ids.push(f.id);
            }
        }
        ids
    };
    let nodes = in_layer(FeatureKind::Node);
    let selected_ways = in_layer(FeatureKind::Way);
    if nodes.is_empty() || selected_ways.len() > 1 {
        return Vec::new();
    }
    let mut ways: Vec<(i64, Vec<i64>)> = Vec::new();
    for &node in &nodes {
        for way in ways_using(editable, NodeId(node)) {
            if !ways.iter().any(|(id, _)| *id == way.0) {
                ways.push(way);
            }
        }
    }
    topology::plan_split(&nodes, selected_ways.first().copied(), &ways)
}

/// Work out every relation's new member list for splitting `plans`, before
/// anything changes, so a refusal leaves no trace. The new ways don't exist
/// yet; each stands in under a placeholder id that is swapped for the real
/// one afterwards. Returns the changed relations (only those holding a split
/// way) and, per plan, the id each of its ways stands under (the original,
/// then a placeholder per new way, in the order the cuts create them).
pub(crate) fn split_relations(
    editable: &dyn EditableLayer,
    plans: &[topology::SplitPlan],
) -> Result<(Vec<osm_gpui::osm::OsmRelation>, Vec<Vec<WayId>>), String> {
    let mut relations: Vec<osm_gpui::osm::OsmRelation> = Vec::new();
    let mut way_nodes: HashMap<WayId, Vec<NodeId>> = HashMap::new();
    let mut placeholders: Vec<WayId> = Vec::new();
    let mut ids_by_plan: Vec<Vec<WayId>> = Vec::new();
    for plan in plans.iter() {
        let cuts = plan.cuts();
        let mut ids = vec![WayId(plan.way_id)];
        for _ in &cuts {
            let id = WayId(i64::MIN + placeholders.len() as i64);
            placeholders.push(id);
            ids.push(id);
        }
        // A part cut off more than once is several steps of one split: each
        // is worked out as if the user had split at one node at a time.
        for (i, cut) in cuts.iter().enumerate() {
            let (before, keep, new) = (
                NodeId::from_raw_vec(&cut.before),
                NodeId::from_raw_vec(&cut.keep),
                NodeId::from_raw_vec(&cut.new),
            );
            let step = osm_gpui::relations::SplitStep {
                way_id: ids[cut.holder],
                new_id: ids[i + 1],
                before: &before,
                keep: &keep,
                new: &new,
            };
            for relation_id in editable.relations_containing_way(WayId(plan.way_id)) {
                let at = match relations.iter().position(|r| r.id == relation_id) {
                    Some(at) => at,
                    None => {
                        let Some(relation) = editable.relation(relation_id) else {
                            continue;
                        };
                        relations.push(relation);
                        relations.len() - 1
                    }
                };
                let lookup = |id: WayId| {
                    way_nodes
                        .get(&id)
                        .cloned()
                        .or_else(|| editable.way_node_ids(id))
                };
                let members = osm_gpui::relations::split_members(&relations[at], &step, &lookup)
                    .map_err(|e| e.message())?;
                if let Some(members) = members {
                    relations[at].members = members;
                }
            }
            way_nodes.insert(step.way_id, keep.clone());
            way_nodes.insert(step.new_id, new.clone());
        }
        ids_by_plan.push(ids);
    }
    Ok((relations, ids_by_plan))
}

/// Split the ways at the selected node(s): the original keeps its id and the
/// longest part, every other part is a new way with a copy of the tags, and
/// neighbouring parts share the split node. A closed way with one node is only
/// rewritten to start there. Relations that hold the way keep working: see
/// `relations::split_members` for where the new way goes (and the turn
/// restriction exception, which can refuse the split). One undo step: per way,
/// the new way's creation, then the original's new nodes, and finally the
/// relations' new member lists.
fn apply_split(
    layers: &mut LayerManager,
    selection: &[FeatureRef],
    active: Option<LayerId>,
) -> Result<ActionOutcome, String> {
    let (layer_id, editable) = active_editable_mut(layers, active)?;
    let plans = split_plans(editable, layer_id, selection);
    if plans.is_empty() {
        return Err(tr!("action.split.hint").to_string());
    }
    let (relations, ids_by_plan) = split_relations(editable, &plans)?;

    // The new halves are added to the relations the way is in; refuse if that
    // would push one past the server's member maximum (nothing is changed yet).
    check_relations_fit(editable, &relations)?;

    let (_, ops) = record_edit(layer_id, editable, |rec| {
        record_split(rec, layer_id, &plans, &ids_by_plan, relations)
    })?;

    let label = tr_count!("action.split.done", plans.len()).to_string();
    Ok(ActionOutcome {
        undo: Some(UndoableAction::edit(
            layer_id,
            EditLabel::Text(label.clone()),
            ops,
        )),
        status: label,
        clear_selection: false,
        select: None,
        continue_way: None,
    })
}

/// Carry out split `plans` in `rec`: `ids_by_plan` and `relations` come from
/// [`split_relations`]. Returns, per plan, the real ids of all its ways (the
/// original first).
pub(crate) fn record_split(
    rec: &mut Recording<'_>,
    layer_id: LayerId,
    plans: &[topology::SplitPlan],
    ids_by_plan: &[Vec<WayId>],
    relations: Vec<osm_gpui::osm::OsmRelation>,
) -> Result<Vec<Vec<WayId>>, String> {
    let mut new_ids = Vec::new();
    let mut real_by_plan = Vec::new();
    for (plan, ids) in plans.iter().zip(ids_by_plan) {
        let way_ref = FeatureRef {
            layer_id,
            kind: FeatureKind::Way,
            id: plan.way_id,
        };
        let tags = rec.layer().feature_tags(&way_ref).unwrap_or_default();
        // Where every way of this plan ends up, replaying its cuts.
        let mut finals = vec![plan.before.clone()];
        for cut in plan.cuts() {
            finals[cut.holder] = cut.keep;
            finals.push(cut.new);
        }
        let mut real = vec![WayId(plan.way_id)];
        for (k, nodes) in finals.iter().enumerate().skip(1) {
            let new_id = rec.add_way(NodeId::from_raw_vec(nodes), tags.clone());
            new_ids.push((ids[k], new_id));
            real.push(new_id);
        }
        real_by_plan.push(real);
        if plan.cuts().is_empty() {
            // A closed way only turned to start at the node.
            finals[0] = plan.keep().to_vec();
        }
        rec.set_way_nodes(
            WayId(plan.way_id),
            NodeId::from_raw_vec(&finals.swap_remove(0)),
        )
        .map_err(refused)?;
    }
    retarget_relations(rec, relations, &new_ids)?;
    Ok(real_by_plan)
}

/// Which part of a way split at a point stays in the original way (and so
/// keeps its id, version and history).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeepHistory {
    /// The part from the way's first node to the split point.
    First,
    /// The part from the split point to the way's last node.
    Second,
}

/// Split the open way `way` at `at`, a point on its segment starting at node
/// index `segment`: a new node goes there and the way is cut at it. The
/// original way keeps the id and history, and the part named by `keep`; the
/// other part is a new way with a copy of the tags. Relations are handled as
/// for Split Way. One undo step, nothing changed on refusal. Returns the
/// recorded ops and the status message.
pub(crate) fn split_way_at(
    editable: &mut dyn EditableLayer,
    layer_id: LayerId,
    way: WayId,
    segment: usize,
    at: LatLon,
    keep: KeepHistory,
) -> Result<(Vec<EditOp>, String), String> {
    let hint = || tr!("action.split_here.hint").to_string();
    let ((), ops) = record_edit(layer_id, editable, |rec| {
        let nodes = rec.layer().way_node_ids(way).ok_or_else(hint)?;
        let closed = nodes.len() >= 4 && nodes.first() == nodes.last();
        if closed || segment + 1 >= nodes.len() {
            return Err(hint());
        }
        let new_node = rec
            .insert_node_into_way(way, segment + 1, at)
            .map_err(refused)?;
        let nodes = rec.layer().way_node_ids(way).ok_or_else(hint)?;
        let mut plans = topology::plan_split(
            &[new_node.get()],
            Some(way.get()),
            &[(way.get(), NodeId::to_raw_vec(&nodes))],
        );
        let mut plan = plans
            .pop()
            .filter(|p| p.parts.len() == 2)
            .ok_or_else(hint)?;
        plan.keeper = match keep {
            KeepHistory::First => 0,
            KeepHistory::Second => 1,
        };
        let plans = [plan];
        let (relations, ids) = split_relations(rec.layer(), &plans)?;
        check_relations_fit(rec.layer(), &relations)?;
        record_split(rec, layer_id, &plans, &ids, relations)?;
        Ok(())
    })?;
    Ok((ops, tr_count!("action.split.done", 1).to_string()))
}

/// Refuse if giving `relations` their new member lists would push one that
/// grows past the server's member maximum.
fn check_relations_fit(
    editable: &dyn EditableLayer,
    relations: &[osm_gpui::osm::OsmRelation],
) -> Result<(), String> {
    for relation in relations {
        let grew = editable
            .relation(relation.id)
            .is_some_and(|r| relation.members.len() > r.members.len());
        if grew {
            if let Some(m) = osm_gpui::limits::relation_over_limit(
                relation.members.len(),
                osm_gpui::limits::relation_add_message,
            ) {
                return Err(m);
            }
        }
    }
    Ok(())
}

/// Give each of `relations` its planned member list, with the placeholder ids
/// in `new_ids` (placeholder, real id) swapped for the real ones; relations
/// whose list ends up unchanged are left alone.
fn retarget_relations(
    rec: &mut Recording<'_>,
    relations: Vec<osm_gpui::osm::OsmRelation>,
    new_ids: &[(WayId, WayId)],
) -> Result<(), String> {
    for relation in relations {
        let Some(before) = rec.layer().relation(relation.id).map(|r| r.members) else {
            continue;
        };
        let mut after = relation.members;
        for member in &mut after {
            if let Some(&(_, real)) = new_ids.iter().find(|(p, _)| p.get() == member.reference) {
                member.reference = real.get();
            }
        }
        if after != before {
            rec.set_relation_members(relation.id, after)
                .map_err(refused)?;
        }
    }
    Ok(())
}

/// The selection read as "delete this segment": two nodes of the active layer
/// and optionally one way. There is no segment selection in the UI, so a
/// segment is two selected nodes that are next to each other in a way; when
/// several ways run along the same two nodes, select the way too.
struct SegmentTarget {
    /// The ways in which the nodes are adjacent, with what deleting the
    /// segment there would leave.
    ways: Vec<(
        i64,
        Result<topology::SegmentDeletion, topology::SegmentError>,
    )>,
}

fn segment_target(
    editable: &dyn EditableLayer,
    layer_id: LayerId,
    selection: &[FeatureRef],
) -> Option<SegmentTarget> {
    let mut nodes: Vec<i64> = Vec::new();
    let mut named: Vec<i64> = Vec::new();
    for f in selection.iter().filter(|f| f.layer_id == layer_id) {
        let list = match f.kind {
            FeatureKind::Node => &mut nodes,
            FeatureKind::Way => &mut named,
            FeatureKind::Relation => return None,
        };
        if !list.contains(&f.id) {
            list.push(f.id);
        }
    }
    let ([a, b], true) = (nodes.as_slice(), named.len() <= 1) else {
        return None;
    };
    let ways: Vec<_> = ways_using(editable, NodeId(*a))
        .into_iter()
        .filter(|(id, _)| named.is_empty() || named.contains(id))
        .filter_map(
            |(id, list)| match topology::plan_delete_segment(id, &list, *a, *b) {
                Err(topology::SegmentError::NotAdjacent) => None,
                result => Some((id, result)),
            },
        )
        .collect();
    (!ways.is_empty()).then_some(SegmentTarget { ways })
}

/// The way and what is left of it if the selection is a segment that can be
/// deleted, otherwise the reason it can't (the status-bar text).
fn segment_plan(
    editable: &dyn EditableLayer,
    layer_id: LayerId,
    selection: &[FeatureRef],
) -> Result<(i64, topology::SegmentDeletion), String> {
    let target = segment_target(editable, layer_id, selection)
        .ok_or_else(|| tr!("action.delete_segment.hint").to_string())?;
    let [(way_id, result)] = target.ways.as_slice() else {
        return Err(tr!("action.delete_segment.error.several_ways").to_string());
    };
    match result {
        Ok(d) => Ok((*way_id, d.clone())),
        Err(topology::SegmentError::Ambiguous) => {
            Err(tr!("action.delete_segment.error.twice").to_string())
        }
        Err(topology::SegmentError::WholeWay) => {
            Err(tr!("action.delete_segment.error.whole_way").to_string())
        }
        Err(topology::SegmentError::NotAdjacent) => {
            Err(tr!("action.delete_segment.hint").to_string())
        }
    }
}

/// Delete Way Segment: cut the way at the segment between the two selected nodes and throw the
/// segment away. An open way splits in two (the original keeps the longer part and its id); a
/// segment at an end just shortens it; a closed way is opened there. Relations follow
/// `relations::split_members` as for Split Way, minus the discarded piece. A segment node no
/// remaining piece uses is deleted if untagged and in no other way or relation. Refused when the
/// nodes are not adjacent in exactly one way, the way runs along the segment twice, nothing else
/// would be left, a relation would exceed the member limit, or a turn restriction would lose its
/// way. One undo step: new way, the original's nodes, relation members, deleted nodes.
fn apply_delete_segment(
    layers: &mut LayerManager,
    selection: &[FeatureRef],
    active: Option<LayerId>,
) -> Result<ActionOutcome, String> {
    let (layer_id, editable) = active_editable_mut(layers, active)?;
    let (way_id, deletion) = segment_plan(editable, layer_id, selection)?;
    let restriction_error = |relation: i64, way: i64| {
        tr!(
            "action.delete_segment.error.restriction",
            way = way,
            relation = relation
        )
        .to_string()
    };
    let is_end_role = |m: &osm_gpui::osm::OsmMember, way: i64| {
        m.member_type == MemberType::Way
            && m.reference == way
            && matches!(m.role.as_str(), "from" | "to")
    };

    // Relations: as for a split, then without the piece that is thrown away.
    let split = deletion.as_split();
    let (mut relations, ids) = match &split {
        Some(plan) => {
            let (relations, mut ids) = split_relations(editable, std::slice::from_ref(plan))?;
            (relations, ids.remove(0))
        }
        None => (Vec::new(), vec![WayId(way_id)]),
    };
    let middle_idx = split.as_ref().map(|p| if p.keeper == 0 { 1 } else { 2 });
    if let Some(middle_idx) = middle_idx {
        let middle = ids[middle_idx];
        for relation in &mut relations {
            if osm_gpui::relations::is_restriction(relation)
                && relation
                    .members
                    .iter()
                    .any(|m| is_end_role(m, middle.get()))
            {
                return Err(restriction_error(relation.id.get(), way_id));
            }
            relation
                .members
                .retain(|m| !(m.member_type == MemberType::Way && m.reference == middle.get()));
        }
    } else {
        // Only shortened or opened: a restriction needs its via node to stay
        // on the from / to way.
        let kept = &deletion.pieces[0];
        for relation_id in editable.relations_containing_way(WayId(way_id)) {
            let Some(relation) = editable.relation(relation_id) else {
                continue;
            };
            if !osm_gpui::relations::is_restriction(&relation)
                || !relation.members.iter().any(|m| is_end_role(m, way_id))
            {
                continue;
            }
            let lost_via = relation.members.iter().any(|m| {
                m.member_type == MemberType::Node
                    && m.role == "via"
                    && deletion.before.contains(&m.reference)
                    && !kept.contains(&m.reference)
            });
            if lost_via {
                return Err(restriction_error(relation_id.get(), way_id));
            }
        }
    }
    for relation in &relations {
        let grew = editable
            .relation(relation.id)
            .is_some_and(|r| relation.members.len() > r.members.len());
        if grew {
            if let Some(m) = osm_gpui::limits::relation_over_limit(
                relation.members.len(),
                osm_gpui::limits::relation_add_message,
            ) {
                return Err(m);
            }
        }
    }

    let way_ref = FeatureRef {
        layer_id,
        kind: FeatureKind::Way,
        id: way_id,
    };
    let tags = editable.feature_tags(&way_ref).unwrap_or_default();
    let ((), ops) = record_edit(layer_id, editable, |rec| {
        let mut new_ids: Vec<(WayId, WayId)> = Vec::new();
        let kept = match &split {
            Some(plan) => {
                // Where every way of the split ends up; the middle one is not made.
                let mut finals = vec![plan.before.clone()];
                for cut in plan.cuts() {
                    finals[cut.holder] = cut.keep;
                    finals.push(cut.new);
                }
                for (k, nodes) in finals.iter().enumerate().skip(1) {
                    if Some(k) == middle_idx {
                        continue;
                    }
                    let new_id = rec.add_way(NodeId::from_raw_vec(nodes), tags.clone());
                    new_ids.push((ids[k], new_id));
                }
                finals.swap_remove(0)
            }
            None => deletion.pieces[0].clone(),
        };
        rec.set_way_nodes(WayId(way_id), NodeId::from_raw_vec(&kept))
            .map_err(refused)?;
        retarget_relations(rec, relations, &new_ids)?;
        for node_id in NodeId::from_raw_vec(&deletion.dropped_nodes()) {
            let node = FeatureRef {
                layer_id,
                kind: FeatureKind::Node,
                id: node_id.get(),
            };
            let layer = rec.layer();
            if !layer.ways_using_node(node_id).is_empty()
                || !layer.relations_containing_node(node_id).is_empty()
                || layer
                    .feature_tags(&node)
                    .is_some_and(|tags| !tags.is_empty())
            {
                continue;
            }
            rec.delete_feature(FeatureKind::Node, node_id.get())
                .map_err(refused)?;
        }
        Ok(())
    })?;

    let label = tr!("action.delete_segment.done").to_string();
    Ok(ActionOutcome {
        undo: Some(UndoableAction::edit(
            layer_id,
            EditLabel::Text(label.clone()),
            ops,
        )),
        status: label,
        clear_selection: true,
        select: None,
        continue_way: None,
    })
}

/// The distinct nodes of the active layer that are selected, in selection
/// order, with what the merge planner needs to know about each.
fn merge_nodes_in(
    editable: &dyn EditableLayer,
    layer_id: LayerId,
    selection: &[FeatureRef],
) -> Vec<topology::MergeNode> {
    let mut nodes: Vec<topology::MergeNode> = Vec::new();
    for f in selection
        .iter()
        .filter(|f| f.layer_id == layer_id && f.kind == FeatureKind::Node)
    {
        if nodes.iter().any(|n| n.id == f.id) || editable.node_lat_lon(NodeId(f.id)).is_none() {
            continue;
        }
        nodes.push(topology::MergeNode {
            id: f.id,
            tags: editable.feature_tags(f).unwrap_or_default(),
        });
    }
    nodes
}

/// One new shared node: where way `a` and way `b` (indices into the plan's
/// ways) cross.
struct PlannedJunction {
    a: usize,
    seg_a: usize,
    t_a: f64,
    b: usize,
    seg_b: usize,
    t_b: f64,
    at: LatLon,
}

/// Whether two ways pass over or under each other on purpose: a bridge,
/// tunnel or culvert on either, or different `layer` values.
fn grade_separated(a: &Tags, b: &Tags) -> bool {
    let structure = |t: &Tags| {
        ["bridge", "tunnel", "culvert", "covered"]
            .iter()
            .any(|k| t.get(k).is_some_and(|v| v != "no"))
    };
    let layer = |t: &Tags| t.get("layer").unwrap_or("0").trim().to_string();
    structure(a) || structure(b) || layer(a) != layer(b)
}

/// Where the selected ways cross without sharing a node, or why Create
/// Junction can't run. Pairs that are bridges, tunnels or on different
/// layers are left alone, since they cross on purpose.
fn junction_plan(
    editable: &dyn EditableLayer,
    layer_id: LayerId,
    selection: &[FeatureRef],
) -> Result<(Vec<WayGeometry>, Vec<PlannedJunction>), String> {
    let ways = selected_ways_in(editable, layer_id, selection);
    if ways.len() < 2 {
        return Err(tr!("action.create_junction.hint").to_string());
    }
    let tags: Vec<Tags> = ways
        .iter()
        .map(|w| {
            editable
                .feature_tags(&FeatureRef {
                    layer_id,
                    kind: FeatureKind::Way,
                    id: w.way_id.get(),
                })
                .unwrap_or_default()
        })
        .collect();
    let mut junctions = Vec::new();
    let mut skipped = false;
    for a in 0..ways.len() {
        for b in a + 1..ways.len() {
            let crossings = osm_gpui::crossings::find_crossings(
                &NodeId::to_raw_vec(&ways[a].node_ids),
                &ways[a].points,
                &NodeId::to_raw_vec(&ways[b].node_ids),
                &ways[b].points,
            );
            if crossings.is_empty() {
                continue;
            }
            if grade_separated(&tags[a], &tags[b]) {
                skipped = true;
                continue;
            }
            junctions.extend(crossings.into_iter().map(|c| PlannedJunction {
                a,
                seg_a: c.seg_a,
                t_a: c.t_a,
                b,
                seg_b: c.seg_b,
                t_b: c.t_b,
                at: c.at,
            }));
        }
    }
    if junctions.is_empty() {
        let key = if skipped {
            "action.create_junction.error.grade_separated"
        } else {
            "action.create_junction.error.none"
        };
        return Err(tr!(key).to_string());
    }
    Ok((ways, junctions))
}

/// Create Junction: every place two selected ways cross without sharing a
/// node gets a new node, spliced into both ways. One undo step.
fn apply_create_junction(
    layers: &mut LayerManager,
    selection: &[FeatureRef],
    active: Option<LayerId>,
) -> Result<ActionOutcome, String> {
    let (layer_id, editable) = active_editable_mut(layers, active)?;
    let (ways, junctions) = junction_plan(editable, layer_id, selection)?;

    // Refuse before changing anything if a way would outgrow the server limit.
    for (i, way) in ways.iter().enumerate() {
        let added = junctions.iter().filter(|j| j.a == i || j.b == i).count();
        if let Some(message) = osm_gpui::limits::way_over_limit(
            way.node_ids.len() + added,
            osm_gpui::limits::way_full_message,
        ) {
            if added > 0 {
                return Err(message);
            }
        }
    }

    let ((), ops) = record_edit(layer_id, editable, |rec| {
        let mut inserts: Vec<Vec<(usize, f64, i64)>> = vec![Vec::new(); ways.len()];
        for j in &junctions {
            let id = rec.add_node(j.at).get();
            inserts[j.a].push((j.seg_a, j.t_a, id));
            inserts[j.b].push((j.seg_b, j.t_b, id));
        }
        for (way, inserts) in ways.iter().zip(inserts) {
            if inserts.is_empty() {
                continue;
            }
            let nodes =
                osm_gpui::crossings::insert_along(&NodeId::to_raw_vec(&way.node_ids), inserts);
            rec.set_way_nodes(way.way_id, NodeId::from_raw_vec(&nodes))
                .map_err(refused)?;
        }
        Ok(())
    })?;

    let label = tr_count!("action.create_junction.done", junctions.len()).to_string();
    Ok(ActionOutcome {
        undo: Some(UndoableAction::edit(
            layer_id,
            EditLabel::Text(label.clone()),
            ops,
        )),
        status: label,
        clear_selection: false,
        select: None,
        continue_way: None,
    })
}

/// Merge the selected nodes into one (JOSM "Merge Nodes"). See
/// `topology::plan_merge_nodes` for the survivor, tag, way-rewrite and refusal
/// rules. Relations that have a removed node as a member get the survivor
/// instead (see `relations::merge_node_members`). One undo step: the
/// survivor's added tags, the rewritten ways, the relations' new member lists,
/// then the deletion of the other nodes.
pub(crate) fn apply_merge(
    layers: &mut LayerManager,
    selection: &[FeatureRef],
    active: Option<LayerId>,
) -> Result<ActionOutcome, String> {
    let (layer_id, editable) = active_editable_mut(layers, active)?;
    let nodes = merge_nodes_in(editable, layer_id, selection);
    let mut ways: Vec<(i64, Vec<i64>)> = Vec::new();
    for node in &nodes {
        for way in ways_using(editable, NodeId(node.id)) {
            if !ways.iter().any(|(id, _)| *id == way.0) {
                ways.push(way);
            }
        }
    }
    let plan = topology::plan_merge_nodes(&nodes, &ways).map_err(|e| e.message())?;
    let node_ref = |id| FeatureRef {
        layer_id,
        kind: FeatureKind::Node,
        id,
    };

    // The nodes go last, and the layer refuses to delete one a way still
    // uses: check now that the way edits free them all, so a refusal cannot
    // come after the ways were rewritten.
    let way_lists: Vec<(i64, &[i64])> = ways
        .iter()
        .map(|(id, list)| {
            let edited = plan.way_edits.iter().find(|e| e.way_id == *id);
            (*id, edited.map_or(list.as_slice(), |e| e.after.as_slice()))
        })
        .collect();
    if let Some(node) = node_left_in_a_way(&plan.remove, &way_lists) {
        return Err(refused(EditError::NodeInWay(NodeId(node))));
    }

    let kept = nodes
        .iter()
        .find(|n| n.id == plan.keep)
        .expect("the plan keeps one of the given nodes");
    let keep_node = NodeId(plan.keep);
    let removed_nodes = NodeId::from_raw_vec(&plan.remove);
    let ((), ops) = record_edit(layer_id, editable, |rec| {
        for (key, value) in plan.tags.sorted() {
            if !kept.tags.contains_key(key) {
                rec.set_tag(FeatureKind::Node, plan.keep, key, value)
                    .map_err(refused)?;
            }
        }
        for edit in &plan.way_edits {
            rec.set_way_nodes(WayId(edit.way_id), NodeId::from_raw_vec(&edit.after))
                .map_err(refused)?;
        }
        let mut relation_ids: Vec<RelationId> = removed_nodes
            .iter()
            .flat_map(|&id| rec.layer().relations_containing_node(id))
            .collect();
        relation_ids.sort_unstable();
        relation_ids.dedup();
        for relation_id in relation_ids {
            let Some(relation) = rec.layer().relation(relation_id) else {
                continue;
            };
            if let Some(after) = osm_gpui::relations::merge_node_members(
                &relation.members,
                &removed_nodes,
                keep_node,
            ) {
                rec.set_relation_members(relation_id, after)
                    .map_err(refused)?;
            }
        }
        for id in &plan.remove {
            rec.delete_feature(FeatureKind::Node, *id)
                .map_err(refused)?;
        }
        Ok(())
    })?;

    let label = tr_count!("action.merge.done", nodes.len()).to_string();
    Ok(ActionOutcome {
        undo: Some(UndoableAction::edit(
            layer_id,
            EditLabel::Text(label.clone()),
            ops,
        )),
        status: label,
        clear_selection: false,
        select: Some(vec![node_ref(plan.keep)]),
        continue_way: None,
    })
}

/// The first of `remove` that one of the way node lists `ways` still holds.
fn node_left_in_a_way(remove: &[i64], ways: &[(i64, &[i64])]) -> Option<i64> {
    remove
        .iter()
        .copied()
        .find(|id| ways.iter().any(|(_, list)| list.contains(id)))
}

/// The node and the way to join: exactly one node and one way of the active
/// layer selected, both present and the way having a segment. (A way that
/// already contains the node is refused with its own message when run.)
fn join_node_way_target(
    editable: &dyn EditableLayer,
    layer_id: LayerId,
    selection: &[FeatureRef],
) -> Option<(NodeId, WayId)> {
    let (node, way) = separate_target(layer_id, selection)?;
    let way = way?;
    editable.node_lat_lon(node)?;
    let nodes = editable.way_node_ids(way)?;
    (nodes.len() >= 2).then_some((node, way))
}

/// Insert `node` into `way` as a new vertex, moving it onto the way's line.
/// `segment` picks the segment starting at that index; `None` takes the nearest. `drop_at` is the
/// drop point during a drag, where the layer still holds the old position: the node goes to the
/// nearest point of the segment to it, and the undo move starts from the stored position. Used by
/// Join Node to Way and by snapping on a drag.
///
/// Checks the way-size limit and that the node is not already in the way, and
/// changes nothing on refusal. Returns the recorded ops (a move, then the way's
/// new node list); relation memberships are not touched, so a node that is a
/// relation member stays one and relations on the way are unchanged.
pub(crate) fn join_node_into_way(
    editable: &mut dyn EditableLayer,
    layer_id: LayerId,
    node: NodeId,
    way: WayId,
    segment: Option<usize>,
    drop_at: Option<LatLon>,
) -> Result<Vec<EditOp>, String> {
    use osm_gpui::snap::{plan_join_at_segment, plan_join_nearest, JoinError};
    let stored = editable
        .node_lat_lon(node)
        .ok_or_else(|| tr!("action.join_node_way.hint").to_string())?;
    let position = drop_at.unwrap_or(stored);
    let before = editable
        .way_node_ids(way)
        .ok_or_else(|| tr!("action.join_node_way.hint").to_string())?;
    // With a chosen segment only its two end nodes are looked at, so nodes
    // that are not loaded (a partial download) elsewhere in the way do not
    // matter and get a placeholder. Choosing the nearest segment needs them all.
    let points: Vec<LatLon> = before
        .iter()
        .map(|&id| {
            let found = editable.node_lat_lon(id);
            if segment.is_some() {
                Some(found.unwrap_or(position))
            } else {
                found
            }
        })
        .collect::<Option<_>>()
        .ok_or_else(|| tr!("action.join_node_way.hint").to_string())?;
    let plan = match segment {
        Some(i) => plan_join_at_segment(
            node.get(),
            position,
            &NodeId::to_raw_vec(&before),
            &points,
            i,
        ),
        None => plan_join_nearest(node.get(), position, &NodeId::to_raw_vec(&before), &points),
    }
    .map_err(|e| match e {
        JoinError::AlreadyInWay => tr!("action.join_node_way.error.in_way").to_string(),
        JoinError::NoSegment | JoinError::BadSegment => {
            tr!("action.join_node_way.hint").to_string()
        }
    })?;
    if let Some(message) =
        osm_gpui::limits::way_over_limit(before.len() + 1, osm_gpui::limits::way_full_message)
    {
        return Err(message);
    }
    let mut after = before;
    after.insert(plan.index, node);
    let ((), ops) = record_edit(layer_id, editable, |rec| {
        if plan.point != stored {
            rec.commit_node_moves(&[(node, plan.point)])
                .map_err(refused)?;
        }
        rec.set_way_nodes(way, after).map_err(refused)
    })?;
    Ok(ops)
}

/// Join Node to Way (JOSM "Join Node to Way"): put the selected node onto
/// the nearest point of the selected way and make it a vertex of that way.
/// Deliberate, so unlike snapping it ignores tag compatibility. One undo step.
fn apply_join_node_way(
    layers: &mut LayerManager,
    selection: &[FeatureRef],
    active: Option<LayerId>,
) -> Result<ActionOutcome, String> {
    let (layer_id, editable) = active_editable_mut(layers, active)?;
    let (node, way) = join_node_way_target(editable, layer_id, selection)
        .ok_or_else(|| tr!("action.join_node_way.hint").to_string())?;
    let ops = join_node_into_way(editable, layer_id, node, way, None, None)?;
    let label = tr!("action.join_node_way.done").to_string();
    Ok(ActionOutcome {
        undo: Some(UndoableAction::edit(
            layer_id,
            EditLabel::Text(label.clone()),
            ops,
        )),
        status: label,
        clear_selection: false,
        select: None,
        continue_way: None,
    })
}

/// Continue drawing the selected open way (iD "Continue this line"): from
/// its last node, or from the selected end node. Changes no data itself; it
/// puts Add mode into the state of having just placed that end node, so each
/// following click is its own undo step and Enter / Esc finish as usual.
fn apply_extend(
    layers: &mut LayerManager,
    selection: &[FeatureRef],
    active: Option<LayerId>,
) -> Result<ActionOutcome, String> {
    let (layer_id, editable) = active_editable_mut(layers, active)?;
    let from = extend_target(editable, layer_id, selection)
        .ok_or_else(|| tr!("action.extend.hint").to_string())?;
    Ok(ActionOutcome {
        undo: None,
        status: tr!("action.extend.started").to_string(),
        clear_selection: false,
        select: Some(vec![FeatureRef {
            layer_id,
            kind: FeatureKind::Way,
            id: from.way_id,
        }]),
        continue_way: Some(from),
    })
}

/// The selected nodes and ways of `layer_id` that exist in it, each once, in
/// selection order: what Add to Relation appends.
fn member_candidates(
    editable: &dyn EditableLayer,
    layer_id: LayerId,
    selection: &[FeatureRef],
) -> Vec<(MemberType, i64)> {
    let mut out: Vec<(MemberType, i64)> = Vec::new();
    for f in selection.iter().filter(|f| f.layer_id == layer_id) {
        let (member_type, exists) = match f.kind {
            FeatureKind::Node => (
                MemberType::Node,
                editable.node_lat_lon(NodeId(f.id)).is_some(),
            ),
            FeatureKind::Way => (
                MemberType::Way,
                editable.way_node_ids(WayId(f.id)).is_some(),
            ),
            FeatureKind::Relation => continue,
        };
        if exists && !out.contains(&(member_type, f.id)) {
            out.push((member_type, f.id));
        }
    }
    out
}

/// The selected nodes, ways and relations of `layer_id` that exist in it,
/// each once, in selection order: what New Relation makes the members of the
/// relation it creates.
fn relation_member_candidates(
    editable: &dyn EditableLayer,
    layer_id: LayerId,
    selection: &[FeatureRef],
) -> Vec<(MemberType, i64)> {
    let mut out = Vec::new();
    for f in selection.iter().filter(|f| f.layer_id == layer_id) {
        let (member_type, exists) = match f.kind {
            FeatureKind::Node => (
                MemberType::Node,
                editable.node_lat_lon(NodeId(f.id)).is_some(),
            ),
            FeatureKind::Way => (
                MemberType::Way,
                editable.way_node_ids(WayId(f.id)).is_some(),
            ),
            FeatureKind::Relation => (
                MemberType::Relation,
                editable.relation(RelationId(f.id)).is_some(),
            ),
        };
        if exists && !out.contains(&(member_type, f.id)) {
            out.push((member_type, f.id));
        }
    }
    out
}

/// Create a tagless relation whose members are the selected objects of the
/// active layer, in selection order with empty roles, and select it so the
/// side panel offers its tags and members. One undo step.
fn apply_new_relation(
    layers: &mut LayerManager,
    selection: &[FeatureRef],
    active: Option<LayerId>,
) -> Result<ActionOutcome, String> {
    let (layer_id, editable) = active_editable_mut(layers, active)?;
    let members: Vec<osm_gpui::osm::OsmMember> =
        relation_member_candidates(editable, layer_id, selection)
            .into_iter()
            .map(|(member_type, reference)| osm_gpui::osm::OsmMember {
                member_type,
                reference,
                role: String::new(),
            })
            .collect();
    if members.is_empty() {
        return Err(tr!("action.new_relation.hint").to_string());
    }
    if let Some(m) =
        osm_gpui::limits::relation_over_limit(members.len(), osm_gpui::limits::relation_new_message)
    {
        return Err(m);
    }
    let count = members.len();
    let (id, ops) = record_edit(layer_id, editable, |rec| {
        rec.create_relation(Tags::new(), members)
            .map_err(|_| tr!("action.no_data").to_string())
    })?;
    Ok(ActionOutcome {
        undo: Some(UndoableAction::edit(
            layer_id,
            EditLabel::CreatedRelation,
            ops,
        )),
        status: tr!(
            "action.new_relation.done",
            members = tr_count!("action.feature_count", count)
        )
        .to_string(),
        clear_selection: false,
        select: Some(vec![FeatureRef {
            layer_id,
            kind: FeatureKind::Relation,
            id: id.get(),
        }]),
        continue_way: None,
    })
}

/// Tag keys that describe what an area is. Create Multipolygon moves these
/// (and `name`) from a lone outer way to the relation; everything else, such
/// as `source`, `boundary` or `highway`, stays on the way.
const AREA_TAG_KEYS: &[&str] = &[
    "landuse",
    "natural",
    "leisure",
    "amenity",
    "building",
    "water",
    "wetland",
    "place",
    "tourism",
    "shop",
    "historic",
    "military",
    "aeroway",
    "man_made",
    "office",
    "craft",
    "healthcare",
];

/// Create a `type=multipolygon` relation from the selected ways (JOSM
/// "Create Multipolygon"). See `multipolygon_create::plan` for how rings are
/// chained and given roles. One relation holds every outer and inner ring.
/// When there is exactly one outer ring and it is a single way, that way's
/// area tags (`AREA_TAG_KEYS`, plus `name` if any of them moved) move to the
/// relation; with several outers or a ring of several ways nothing moves.
/// Relations the ways are already in are left alone. One undo step: the
/// relation's creation and the tag moves. The new relation is selected.
fn apply_create_multipolygon(
    layers: &mut LayerManager,
    selection: &[FeatureRef],
    active: Option<LayerId>,
) -> Result<ActionOutcome, String> {
    use osm_gpui::multipolygon_create::{plan, Problem, Role};
    let (layer_id, editable) = active_editable_mut(layers, active)?;
    let mut ways: Vec<(i64, Vec<i64>)> = Vec::new();
    for f in selection
        .iter()
        .filter(|f| f.layer_id == layer_id && f.kind == FeatureKind::Way)
    {
        if ways.iter().any(|(id, _)| *id == f.id) {
            continue;
        }
        if let Some(nodes) = editable.way_node_ids(WayId(f.id)) {
            ways.push((f.id, NodeId::to_raw_vec(&nodes)));
        }
    }
    // Planar coordinates: longitude scaled by the cosine of the first
    // node's latitude, which is plenty for containment and crossing tests.
    let scale = ways
        .iter()
        .find_map(|(_, nodes)| editable.node_lat_lon(NodeId(*nodes.first()?)))
        .map_or(1.0, |at| at.lat.to_radians().cos());
    let coord = |id: i64| {
        editable
            .node_lat_lon(NodeId(id))
            .map(|at| (at.lon * scale, at.lat))
    };
    let plan = plan(&ways, &coord).map_err(|p| match p {
        Problem::Nothing => tr!("action.create_multipolygon.hint").to_string(),
        Problem::DegenerateWay(id) => {
            tr!("action.create_multipolygon.degenerate", way = id).to_string()
        }
        Problem::MissingNode(id) => {
            tr!("action.create_multipolygon.missing_node", node = id).to_string()
        }
        Problem::Branching(id) => {
            tr!("action.create_multipolygon.branching", node = id).to_string()
        }
        Problem::Unclosed(id) => tr!("action.create_multipolygon.unclosed", way = id).to_string(),
        Problem::SelfTouching(id) => {
            tr!("action.create_multipolygon.self_touching", node = id).to_string()
        }
        Problem::ZeroArea => tr!("action.create_multipolygon.zero_area").to_string(),
        Problem::Crossing(a, b) => {
            tr!("action.create_multipolygon.crossing", first = a, second = b).to_string()
        }
    })?;

    let members: Vec<osm_gpui::osm::OsmMember> = plan
        .rings
        .iter()
        .flat_map(|ring| {
            ring.ways.iter().map(move |&way| osm_gpui::osm::OsmMember {
                member_type: MemberType::Way,
                reference: way,
                role: ring.role.as_str().to_string(),
            })
        })
        .collect();
    if let Some(m) =
        osm_gpui::limits::relation_over_limit(members.len(), osm_gpui::limits::relation_new_message)
    {
        return Err(m);
    }

    let outers: Vec<_> = plan
        .rings
        .iter()
        .filter(|r| r.role == Role::Outer)
        .collect();
    let mut relation_tags = Tags::from([("type", "multipolygon")]);
    let mut moved_tags: Vec<(FeatureRef, String)> = Vec::new();
    if let [outer] = outers.as_slice() {
        if let [way] = outer.ways.as_slice() {
            let feature = FeatureRef {
                layer_id,
                kind: FeatureKind::Way,
                id: *way,
            };
            let tags = editable.feature_tags(&feature).unwrap_or_default();
            if tags
                .iter()
                .any(|(k, _)| AREA_TAG_KEYS.contains(&k.as_str()))
            {
                for (k, v) in tags.sorted() {
                    if AREA_TAG_KEYS.contains(&k.as_str()) || k == "name" {
                        moved_tags.push((feature, k.clone()));
                        relation_tags.insert(k.clone(), v.clone());
                    }
                }
            }
        }
    }
    // Ways that already belong to a multipolygon: allowed, but mentioned.
    let shared = plan
        .rings
        .iter()
        .flat_map(|r| r.ways.iter())
        .filter(|&&way| {
            editable
                .relations_containing_way(WayId(way))
                .into_iter()
                .any(|r| {
                    editable
                        .relation(r)
                        .is_some_and(|r| r.tags.get("type").is_some_and(|t| t == "multipolygon"))
                })
        })
        .count();

    let count = members.len();
    let (n_outer, n_inner) = (outers.len(), plan.rings.len() - outers.len());
    let (id, ops) = record_edit(layer_id, editable, |rec| {
        let id = rec
            .create_relation(relation_tags, members)
            .map_err(|_| tr!("action.no_data").to_string())?;
        for (feature, key) in &moved_tags {
            write_tag(rec, feature.kind, feature.id, key, None)?;
        }
        Ok(id)
    })?;
    let mut status = tr!(
        "action.create_multipolygon.done",
        members = tr_count!("action.feature_count", count),
        outers = n_outer,
        inners = n_inner
    )
    .to_string();
    if shared > 0 {
        status = format!(
            "{status}. {}",
            tr!("action.create_multipolygon.shared", count = shared)
        );
    }
    let label = if moved_tags.is_empty() {
        EditLabel::CreatedRelation
    } else {
        EditLabel::Text(status.clone())
    };
    Ok(ActionOutcome {
        undo: Some(UndoableAction::edit(layer_id, label, ops)),
        status,
        clear_selection: false,
        select: Some(vec![FeatureRef {
            layer_id,
            kind: FeatureKind::Relation,
            id: id.get(),
        }]),
        continue_way: None,
    })
}

/// Append the selected nodes and ways of the active layer to relation
/// `relation_id` (the picker's choice), each with an empty role; those that
/// are already members are skipped. One undo step.
pub(crate) fn add_to_relation(
    layers: &mut LayerManager,
    selection: &[FeatureRef],
    active: Option<LayerId>,
    relation_id: RelationId,
) -> Result<ActionOutcome, String> {
    let (layer_id, editable) = active_editable_mut(layers, active)?;
    let relation = editable
        .relation(relation_id)
        .ok_or_else(|| tr!("action.add_to_relation.hint").to_string())?;
    let name = osm_gpui::relations::display_name(&relation);
    let candidates = member_candidates(editable, layer_id, selection);
    let after = osm_gpui::relations::add_members(&relation.members, &candidates)
        .ok_or_else(|| tr!("action.add_to_relation.already", relation = name).to_string())?;
    if let Some(m) =
        osm_gpui::limits::relation_over_limit(after.len(), osm_gpui::limits::relation_add_message)
    {
        return Err(m);
    }
    let added = after.len() - relation.members.len();
    let ((), ops) = record_edit(layer_id, editable, |rec| {
        rec.set_relation_members(relation_id, after)
            .map(drop)
            .map_err(|_| tr!("action.add_to_relation.hint").to_string())
    })?;
    Ok(ActionOutcome {
        undo: Some(UndoableAction::edit(
            layer_id,
            EditLabel::ChangedRelationMembers,
            ops,
        )),
        status: tr!(
            "action.add_to_relation.done",
            features = tr_count!("action.feature_count", added),
            relation = name
        )
        .to_string(),
        clear_selection: false,
        select: None,
        continue_way: None,
    })
}

/// One relation's member list before and after a feature leaves it.
type MemberEdit = (
    RelationId,
    Vec<osm_gpui::osm::OsmMember>,
    Vec<osm_gpui::osm::OsmMember>,
);

/// The relation edits that deleting a node or way needs, or the reason it
/// must be refused (it would empty a relation or break a restriction).
fn plan_member_edits(
    editable: &dyn EditableLayer,
    kind: FeatureKind,
    id: i64,
) -> Result<Vec<MemberEdit>, String> {
    let (member_type, relation_ids, what) = match kind {
        FeatureKind::Node => (
            MemberType::Node,
            editable.relations_containing_node(NodeId(id)),
            tr!("action.delete.kind.node"),
        ),
        FeatureKind::Way => (
            MemberType::Way,
            editable.relations_containing_way(WayId(id)),
            tr!("action.delete.kind.way"),
        ),
        FeatureKind::Relation => return Ok(Vec::new()),
    };
    let mut edits = Vec::new();
    for relation_id in relation_ids {
        let Some(relation) = editable.relation(relation_id) else {
            continue;
        };
        match osm_gpui::relations::delete_member(&relation, member_type, id) {
            Ok(Some(after)) => edits.push((relation_id, relation.members, after)),
            Ok(None) => {}
            Err(e) => return Err(e.message(&what, id)),
        }
    }
    Ok(edits)
}

/// The display names of the relations that deleting `selection` would take
/// members out of (so the user can be asked first). A relation that is itself
/// selected is going away anyway and isn't listed; neither are relations the
/// deletion would be refused for (the refusal says why).
pub(crate) fn relations_losing_members(
    layers: &LayerManager,
    selection: &[FeatureRef],
) -> Vec<String> {
    let mut names = Vec::new();
    for feature in selection {
        let Some(editable) = layers
            .find_layer(feature.layer_id)
            .and_then(|l| l.as_editable())
        else {
            continue;
        };
        let (member_type, relation_ids) = match feature.kind {
            FeatureKind::Node => (
                MemberType::Node,
                editable.relations_containing_node(NodeId(feature.id)),
            ),
            FeatureKind::Way => (
                MemberType::Way,
                editable.relations_containing_way(WayId(feature.id)),
            ),
            FeatureKind::Relation => continue,
        };
        for relation_id in relation_ids {
            let relation_selected = selection.iter().any(|f| {
                f.kind == FeatureKind::Relation
                    && f.layer_id == feature.layer_id
                    && f.id == relation_id.get()
            });
            if relation_selected {
                continue;
            }
            let Some(relation) = editable.relation(relation_id) else {
                continue;
            };
            if matches!(
                osm_gpui::relations::delete_member(&relation, member_type, feature.id),
                Ok(Some(_))
            ) {
                let name = osm_gpui::relations::display_name(&relation);
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
    }
    names
}

/// The display names of the relations Delete Way Segment would cut a piece
/// out of: those the way being cut belongs to. When the selection isn't a
/// segment that can be deleted this is empty, and the action explains itself.
pub(crate) fn relations_cut_by_segment_delete(
    layers: &LayerManager,
    selection: &[FeatureRef],
    active: Option<LayerId>,
) -> Vec<String> {
    let Some(layer_id) = active else {
        return Vec::new();
    };
    let Some(editable) = layers.find_layer(layer_id).and_then(|l| l.as_editable()) else {
        return Vec::new();
    };
    let Ok((way_id, _)) = segment_plan(editable, layer_id, selection) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for relation_id in editable.relations_containing_way(WayId(way_id)) {
        let Some(relation) = editable.relation(relation_id) else {
            continue;
        };
        let name = osm_gpui::relations::display_name(&relation);
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// The relations the action `id` is about to change in a way worth asking
/// the user about first: the ones a Delete removes features from, or a
/// Delete Way Segment cuts a piece out of. Empty for every other action.
pub(crate) fn relations_to_confirm(
    id: &str,
    layers: &LayerManager,
    selection: &[FeatureRef],
    active: Option<LayerId>,
) -> Vec<String> {
    match id {
        "delete" => relations_losing_members(layers, selection),
        "delete_segment" => relations_cut_by_segment_delete(layers, selection, active),
        _ => Vec::new(),
    }
}

/// Apply planned relation edits through `rec`. On a refusal the edits made so
/// far stay recorded, for the caller to roll back.
fn apply_member_edits(
    rec: &mut Recording<'_>,
    edits: Vec<MemberEdit>,
    changed_relations: &mut Vec<(LayerId, RelationId)>,
) -> Result<(), String> {
    for (relation_id, _, after) in edits {
        rec.set_relation_members(relation_id, after)
            .map_err(refused)?;
        let changed = (rec.layer_id(), relation_id);
        if !changed_relations.contains(&changed) {
            changed_relations.push(changed);
        }
    }
    Ok(())
}

/// Delete the way, then every node it used that is now an orphan: untagged,
/// in no other way and no relation, and not selected itself (a selected node
/// is handled on its own turn) nor `keep`. `Ok(false)` if the way is gone.
/// An `Err` from a refused step leaves what was done so far recorded in
/// `rec`; the caller rolls that back.
fn delete_way_and_orphans(
    rec: &mut Recording<'_>,
    way_id: WayId,
    keep: Option<NodeId>,
    selection: &[FeatureRef],
    changed_relations: &mut Vec<(LayerId, RelationId)>,
) -> Result<bool, String> {
    let Some(way_nodes) = rec.layer().way_node_ids(way_id) else {
        return Ok(false);
    };
    let layer_id = rec.layer_id();
    let edits = plan_member_edits(rec.layer(), FeatureKind::Way, way_id.get())?;
    // The layer refuses to delete a way a relation still lists.
    apply_member_edits(rec, edits, changed_relations)?;
    rec.delete_feature(FeatureKind::Way, way_id.get())
        .map_err(refused)?;
    let mut seen = Vec::new();
    for node_id in way_nodes {
        if seen.contains(&node_id) {
            continue;
        }
        seen.push(node_id);
        let node = FeatureRef {
            layer_id,
            kind: FeatureKind::Node,
            id: node_id.get(),
        };
        let layer = rec.layer();
        if Some(node_id) == keep
            || selection.contains(&node)
            || !layer.ways_using_node(node_id).is_empty()
            || !layer.relations_containing_node(node_id).is_empty()
            || layer
                .feature_tags(&node)
                .is_some_and(|tags| !tags.is_empty())
        {
            continue;
        }
        rec.delete_feature(FeatureKind::Node, node_id.get())
            .map_err(refused)?;
    }
    Ok(true)
}

/// What deleting a vertex does to one way that uses it.
enum WayFate {
    /// The way keeps going without the node.
    Shorten(Vec<NodeId>),
    /// Too few nodes would be left, so the way goes too.
    Delete,
}

/// `way_nodes` with every occurrence of `node` taken out (a closed way stays
/// closed), or `Delete` if what is left can no longer be a way.
fn way_without_node(way_nodes: &[NodeId], node: NodeId) -> WayFate {
    let closed = way_nodes.len() > 1 && way_nodes.first() == way_nodes.last();
    let mut rest: Vec<NodeId> = way_nodes.iter().copied().filter(|&n| n != node).collect();
    rest.dedup();
    if closed {
        // The ring's start and end are the same node; losing it moves both.
        if way_nodes.first() == Some(&node) {
            if let Some(&first) = rest.first() {
                rest.push(first);
            }
        }
        if rest.len() < 4 {
            return WayFate::Delete;
        }
    } else if rest.len() < 2 {
        return WayFate::Delete;
    }
    WayFate::Shorten(rest)
}

/// Delete a node. One used by ways is taken out of each of them first; a way
/// left with too few nodes is deleted (with its orphaned nodes). The plan is
/// checked before anything changes, so a refusal by the user's rules leaves
/// no trace; the layer refusing a step (a bug) leaves what was done so far
/// recorded in `rec`, for the caller to roll back.
fn delete_vertex(
    rec: &mut Recording<'_>,
    node_id: NodeId,
    selection: &[FeatureRef],
    changed_relations: &mut Vec<(LayerId, RelationId)>,
) -> Result<bool, String> {
    if rec.layer().node_lat_lon(node_id).is_none() {
        return Ok(false);
    }
    let node_edits = plan_member_edits(rec.layer(), FeatureKind::Node, node_id.get())?;
    let mut fates = Vec::new();
    let mut way_ids = rec.layer().ways_using_node(node_id);
    way_ids.sort_unstable();
    for way_id in way_ids {
        let Some(way_nodes) = rec.layer().way_node_ids(way_id) else {
            continue;
        };
        let fate = way_without_node(&way_nodes, node_id);
        if matches!(fate, WayFate::Delete) {
            plan_member_edits(rec.layer(), FeatureKind::Way, way_id.get())?;
        }
        fates.push((way_id, fate));
    }
    for (way_id, fate) in fates {
        match fate {
            WayFate::Shorten(after) => {
                rec.set_way_nodes(way_id, after).map_err(refused)?;
            }
            WayFate::Delete => {
                delete_way_and_orphans(rec, way_id, Some(node_id), selection, changed_relations)?;
            }
        }
    }
    // The layer refuses to delete a node a relation still lists.
    apply_member_edits(rec, node_edits, changed_relations)?;
    rec.delete_feature(FeatureKind::Node, node_id.get())
        .map_err(refused)?;
    Ok(true)
}

/// Delete every selected feature. A node used by ways is removed from them
/// (a way left too short is deleted); deleting a way also deletes its
/// untagged nodes nothing else uses. Refused features are skipped. A deleted
/// node or way is also removed from the relations it is a member of (see
/// `relations::delete_member`); a feature whose removal would empty a relation
/// or break a turn restriction is refused instead, with the reason in the
/// status. The deletions and membership changes are one undo step.
fn apply_delete(
    layers: &mut LayerManager,
    selection: &[FeatureRef],
    _active: Option<LayerId>,
) -> Result<ActionOutcome, String> {
    let mut recorded: Vec<(LayerId, Vec<EditOp>)> = Vec::new();
    let mut deleted = 0usize;
    let mut changed_relations: Vec<(LayerId, RelationId)> = Vec::new();
    let mut refusal: Option<String> = None;
    // Relations go first, so a node or way that is a member of a relation
    // being deleted along with it needs no membership edit.
    let mut deleted_relations = 0usize;
    let mut pending: Vec<&FeatureRef> = selection
        .iter()
        .filter(|f| f.kind == FeatureKind::Relation)
        .collect();
    // A relation that is a member of another selected relation is refused
    // until that parent is gone, so retry while anything still goes through.
    loop {
        let before = pending.len();
        pending.retain(|feature| {
            let outcome = with_recording(layers, &mut recorded, feature.layer_id, |rec| {
                match rec.delete_relation(RelationId(feature.id)) {
                    Ok(_) => None,
                    // Gone already: nothing to do. Otherwise another relation
                    // still has it as a member.
                    Err(_) => Some(rec.layer().relation(RelationId(feature.id)).is_some()),
                }
            });
            match outcome {
                None => false,
                Some(None) => {
                    deleted_relations += 1;
                    false
                }
                Some(Some(retry)) => retry,
            }
        });
        if pending.len() == before {
            break;
        }
    }
    for feature in pending {
        let Some(editable) = layers
            .find_layer(feature.layer_id)
            .and_then(|l| l.as_editable())
        else {
            continue;
        };
        let parent = editable
            .relations_containing_relation(RelationId(feature.id))
            .first()
            .and_then(|&id| editable.relation(id));
        let relation = editable.relation(RelationId(feature.id));
        if let (Some(parent), Some(relation)) = (parent, relation) {
            refusal.get_or_insert_with(|| {
                tr!(
                    "action.delete.error.relation_in_relation",
                    relation = osm_gpui::relations::display_name(&relation),
                    parent = osm_gpui::relations::display_name(&parent)
                )
                .to_string()
            });
        }
    }
    deleted += deleted_relations;
    // Ways go before nodes, so a node selected together with the ways that
    // use it is free to go by the time its turn comes.
    let ways = selection.iter().filter(|f| f.kind == FeatureKind::Way);
    let nodes = selection.iter().filter(|f| f.kind == FeatureKind::Node);
    for feature in ways.chain(nodes) {
        let relations_start = changed_relations.len();
        let result = with_recording(layers, &mut recorded, feature.layer_id, |rec| {
            let mark = rec.mark();
            let result = match feature.kind {
                FeatureKind::Way => delete_way_and_orphans(
                    rec,
                    WayId(feature.id),
                    None,
                    selection,
                    &mut changed_relations,
                ),
                FeatureKind::Node => {
                    delete_vertex(rec, NodeId(feature.id), selection, &mut changed_relations)
                }
                FeatureKind::Relation => Ok(false),
            };
            if result.is_err() {
                // Put back what this feature's deletion did before it stopped.
                for failure in rec.roll_back_to(mark) {
                    eprintln!("rolling back a half-done edit was refused: {failure}");
                }
            }
            result
        });
        match result {
            Some(Ok(true)) => deleted += 1,
            Some(Ok(false)) | None => {}
            Some(Err(message)) => {
                changed_relations.truncate(relations_start);
                refusal.get_or_insert(message);
            }
        }
    }
    if deleted == 0 {
        return Err(refusal.unwrap_or_else(|| tr!("status.nothing_to_delete").to_string()));
    }
    let mut status = if deleted == deleted_relations && changed_relations.is_empty() {
        tr_count!("status.deleted_relations", deleted).to_string()
    } else if changed_relations.is_empty() {
        tr_count!("status.deleted_features", deleted).to_string()
    } else {
        tr_count!(
            "status.deleted_features_in_relations",
            deleted,
            relations = tr_count!("action.relation_count", changed_relations.len())
        )
        .to_string()
    };
    let mut edits: Vec<UndoableAction> = recorded
        .into_iter()
        .filter(|(_, ops)| !ops.is_empty())
        .map(|(layer_id, ops)| {
            // A lone deletion is named after what it deleted.
            let label = match &ops[..] {
                [EditOp::RemoveFeature { snapshot }] => EditLabel::Deleted(snapshot.kind),
                [EditOp::RemoveRelation { .. }] => EditLabel::Deleted(FeatureKind::Relation),
                _ => EditLabel::Text(status.clone()),
            };
            UndoableAction::edit(layer_id, label, ops)
        })
        .collect();
    let undo = if edits.len() == 1 {
        edits.remove(0)
    } else {
        UndoableAction::Batch {
            label: status.clone(),
            actions: edits,
        }
    };
    if let Some(reason) = refusal {
        status = tr!("status.delete_skipped", done = status, reason = reason).to_string();
    }
    Ok(ActionOutcome {
        undo: Some(undo),
        status,
        clear_selection: true,
        select: None,
        continue_way: None,
    })
}

/// Run `edit` on a recording of layer `layer_id` that carries on from the ops
/// already recorded for it in `recorded`, and keep what it adds there. `None`
/// if the layer is gone or not editable.
fn with_recording<T>(
    layers: &mut LayerManager,
    recorded: &mut Vec<(LayerId, Vec<EditOp>)>,
    layer_id: LayerId,
    edit: impl FnOnce(&mut Recording<'_>) -> T,
) -> Option<T> {
    let editable = layers
        .find_layer_mut(layer_id)
        .and_then(|l| l.as_editable_mut())?;
    let slot = match recorded.iter().position(|(id, _)| *id == layer_id) {
        Some(slot) => slot,
        None => {
            recorded.push((layer_id, Vec::new()));
            recorded.len() - 1
        }
    };
    let mut rec = Recording::resume(layer_id, editable, std::mem::take(&mut recorded[slot].1));
    let out = edit(&mut rec);
    recorded[slot].1 = rec.into_ops();
    Some(out)
}

/// Purge: drop the selected objects from the layer's downloaded data without
/// deleting them. Nothing is uploaded for them; they are simply no longer
/// loaded.
///
/// Conservative rules, checked before anything changes (a single refusal
/// refuses the whole action, with the reason in the status):
/// - an object with a pending local edit (created here or changed) is refused;
///   the user uploads or undoes it first;
/// - a selected node that a way outside the selection still uses is refused;
/// - ways and relations named by a remaining relation are purged anyway: the
///   relation keeps the member, which is then "not downloaded" (never deleted);
/// - the nodes of a purged way go with it only when no remaining way or
///   relation uses them and they have no pending edit; otherwise they stay.
///
/// Selected objects of several layers are purged per layer. One undo step.
fn apply_purge(
    layers: &mut LayerManager,
    selection: &[FeatureRef],
    _active: Option<LayerId>,
) -> Result<ActionOutcome, String> {
    use std::collections::BTreeSet;
    let mut layer_ids: Vec<LayerId> = Vec::new();
    for f in selection {
        if !layer_ids.contains(&f.layer_id) {
            layer_ids.push(f.layer_id);
        }
    }
    // (layer, nodes, ways, relations) to purge, and how many child nodes stay.
    type Plan = (LayerId, Vec<NodeId>, Vec<WayId>, Vec<RelationId>);
    let mut plans: Vec<Plan> = Vec::new();
    let mut kept = 0usize;
    for layer_id in layer_ids {
        let Some(editable) = layers.find_layer(layer_id).and_then(|l| l.as_editable()) else {
            continue;
        };
        let ids_of = |kind| -> BTreeSet<i64> {
            selection
                .iter()
                .filter(|f| f.layer_id == layer_id && f.kind == kind)
                .map(|f| f.id)
                .collect()
        };
        let nodes: BTreeSet<NodeId> = ids_of(FeatureKind::Node).into_iter().map(NodeId).collect();
        let ways: BTreeSet<WayId> = ids_of(FeatureKind::Way).into_iter().map(WayId).collect();
        let relations: BTreeSet<RelationId> = ids_of(FeatureKind::Relation)
            .into_iter()
            .map(RelationId)
            .collect();
        let named = [
            (
                FeatureKind::Node,
                nodes.iter().map(|id| id.get()).collect::<Vec<_>>(),
            ),
            (FeatureKind::Way, ways.iter().map(|id| id.get()).collect()),
            (
                FeatureKind::Relation,
                relations.iter().map(|id| id.get()).collect(),
            ),
        ];
        for (kind, ids) in &named {
            for &id in ids.iter() {
                if editable.has_pending_edit(*kind, id) {
                    let what = match kind {
                        FeatureKind::Node => tr!("action.purge.kind.node"),
                        FeatureKind::Way => tr!("action.purge.kind.way"),
                        FeatureKind::Relation => tr!("action.purge.kind.relation"),
                    };
                    return Err(tr!(
                        "action.purge.error.modified",
                        what = what,
                        id = id.to_string()
                    )
                    .to_string());
                }
            }
        }
        for &id in &nodes {
            if let Some(way) = editable
                .ways_using_node(id)
                .into_iter()
                .find(|w| !ways.contains(w))
            {
                return Err(tr!(
                    "action.purge.error.in_way",
                    id = id.to_string(),
                    way = way.to_string()
                )
                .to_string());
            }
        }
        // Children of purged ways that nothing else needs.
        let mut all_nodes = nodes.clone();
        for &way in &ways {
            for child in editable.way_node_ids(way).unwrap_or_default() {
                if all_nodes.contains(&child) {
                    continue;
                }
                let in_other_way = editable
                    .ways_using_node(child)
                    .iter()
                    .any(|w| !ways.contains(w));
                let in_relation = editable
                    .relations_containing_node(child)
                    .iter()
                    .any(|r| !relations.contains(r));
                if in_other_way
                    || in_relation
                    || editable.has_pending_edit(FeatureKind::Node, child.get())
                {
                    kept += 1;
                } else {
                    all_nodes.insert(child);
                }
            }
        }
        plans.push((
            layer_id,
            all_nodes.into_iter().collect(),
            ways.into_iter().collect(),
            relations.into_iter().collect(),
        ));
    }
    let mut actions = Vec::new();
    let mut total = 0usize;
    for (layer_id, nodes, ways, relations) in plans {
        let Some(editable) = layers
            .find_layer_mut(layer_id)
            .and_then(|l| l.as_editable_mut())
        else {
            continue;
        };
        let mut rec = Recording::new(layer_id, editable);
        let purged = rec.purge_features(&nodes, &ways, &relations);
        if purged.is_empty() {
            continue;
        }
        total += purged.nodes.len() + purged.ways.len() + purged.relations.len();
        actions.push(UndoableAction::edit(
            layer_id,
            EditLabel::Purged,
            rec.into_ops(),
        ));
    }
    if actions.is_empty() {
        return Err(tr!("action.purge.hint").to_string());
    }
    let label = tr_count!("action.purge.done", total).to_string();
    let mut status = label.clone();
    if kept > 0 {
        status = tr!("action.purge.kept", done = status, kept = kept.to_string()).to_string();
    }
    Ok(ActionOutcome {
        undo: Some(UndoableAction::Batch { label, actions }),
        status,
        clear_selection: true,
        select: None,
        continue_way: None,
    })
}

/// The distinct nodes of the active layer that Rotate and Scale move: the selected
/// nodes plus every node of the selected ways, with their positions, in first
/// seen order.
pub(crate) fn rotatable_nodes(
    editable: &dyn EditableLayer,
    layer_id: LayerId,
    selection: &[FeatureRef],
) -> Vec<(NodeId, LatLon)> {
    let mut ids: Vec<NodeId> = Vec::new();
    for f in selection.iter().filter(|f| f.layer_id == layer_id) {
        match f.kind {
            FeatureKind::Node => ids.push(NodeId(f.id)),
            FeatureKind::Way => ids.extend(editable.way_node_ids(WayId(f.id)).unwrap_or_default()),
            _ => {}
        }
    }
    let mut seen = std::collections::HashSet::new();
    ids.into_iter()
        .filter(|id| seen.insert(*id))
        .filter_map(|id| Some((id, editable.node_lat_lon(id)?)))
        .collect()
}

/// Computes new positions for a list of nodes; see `reposition_nodes`.
type RepositionFn = fn(&[LatLon]) -> Option<Vec<LatLon>>;

/// Move the selected nodes of the active layer (at least three) by running
/// `reposition` over their positions in selection order. Nodes shared with
/// other ways move those ways too; tags and relation memberships are not
/// touched. One `MoveNodes` undo step.
fn reposition_nodes(
    layers: &mut LayerManager,
    selection: &[FeatureRef],
    active: Option<LayerId>,
    reposition: RepositionFn,
    done: fn(usize) -> SharedString,
) -> Result<ActionOutcome, String> {
    let (layer_id, editable) = active_editable_mut(layers, active)?;
    let nodes = merge_nodes_in(editable, layer_id, selection);
    if nodes.len() < 3 {
        return Err(tr!("action.align.hint").to_string());
    }
    let ids: Vec<NodeId> = nodes.iter().map(|n| NodeId(n.id)).collect();
    let before: Vec<LatLon> = ids
        .iter()
        .filter_map(|&id| editable.node_lat_lon(id))
        .collect();
    if before.len() != ids.len() {
        return Err(tr!("action.align.hint").to_string());
    }
    let after =
        reposition(&before).ok_or_else(|| tr!("action.align.error.same_place").to_string())?;
    let moves: Vec<(NodeId, LatLon)> = ids
        .iter()
        .zip(before.iter().zip(&after))
        .filter(|(_, (b, a))| b != a)
        .map(|(&id, (_, &a))| (id, a))
        .collect();
    if moves.is_empty() {
        return Err(tr!("action.align.none").to_string());
    }
    let ((), ops) = record_edit(layer_id, editable, |rec| {
        rec.commit_node_moves(&moves).map_err(refused)
    })?;
    Ok(ActionOutcome {
        undo: Some(UndoableAction::edit(
            layer_id,
            EditLabel::MovedNodes(moves.len()),
            ops,
        )),
        status: done(moves.len()).to_string(),
        clear_selection: false,
        select: None,
        continue_way: None,
    })
}

/// Align Nodes in Line: see `osm_gpui::align::align_in_line`. For a way
/// rather than loose nodes, Straighten does the same job.
fn apply_align(
    layers: &mut LayerManager,
    selection: &[FeatureRef],
    active: Option<LayerId>,
) -> Result<ActionOutcome, String> {
    reposition_nodes(
        layers,
        selection,
        active,
        osm_gpui::align::align_in_line,
        |n| tr_count!("action.align.done", n),
    )
}

/// Distribute Nodes: see `osm_gpui::align::distribute`.
fn apply_distribute(
    layers: &mut LayerManager,
    selection: &[FeatureRef],
    active: Option<LayerId>,
) -> Result<ActionOutcome, String> {
    reposition_nodes(
        layers,
        selection,
        active,
        osm_gpui::align::distribute,
        |n| tr_count!("action.distribute.done", n),
    )
}

/// Create an offset copy of every selected way of the active layer (the
/// dialog's answer; see `osm_gpui::parallel`). Each copy gets its own new
/// nodes and is not connected to the original; relation memberships of the
/// original are not copied. The new ways become the selection. One undo step.
pub(crate) fn create_parallel_ways(
    layers: &mut LayerManager,
    selection: &[FeatureRef],
    active: Option<LayerId>,
    params: osm_gpui::parallel::ParallelParams,
) -> Result<ActionOutcome, String> {
    let (layer_id, editable) = active_editable_mut(layers, active)?;
    let ways = selected_ways_in(editable, layer_id, selection);

    // Plan everything first, so a refusal leaves no trace.
    type Plan = (Vec<LatLon>, Tags);
    let mut plans: Vec<Plan> = Vec::new();
    let mut seen: Vec<WayId> = Vec::new();
    for way in &ways {
        if seen.contains(&way.way_id) {
            continue;
        }
        seen.push(way.way_id);
        let Some(mut line) = osm_gpui::parallel::offset_way(&way.points, params.offset_m) else {
            continue;
        };
        if params.reverse {
            line.reverse();
        }
        if let Some(m) =
            osm_gpui::limits::way_over_limit(line.len(), osm_gpui::limits::way_full_message)
        {
            return Err(m);
        }
        let tags = if params.copy_tags {
            let way_ref = FeatureRef {
                layer_id,
                kind: FeatureKind::Way,
                id: way.way_id.get(),
            };
            editable.feature_tags(&way_ref).unwrap_or_default()
        } else {
            Tags::new()
        };
        plans.push((line, tags));
    }
    if plans.is_empty() {
        return Err(tr!("action.parallel.hint").to_string());
    }

    let (new_ways, ops) = record_edit(layer_id, editable, |rec| {
        let mut new_ways = Vec::new();
        for (line, tags) in plans {
            // A ring's last point is its first node again.
            let closed = line.len() >= 4 && line.first() == line.last();
            let distinct = if closed { line.len() - 1 } else { line.len() };
            let mut node_ids = Vec::with_capacity(line.len());
            for p in &line[..distinct] {
                node_ids.push(rec.add_node(*p));
            }
            if closed {
                node_ids.push(node_ids[0]);
            }
            let way_id = rec.add_way(node_ids, tags);
            new_ways.push(FeatureRef {
                layer_id,
                kind: FeatureKind::Way,
                id: way_id.get(),
            });
        }
        Ok(new_ways)
    })?;

    let label = tr_count!("action.parallel.done", new_ways.len()).to_string();
    Ok(ActionOutcome {
        undo: Some(UndoableAction::edit(
            layer_id,
            EditLabel::Text(label.clone()),
            ops,
        )),
        status: label,
        clear_selection: false,
        select: Some(new_ways),
        continue_way: None,
    })
}

/// Whether `way` is a closed ring of exactly four different nodes, which
/// Terrace can cut into parts.
fn is_four_cornered(way: &WayGeometry) -> bool {
    let ids = &way.node_ids;
    ids.len() == 5
        && ids.first() == ids.last()
        && (1..4).all(|i| ids[..i].iter().all(|&earlier| earlier != ids[i]))
}

/// Cut every selected four-cornered way of the active layer into `parts`
/// equal strips (the dialog's answer; see `osm_gpui::terrace`). The first
/// strip stays the original way (and keeps its relations); the others are new
/// ways with a copy of its tags. Neighbouring strips share their dividing
/// nodes. The strips become the selection. One undo step.
pub(crate) fn create_terrace(
    layers: &mut LayerManager,
    selection: &[FeatureRef],
    active: Option<LayerId>,
    parts: usize,
) -> Result<ActionOutcome, String> {
    let (layer_id, editable) = active_editable_mut(layers, active)?;
    let mut seen: Vec<WayId> = Vec::new();
    let mut plans = Vec::new();
    for way in selected_ways_in(editable, layer_id, selection) {
        if !is_four_cornered(&way) || seen.contains(&way.way_id) {
            continue;
        }
        seen.push(way.way_id);
        let corners = [way.points[0], way.points[1], way.points[2], way.points[3]];
        let layout = osm_gpui::terrace::layout(corners, parts)
            .ok_or_else(|| tr!("action.terrace.hint").to_string())?;
        let tags = editable
            .feature_tags(&FeatureRef {
                layer_id,
                kind: FeatureKind::Way,
                id: way.way_id.get(),
            })
            .unwrap_or_default();
        plans.push((way, layout, tags));
    }
    if plans.is_empty() {
        return Err(tr!("action.terrace.hint").to_string());
    }

    let (selected, ops) = record_edit(layer_id, editable, |rec| {
        let mut selected = Vec::new();
        for (way, layout, tags) in plans {
            let q = |i: usize| way.node_ids[(i + layout.rotation) % 4];
            // The nodes along each long edge: its two corners, with a new
            // node at every point between them.
            let along = |rec: &mut Recording<'_>, from: NodeId, to: NodeId, points: &[LatLon]| {
                let mut ids = vec![from];
                ids.extend(
                    points[1..points.len() - 1]
                        .iter()
                        .map(|&at| rec.add_node(at)),
                );
                ids.push(to);
                ids
            };
            let a = along(rec, q(0), q(1), &layout.a);
            let b = along(rec, q(3), q(2), &layout.b);
            for i in 0..parts {
                let ring = vec![a[i], a[i + 1], b[i + 1], b[i], a[i]];
                let id = if i == 0 {
                    rec.set_way_nodes(way.way_id, ring).map_err(refused)?;
                    way.way_id
                } else {
                    rec.add_way(ring, tags.clone())
                };
                selected.push(FeatureRef {
                    layer_id,
                    kind: FeatureKind::Way,
                    id: id.get(),
                });
            }
        }
        Ok(selected)
    })?;

    let label = tr_count!("action.terrace.done", seen.len(), parts = parts).to_string();
    Ok(ActionOutcome {
        undo: Some(UndoableAction::edit(
            layer_id,
            EditLabel::Text(label.clone()),
            ops,
        )),
        status: label,
        clear_selection: false,
        select: Some(selected),
        continue_way: None,
    })
}

/// A small road network with server (positive) ids, shared by the tests here
/// and in `viewer_tests`:
///
/// - way 100 `[1,2,3]` and way 101 `[3,4,5]` chain end to end (101 also has
///   `name=Main`);
/// - way 102 `[5,6]` is a member of relation 900;
/// - way 103 `[8,4,9]` crosses way 101 at node 4;
/// - way 105 `[5,10]` has `name=Elm`, which conflicts with way 101;
/// - ways 106 `[11,12]` and 107 `[13,12]` are one-ways that run head to head;
/// - way 108 `[14,15,16,14]` is a closed ring;
/// - node 7 is on no way, and is a member of relation 900 (as is way 102).
#[cfg(test)]
pub(crate) mod test_support {
    use osm_gpui::ids::{NodeId, RelationId, WayId};
    use osm_gpui::osm::{MemberType, OsmData, OsmMember, OsmNode, OsmRelation, OsmWay};
    use osm_gpui::tags::Tags;
    use std::collections::HashMap;

    pub(crate) fn network_data() -> OsmData {
        let nodes = (1..=16)
            .map(|id| {
                let node = OsmNode {
                    id: NodeId(id),
                    lat: 40.0 + (id % 4) as f64 * 0.001,
                    lon: -74.0 + id as f64 * 0.001,
                    version: 1,
                    tags: if id == 4 {
                        Tags::from([("highway", "crossing")])
                    } else {
                        Tags::new()
                    },
                };
                (NodeId(id), node)
            })
            .collect();
        let way = |id: i64, nodes: &[i64], tags: &[(&str, &str)]| {
            (
                WayId(id),
                OsmWay {
                    id: WayId(id),
                    nodes: NodeId::from_raw_vec(nodes),
                    version: 3,
                    tags: Tags::from(tags),
                },
            )
        };
        let road = ("highway", "residential");
        OsmData {
            nodes,
            ways: HashMap::from([
                way(100, &[1, 2, 3], &[road]),
                way(101, &[3, 4, 5], &[road, ("name", "Main")]),
                way(102, &[5, 6], &[road]),
                way(103, &[8, 4, 9], &[("highway", "footway")]),
                way(105, &[5, 10], &[road, ("name", "Elm")]),
                way(106, &[11, 12], &[road, ("oneway", "yes")]),
                way(107, &[13, 12], &[road, ("oneway", "yes")]),
                way(108, &[14, 15, 16, 14], &[("building", "yes")]),
            ]),
            relations: vec![OsmRelation {
                id: RelationId(900),
                members: vec![
                    OsmMember {
                        member_type: MemberType::Way,
                        reference: 102,
                        role: String::new(),
                    },
                    OsmMember {
                        member_type: MemberType::Node,
                        reference: 7,
                        role: "stop".to_string(),
                    },
                ],
                version: 1,
                tags: Tags::new(),
            }],
            bounds: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    static NO_CLIPBOARDS: std::sync::LazyLock<Clipboards> =
        std::sync::LazyLock::new(Clipboards::default);

    use super::*;
    use osm_gpui::ids::{NodeId, RelationId, WayId};
    use osm_gpui::layers::osm_layer::OsmLayer;
    use osm_gpui::osm::{OsmMember, OsmRelation};

    /// The label and ops of an outcome that recorded one `Edit` step.
    fn edit_of(out: &ActionOutcome) -> (&EditLabel, &[EditOp]) {
        let Some(UndoableAction::Edit { label, ops, .. }) = out.undo.as_ref() else {
            panic!("expected one Edit step");
        };
        (label, ops)
    }

    /// The shape of `ops`: one short name per op.
    fn shape(ops: &[EditOp]) -> Vec<&'static str> {
        ops.iter()
            .map(|op| match op {
                EditOp::PutFeature { .. } => "put",
                EditOp::RemoveFeature { .. } => "remove",
                EditOp::PutRelation { .. } => "put_relation",
                EditOp::RemoveRelation { .. } => "remove_relation",
                EditOp::MoveNodes { .. } => "move",
                EditOp::SetTag { .. } => "tag",
                EditOp::SetWayNodes { .. } => "way_nodes",
                EditOp::SetRelationMembers { .. } => "members",
                EditOp::ReverseWay { .. } => "reverse",
                EditOp::Purge { .. } => "purge",
                EditOp::Unpurge { .. } => "unpurge",
                EditOp::Undelete { .. } => "undelete",
                EditOp::Redelete { .. } => "redelete",
            })
            .collect()
    }

    /// A layer holding one skewed closed rectangle ("way") and one open
    /// two-node way, plus the ids needed to select them.
    struct Fixture {
        layers: LayerManager,
        layer_id: LayerId,
        rect: i64,
        rect_nodes: Vec<i64>,
        line: i64,
    }

    fn fixture() -> Fixture {
        let layer_id = LayerId(1);
        let mut layer = OsmLayer::new(layer_id);
        // ~40 m x 20 m, top edge sheared by ~8 degrees, near Boston.
        let nodes: Vec<NodeId> = [
            (42.36000, -71.06000),
            (42.36000, -71.05940),
            (42.36018, -71.05937),
            (42.36018, -71.05997),
        ]
        .iter()
        .map(|&(lat, lon)| layer.add_node(LatLon::new(lat, lon)))
        .collect();
        let mut ring = nodes.clone();
        ring.push(nodes[0]);
        let rect = layer.add_way(ring, Tags::from([("building", "yes")]));
        let a = layer.add_node(LatLon::new(42.37, -71.07));
        let b = layer.add_node(LatLon::new(42.371, -71.07));
        let line = layer.add_way(vec![a, b], Tags::new());
        let mut layers = LayerManager::new();
        layers.add_layer(Box::new(layer));
        Fixture {
            layers,
            layer_id,
            rect: rect.get(),
            rect_nodes: NodeId::to_raw_vec(&nodes),
            line: line.get(),
        }
    }

    fn way_ref(f: &Fixture, id: i64) -> FeatureRef {
        FeatureRef {
            layer_id: f.layer_id,
            kind: FeatureKind::Way,
            id,
        }
    }

    fn env<'a>(f: &'a Fixture, sel: &'a [FeatureRef]) -> ActionEnv<'a> {
        ActionEnv {
            selection: sel,
            active_layer: Some(f.layer_id),
            layers: &f.layers,
            clipboards: &NO_CLIPBOARDS,
            todo: &osm_gpui::todo::EMPTY,
        }
    }

    fn applicable_ids(f: &Fixture, sel: &[FeatureRef]) -> Vec<&'static str> {
        let e = env(f, sel);
        SelectionAction::applicable(&e).map(|a| a.id).collect()
    }

    fn node_positions(f: &Fixture) -> Vec<LatLon> {
        let layer = f.layers.find_layer(f.layer_id).unwrap();
        let editable = layer.as_editable().unwrap();
        f.rect_nodes
            .iter()
            .map(|&id| editable.node_lat_lon(NodeId(id)).unwrap())
            .collect()
    }

    /// Main St in three connected pieces (one a bridge), Elm St crossing at
    /// its middle, and a stretch of Main St elsewhere that doesn't touch it.
    #[test]
    fn select_connected_and_similar_grow_to_the_same_road() {
        let layer_id = LayerId(1);
        let mut layer = OsmLayer::new(layer_id);
        let n: Vec<NodeId> = (0..8)
            .map(|i| layer.add_node(LatLon::new(42.36, -71.06 + 0.001 * i as f64)))
            .collect();
        let main = || Tags::from([("highway", "residential"), ("name", "Main St")]);
        let mut bridge = main();
        bridge.insert("bridge", "yes");
        let a = layer.add_way(vec![n[0], n[1]], main()).get();
        let b = layer.add_way(vec![n[1], n[2]], bridge).get();
        let c = layer.add_way(vec![n[2], n[3]], main()).get();
        layer.add_way(
            vec![n[4], n[1]],
            Tags::from([("highway", "residential"), ("name", "Elm St")]),
        );
        let far = layer.add_way(vec![n[6], n[7]], main()).get();
        let mut layers = LayerManager::new();
        layers.add_layer(Box::new(layer));
        let editable = layers.find_layer(layer_id).unwrap().as_editable().unwrap();
        let way = |id| FeatureRef {
            layer_id,
            kind: FeatureKind::Way,
            id,
        };
        let ids = |sel: Vec<FeatureRef>| {
            let mut v: Vec<i64> = sel.into_iter().map(|f| f.id).collect();
            v.sort();
            v
        };
        let sorted = |mut v: Vec<i64>| {
            v.sort();
            v
        };

        let (sel, status) = select_connected(editable, layer_id, &[way(c)]).unwrap();
        assert_eq!(ids(sel), sorted(vec![a, b, c]));
        assert!(status.contains("name=Main St"), "{status}");

        let (sel, _) = select_similar(editable, layer_id, &[way(c)]).unwrap();
        assert_eq!(ids(sel), sorted(vec![a, b, c, far]));

        // An untagged node has nothing to match.
        let node = FeatureRef {
            layer_id,
            kind: FeatureKind::Node,
            id: n[5].get(),
        };
        assert!(select_similar(editable, layer_id, &[node]).is_err());
    }

    #[test]
    fn applicability_follows_the_selection() {
        let f = fixture();
        assert!(applicable_ids(&f, &[]).is_empty());
        assert_eq!(
            applicable_ids(&f, &[way_ref(&f, f.rect)]),
            [
                "square",
                "circularize",
                "reverse",
                "simplify",
                "copy_features",
                "duplicate_features",
                "rotate",
                "scale",
                "parallel",
                "terrace",
                "copy_tags",
                "new_relation",
                "create_multipolygon",
                "purge",
                "select_connected",
                "select_similar",
                "todo_add",
                "delete"
            ]
        );
        // An open two-node way can only be reversed or copied alongside (or
        // extended, copied, put in a relation, or deleted).
        assert_eq!(
            applicable_ids(&f, &[way_ref(&f, f.line)]),
            [
                "reverse",
                "extend",
                "copy_features",
                "duplicate_features",
                "rotate",
                "scale",
                "parallel",
                "new_relation",
                "purge",
                "todo_add",
                "delete"
            ]
        );
    }

    #[test]
    fn new_relation_collects_the_selection_and_undoes_via_its_snapshot() {
        let mut f = fixture();
        let sel = [
            way_ref(&f, f.line),
            way_ref(&f, f.rect),
            way_ref(&f, f.line),
        ];
        let out =
            (find("new_relation").unwrap().apply())(&mut f.layers, &sel, Some(f.layer_id)).unwrap();
        let Some(UndoableAction::Edit {
            layer,
            label: EditLabel::CreatedRelation,
            ops,
            ..
        }) = out.undo
        else {
            panic!("expected a created relation");
        };
        let [EditOp::PutRelation { snapshot }] = &ops[..] else {
            panic!("expected one PutRelation op");
        };
        assert_eq!(layer, f.layer_id);
        assert!(snapshot.relation.id < RelationId(0));
        assert!(snapshot.relation.tags.is_empty());
        // Selection order, once each, empty roles.
        let members: Vec<(MemberType, i64, &str)> = snapshot
            .relation
            .members
            .iter()
            .map(|m| (m.member_type, m.reference, m.role.as_str()))
            .collect();
        assert_eq!(
            members,
            [(MemberType::Way, f.line, ""), (MemberType::Way, f.rect, "")]
        );
        assert_eq!(
            out.status.as_str(),
            "Created a relation with 2 features. Add its tags and roles in the side panel"
        );
        assert_eq!(
            out.select,
            Some(vec![FeatureRef {
                layer_id: f.layer_id,
                kind: FeatureKind::Relation,
                id: snapshot.relation.id.get()
            }])
        );

        let editable = f
            .layers
            .find_layer_mut(f.layer_id)
            .unwrap()
            .as_editable_mut()
            .unwrap();
        assert_eq!(
            editable.relation(snapshot.relation.id),
            Some(snapshot.relation.clone())
        );
        // Undo removes it, redo puts the same relation back.
        assert!(editable.delete_relation(snapshot.relation.id).is_ok());
        assert!(editable.relation(snapshot.relation.id).is_none());
        assert!(editable.restore_relation(snapshot.clone()).is_ok());
        assert_eq!(
            editable.relation(snapshot.relation.id),
            Some(snapshot.relation.clone())
        );
    }

    #[test]
    fn new_relation_needs_something_to_put_in_it() {
        let mut f = fixture();
        assert!(!applicable_ids(&f, &[]).contains(&"new_relation"));
        let err = (find("new_relation").unwrap().apply())(&mut f.layers, &[], Some(f.layer_id))
            .err()
            .unwrap();
        assert!(err.starts_with("Select nodes, ways"));
    }

    #[test]
    fn geometry_actions_ignore_other_layers_and_need_an_active_layer() {
        let f = fixture();
        let sel = [way_ref(&f, f.rect)];
        let other = ActionEnv {
            selection: &sel,
            active_layer: Some(LayerId(99)),
            layers: &f.layers,
            clipboards: &NO_CLIPBOARDS,
            todo: &osm_gpui::todo::EMPTY,
        };
        assert!(!(find("square").unwrap().is_applicable)(&other));
        let none = ActionEnv {
            selection: &sel,
            active_layer: None,
            layers: &f.layers,
            clipboards: &NO_CLIPBOARDS,
            todo: &osm_gpui::todo::EMPTY,
        };
        assert_eq!(
            find("square").unwrap().why_not(&none),
            "Open or download OSM data first"
        );
        assert_eq!(
            find("circularize").unwrap().why_not(&env(&f, &[])),
            "Select a closed way to circularize it"
        );
    }

    #[test]
    fn square_moves_nodes_marks_modified_and_records_one_move_step() {
        let mut f = fixture();
        let before = node_positions(&f);
        let sel = [way_ref(&f, f.rect)];
        let out = (find("square").unwrap().apply())(&mut f.layers, &sel, Some(f.layer_id)).unwrap();
        assert_eq!(out.status, "Squared 1 way");
        assert!(!out.clear_selection);
        let (label, ops) = edit_of(&out);
        assert_eq!(label, &EditLabel::MovedNodes(4));
        let [EditOp::MoveNodes { moves }] = ops else {
            panic!("expected one MoveNodes op");
        };
        assert_eq!(moves.len(), 4);
        assert_ne!(node_positions(&f), before);
        assert!(f
            .layers
            .find_layer(f.layer_id)
            .unwrap()
            .as_osm()
            .unwrap()
            .is_modified());

        // Squaring again finds nothing left to do.
        let again = (find("square").unwrap().apply())(&mut f.layers, &sel, Some(f.layer_id));
        assert!(again.is_err());
    }

    #[test]
    fn circularize_then_undo_entries_restore_positions() {
        let mut f = fixture();
        let before = node_positions(&f);
        let sel = [way_ref(&f, f.rect)];
        let out =
            (find("circularize").unwrap().apply())(&mut f.layers, &sel, Some(f.layer_id)).unwrap();
        let [EditOp::MoveNodes { moves }] = edit_of(&out).1 else {
            panic!("expected MoveNodes");
        };
        // Each entry's `before` is the original position.
        for (id, b, _) in moves {
            let idx = f.rect_nodes.iter().position(|n| *n == id.get()).unwrap();
            assert_eq!(*b, before[idx]);
        }
        assert_ne!(node_positions(&f), before);
    }

    #[test]
    fn reverse_flips_the_way_and_reports_it_for_undo() {
        let mut f = fixture();
        let sel = [way_ref(&f, f.rect), way_ref(&f, f.line)];
        let out =
            (find("reverse").unwrap().apply())(&mut f.layers, &sel, Some(f.layer_id)).unwrap();
        assert_eq!(out.status, "Reversed 2 ways");
        let UndoableAction::Edit {
            label: EditLabel::Reversed(2),
            ops,
            ..
        } = out.undo.as_ref().unwrap()
        else {
            panic!("expected a step reversing two ways");
        };
        assert!(ops.iter().all(|op| matches!(op, EditOp::ReverseWay { .. })));
        assert_eq!(ops.len(), 2);
        let layer = f.layers.find_layer(f.layer_id).unwrap();
        let nodes = layer
            .as_editable()
            .unwrap()
            .way_node_ids(WayId(f.rect))
            .unwrap();
        assert_eq!(nodes.first(), Some(&NodeId(f.rect_nodes[0])));
        assert_eq!(nodes[1], NodeId(f.rect_nodes[3]));
    }

    #[test]
    fn reverse_without_direction_tags_is_a_plain_reverse_step() {
        let mut f = fixture();
        let sel = [way_ref(&f, f.rect)];
        let out =
            (find("reverse").unwrap().apply())(&mut f.layers, &sel, Some(f.layer_id)).unwrap();
        assert!(matches!(
            out.undo.as_ref().unwrap(),
            UndoableAction::Edit {
                label: EditLabel::Reversed(_),
                ..
            }
        ));
    }

    #[test]
    fn delete_is_one_undo_step_and_clears_the_selection() {
        let mut f = fixture();
        let sel = [way_ref(&f, f.rect), way_ref(&f, f.line)];
        let out = (find("delete").unwrap().apply())(&mut f.layers, &sel, Some(f.layer_id)).unwrap();
        assert!(out.clear_selection);
        assert_eq!(out.status, "Deleted 2 features");
        let (_, ops) = edit_of(&out);
        assert!(ops.len() >= 2);
        assert!(ops
            .iter()
            .all(|op| matches!(op, EditOp::RemoveFeature { .. })));
        assert_eq!(
            out.undo.as_ref().unwrap().description(),
            "Deleted 2 features"
        );
    }

    #[test]
    fn delete_removes_the_feature_from_its_relations_in_the_same_step() {
        use MemberType::{Node, Way};
        // Way 102 and node 7 are members of relation 900.
        let mut n = net();
        let out = n.run("delete", &n.ways(&[102])).unwrap();
        assert_eq!(
            out.status,
            "Deleted 1 feature and removed it from 1 relation"
        );
        assert_eq!(n.members(), members_of(&[(7, "stop")]));
        // The way and its one untagged node nothing else uses, plus the relation.
        assert_eq!(n.layer().diff_for_upload().counts(), (0, 1, 2));
        let undo = out.undo.as_ref().unwrap();
        assert_eq!(undo.description(), out.status);
        let (_, ops) = edit_of(&out);
        // The relation stops listing the way before the way goes, so the
        // layer never holds a way a relation still names.
        assert_eq!(shape(ops), ["members", "remove", "remove"]);
        assert!(matches!(
            ops[0],
            EditOp::SetRelationMembers {
                id: RelationId(900),
                ..
            }
        ));

        // A node that is on no way works the same.
        let mut n = net();
        let out = n.run("delete", &n.nodes(&[7])).unwrap();
        assert_eq!(
            out.status,
            "Deleted 1 feature and removed it from 1 relation"
        );
        assert_eq!(n.members(), members_of(&[(102, "")]));

        // Several features, several relations, properly pluralised.
        let mut other = relation_900("route", &[(Way, 102, ""), (Way, 106, "")]);
        other.id = RelationId(901);
        let mut n = net_with_relations(vec![
            relation_900("route", &[(Way, 102, ""), (Node, 7, "stop")]),
            other,
        ]);
        let out = n.run("delete", &n.ways(&[102])).unwrap();
        assert_eq!(
            out.status,
            "Deleted 1 feature and removed it from 2 relations"
        );
        assert_eq!(n.members(), members_of(&[(7, "stop")]));

        // Two features in two relations: plural on both counts.
        let mut second = relation_900("route", &[(Way, 106, ""), (Way, 107, "")]);
        second.id = RelationId(901);
        let mut n = net_with_relations(vec![
            relation_900("route", &[(Way, 102, ""), (Node, 7, "stop")]),
            second,
        ]);
        let out = n.run("delete", &n.ways(&[102, 106])).unwrap();
        assert_eq!(
            out.status,
            "Deleted 2 features and removed them from 2 relations"
        );
        assert_eq!(n.layer().diff_for_upload().modified_relations.len(), 2);
    }

    #[test]
    fn relations_losing_members_names_what_a_delete_would_change() {
        use MemberType::{Node, Way};
        // Way 102 and node 7 are members of relation 900 with others left over.
        let n = net_with(relation_900("route", &[(Way, 102, ""), (Node, 7, "stop")]));
        let names = |sel: &[FeatureRef]| relations_losing_members(&n.layers, sel);
        assert_eq!(names(&n.ways(&[102])), ["route"]);
        // Two members of one relation: listed once.
        let mut both = n.ways(&[102]);
        both.extend(n.nodes(&[7]));
        assert_eq!(names(&both), ["route"]);
        // A feature in no relation changes nothing.
        assert!(names(&n.ways(&[106])).is_empty());
        // The relation going too means nothing is left to warn about.
        let mut with_relation = n.ways(&[102]);
        with_relation.push(n.feature(FeatureKind::Relation, 900));
        assert!(names(&with_relation).is_empty());
        // A deletion that is refused anyway is not a question.
        let only = net_with(relation_900("route", &[(Way, 102, "")]));
        assert!(relations_losing_members(&only.layers, &only.ways(&[102])).is_empty());
    }

    #[test]
    fn select_all_then_delete_removes_everything() {
        use MemberType::Way;
        // Way 102 is the only member of relation 900, and every node is used
        // by a way: with the relation and the ways in the same selection,
        // nothing is refused, whatever order the selection lists them in.
        let mut n = net_with(relation_900("route", &[(Way, 102, "")]));
        let all = n.editable().all_features();
        assert!(all.iter().any(|f| f.kind == FeatureKind::Relation));
        assert_eq!(all.first().map(|f| f.kind), Some(FeatureKind::Node));
        let out = n.run("delete", &all).unwrap();
        assert!(out.status.starts_with("Deleted "), "{}", out.status);
        assert!(!out.status.contains("Can't"), "{}", out.status);
        assert!(n.editable().all_features().is_empty());
    }

    #[test]
    fn delete_refuses_to_empty_a_relation_or_break_a_restriction() {
        use MemberType::{Node, Way};
        // Way 102 is all of relation 900.
        let mut n = net_with(relation_900("route", &[(Way, 102, "")]));
        let Err(message) = n.run("delete", &n.ways(&[102])) else {
            panic!("expected a refusal");
        };
        assert_eq!(
            message,
            "Can't delete way 102: it is the only member of relation 900"
        );
        assert!(!n.layer().is_modified());
        assert!(n.editable().way_node_ids(WayId(102)).is_some());

        // Node 7 is the restriction's via member.
        let mut n = net_with(relation_900(
            "restriction",
            &[(Way, 100, "from"), (Node, 7, "via"), (Way, 102, "to")],
        ));
        let Err(message) = n.run("delete", &n.nodes(&[7])) else {
            panic!("expected a refusal");
        };
        assert_eq!(
            message,
            "Can't delete node 7: turn restriction 900 would be left without a 'via' member"
        );
        assert!(!n.layer().is_modified());
        assert!(n.editable().node_lat_lon(NodeId(7)).is_some());

        // Part of a selection refused: the rest is still deleted, and the
        // status says why the other wasn't.
        let mut n = net_with(relation_900("route", &[(Way, 102, "")]));
        let out = n.run("delete", &n.ways(&[102, 106])).unwrap();
        assert_eq!(
            out.status,
            "Deleted 1 feature; Can't delete way 102: it is the only member of relation 900"
        );
        assert!(n.editable().way_node_ids(WayId(102)).is_some());
        assert!(n.editable().way_node_ids(WayId(106)).is_none());
        // The undo step is just way 106 and its orphaned node.
        let (_, ops) = edit_of(&out);
        assert!(ops
            .iter()
            .all(|op| matches!(op, EditOp::RemoveFeature { .. })));
    }

    #[test]
    fn shortcuts_resolve_through_settings() {
        let settings = osm_gpui::settings_store::AppSettings::default();
        assert_eq!(find_by_key(&settings, "q").map(|a| a.id), Some("square"));
        assert_eq!(
            find_by_key(&settings, "o").map(|a| a.id),
            Some("circularize")
        );
        assert_eq!(find_by_key(&settings, "r").map(|a| a.id), Some("reverse"));
        assert_eq!(find_by_key(&settings, "c").map(|a| a.id), Some("join"));
        assert_eq!(find_by_key(&settings, "g").map(|a| a.id), Some("separate"));
        assert_eq!(find_by_key(&settings, "e").map(|a| a.id), Some("extend"));
        assert_eq!(find_by_key(&settings, "m").map(|a| a.id), Some("merge"));
        assert_eq!(
            find_by_key(&settings, "t").map(|a| a.id),
            Some("straighten")
        );
        assert!(find_by_key(&settings, "z").is_none());
        // Copy/Paste Tags are modifier key bindings, never bare keys.
        assert!(find_by_key(&settings, "cmd-shift-c").is_none());
        assert_eq!(
            find("copy_tags")
                .unwrap()
                .shortcut_label(&settings)
                .unwrap(),
            // The label follows the running platform's conventions.
            if cfg!(target_os = "macos") {
                "⇧⌘C"
            } else {
                "Ctrl+Shift+C"
            }
        );
        assert_eq!(
            find("paste_tags")
                .unwrap()
                .shortcut_label(&settings)
                .unwrap(),
            if cfg!(target_os = "macos") {
                "⇧⌘V"
            } else {
                "Ctrl+Shift+V"
            }
        );
        assert_eq!(
            find("square").unwrap().shortcut_label(&settings).unwrap(),
            "Q"
        );
        assert_eq!(
            find("delete").unwrap().shortcut_label(&settings).unwrap(),
            "⌫"
        );
    }

    #[test]
    fn every_action_has_a_label_and_a_hint_in_the_catalog() {
        // A missing key renders as "<locale>.<key>".
        for a in ACTIONS {
            assert!(!a.label().starts_with("en."), "{}: {}", a.id, a.label());
            assert!(!a.hint().starts_with("en."), "{}: {}", a.id, a.hint());
        }
    }

    #[test]
    fn every_action_shortcut_id_exists_in_the_keybinding_table() {
        for a in ACTIONS {
            if let Some(sid) = a.shortcut_id {
                assert!(osm_gpui::keybindings::SHORTCUTS.iter().any(|d| d.id == sid));
            }
        }
    }

    /// The `test_support` network, in a layer with a server baseline.
    struct Net {
        layers: LayerManager,
        layer_id: LayerId,
        clipboards: Clipboards,
    }

    fn net() -> Net {
        let layer_id = LayerId(1);
        let layer = OsmLayer::new_with_data(
            layer_id,
            "Net".to_string(),
            std::sync::Arc::new(test_support::network_data()),
        );
        let mut layers = LayerManager::new();
        layers.add_layer(Box::new(layer));
        Net {
            layers,
            layer_id,
            clipboards: Clipboards::default(),
        }
    }

    impl Net {
        fn feature(&self, kind: FeatureKind, id: i64) -> FeatureRef {
            FeatureRef {
                layer_id: self.layer_id,
                kind,
                id,
            }
        }
        fn ways(&self, ids: &[i64]) -> Vec<FeatureRef> {
            ids.iter()
                .map(|&id| self.feature(FeatureKind::Way, id))
                .collect()
        }
        fn run(&mut self, action: &str, sel: &[FeatureRef]) -> Result<ActionOutcome, String> {
            let layer = Some(self.layer_id);
            match find(action).unwrap().run {
                Run::Apply(apply) => apply(&mut self.layers, sel, layer),
                Run::TagClipboard(apply) => {
                    apply(&mut self.layers, sel, layer, &mut self.clipboards)
                }
                _ => panic!("{action} does not apply directly"),
            }
        }
        fn editable(&self) -> &dyn EditableLayer {
            self.layers
                .find_layer(self.layer_id)
                .unwrap()
                .as_editable()
                .unwrap()
        }
        fn layer(&self) -> &osm_gpui::layers::osm_layer::OsmLayer {
            self.layers
                .find_layer(self.layer_id)
                .unwrap()
                .as_osm()
                .unwrap()
        }
        fn applicable(&self, sel: &[FeatureRef]) -> Vec<&'static str> {
            let e = ActionEnv {
                selection: sel,
                active_layer: Some(self.layer_id),
                layers: &self.layers,
                clipboards: &self.clipboards,
                todo: &osm_gpui::todo::EMPTY,
            };
            SelectionAction::applicable(&e).map(|a| a.id).collect()
        }
    }

    /// A `Net` over `data` instead of the shared network.
    fn net_over(data: osm_gpui::osm::OsmData) -> Net {
        let layer_id = LayerId(1);
        let layer = OsmLayer::new_with_data(layer_id, "Net".to_string(), std::sync::Arc::new(data));
        let mut layers = LayerManager::new();
        layers.add_layer(Box::new(layer));
        Net {
            layers,
            layer_id,
            clipboards: Clipboards::default(),
        }
    }

    /// Way 20: a 0.0010 x 0.0002 degree tagged building (wide, so it is cut
    /// into vertical strips); way 21 is an open way; way 22 has five corners.
    fn terrace_net() -> Net {
        let (lat, lon) = (crate::test_support::LAT, crate::test_support::LON);
        net_over(
            crate::test_support::Build::new()
                .node_at(1, lat, lon)
                .node_at(2, lat, lon + 0.001)
                .node_at(3, lat + 0.0002, lon + 0.001)
                .node_at(4, lat + 0.0002, lon)
                .node_at(5, lat + 0.01, lon)
                .node_at(6, lat + 0.01, lon + 0.001)
                .node_at(7, lat + 0.011, lon + 0.001)
                .node_at(8, lat + 0.011, lon)
                .node_at(9, lat + 0.0105, lon - 0.0005)
                .way(20, &[1, 2, 3, 4, 1], &[("building", "terrace")])
                .way(21, &[5, 6, 7], &[])
                .way(22, &[5, 6, 7, 8, 9, 5], &[])
                .done(),
        )
    }

    /// Way 10 runs west to east and way 11 south to north, crossing at
    /// (LAT, LON); way 12 is a third, far to the north, that crosses neither.
    fn crossing_roads(a_tags: &[(&str, &str)], b_tags: &[(&str, &str)]) -> Net {
        let (lat, lon) = (crate::test_support::LAT, crate::test_support::LON);
        net_over(
            crate::test_support::Build::new()
                .node_at(1, lat, lon - 0.001)
                .node_at(2, lat, lon + 0.001)
                .node_at(3, lat - 0.001, lon)
                .node_at(4, lat + 0.001, lon)
                .node_at(5, lat + 0.01, lon - 0.001)
                .node_at(6, lat + 0.01, lon + 0.001)
                .way(10, &[1, 2], a_tags)
                .way(11, &[3, 4], b_tags)
                .way(12, &[5, 6], &[])
                .done(),
        )
    }

    #[test]
    fn terrace_cuts_a_four_cornered_way_into_equal_tagged_strips() {
        let mut n = terrace_net();
        let sel = n.ways(&[20]);
        assert!(n.applicable(&sel).contains(&"terrace"));
        let out = terrace(&mut n, &[20], 4).unwrap();
        assert_eq!(out.status, "Cut 1 way into 4 parts");
        let (_, ops) = edit_of(&out);
        // 6 new nodes, 3 new ways, and the original way rewritten.
        assert_eq!(ops.len(), 6 + 3 + 1);
        let selected = out.select.unwrap();
        assert_eq!(selected.len(), 4);
        assert_eq!(selected[0].id, 20, "the first strip keeps the original way");
        let mut shared = 0;
        for (i, f) in selected.iter().enumerate() {
            let ids = n.editable().way_node_ids(WayId(f.id)).unwrap();
            assert_eq!((ids.len(), ids.first() == ids.last()), (5, true));
            let tags = n.editable().feature_tags(f).unwrap();
            assert_eq!(tags.get("building"), Some("terrace"));
            // Each strip is a quarter of the width.
            let lons: Vec<f64> = ids[..4]
                .iter()
                .map(|&id| n.editable().node_lat_lon(id).unwrap().lon)
                .collect();
            let (lo, hi) = lons
                .iter()
                .fold((f64::MAX, f64::MIN), |(lo, hi), &x| (lo.min(x), hi.max(x)));
            assert!((hi - lo - 0.00025).abs() < 1e-9, "strip {i} is {}", hi - lo);
            if i > 0 {
                let before = n
                    .editable()
                    .way_node_ids(WayId(selected[i - 1].id))
                    .unwrap();
                shared += ids.iter().filter(|id| before.contains(id)).count();
            }
        }
        // Neighbouring strips share their two dividing nodes; the closing
        // node repeats one of them, so each of the three pairs counts three.
        assert_eq!(shared, 3 * 3);
    }

    #[test]
    fn terrace_only_applies_to_closed_four_cornered_ways() {
        let n = terrace_net();
        assert!(!n.applicable(&n.ways(&[21])).contains(&"terrace"));
        assert!(!n.applicable(&n.ways(&[22])).contains(&"terrace"));
        assert!(n.applicable(&n.ways(&[21, 20])).contains(&"terrace"));
        let mut n = terrace_net();
        assert!(terrace(&mut n, &[21], 3).is_err());
        assert!(terrace(&mut n, &[20], 1).is_err(), "one part is no cut");
    }

    fn terrace(n: &mut Net, ways: &[i64], parts: usize) -> Result<ActionOutcome, String> {
        let selection = n.ways(ways);
        create_terrace(&mut n.layers, &selection, Some(n.layer_id), parts)
    }

    #[test]
    fn create_junction_adds_one_shared_node_to_both_crossing_ways() {
        let mut n = crossing_roads(&[("highway", "residential")], &[("highway", "service")]);
        let sel = n.ways(&[10, 11]);
        assert!(n.applicable(&sel).contains(&"create_junction"));
        let out = n.run("create_junction", &sel).unwrap();
        assert_eq!(out.status, "Created 1 junction");

        let a = n.editable().way_node_ids(WayId(10)).unwrap();
        let b = n.editable().way_node_ids(WayId(11)).unwrap();
        assert_eq!((a.len(), b.len()), (3, 3));
        assert_eq!(a[1], b[1], "the middle node is shared");
        let at = n.editable().node_lat_lon(a[1]).unwrap();
        assert!((at.lat - crate::test_support::LAT).abs() < 1e-9);
        assert!((at.lon - crate::test_support::LON).abs() < 1e-9);
        // One undo step, and a second run finds nothing left to join.
        let (_, ops) = edit_of(&out);
        assert_eq!(shape(ops), ["put", "way_nodes", "way_nodes"]);
        assert!(!n.applicable(&sel).contains(&"create_junction"));
    }

    #[test]
    fn create_junction_needs_two_ways_that_cross() {
        let n = crossing_roads(&[], &[]);
        assert!(!n.applicable(&n.ways(&[10])).contains(&"create_junction"));
        assert!(!n
            .applicable(&n.ways(&[10, 12]))
            .contains(&"create_junction"));
        assert!(n
            .applicable(&n.ways(&[10, 11, 12]))
            .contains(&"create_junction"));
        let mut n = crossing_roads(&[], &[]);
        assert!(n.run("create_junction", &n.ways(&[10, 12])).is_err());
    }

    #[test]
    fn create_junction_leaves_bridges_and_other_layers_alone() {
        for (a, b) in [
            (&[("bridge", "yes")][..], &[][..]),
            (&[][..], &[("tunnel", "culvert")][..]),
            (&[("layer", "1")][..], &[][..]),
        ] {
            let mut n = crossing_roads(a, b);
            let sel = n.ways(&[10, 11]);
            assert!(
                !n.applicable(&sel).contains(&"create_junction"),
                "{a:?} {b:?}"
            );
            let message = n.run("create_junction", &sel).err().unwrap();
            assert!(message.contains("bridges"), "{message}");
            assert_eq!(n.editable().way_node_ids(WayId(10)).unwrap().len(), 2);
        }
    }

    #[test]
    fn create_junction_joins_a_zig_zag_at_each_crossing_in_order() {
        let (lat, lon) = (crate::test_support::LAT, crate::test_support::LON);
        let mut n = net_over(
            crate::test_support::Build::new()
                .node_at(1, lat - 0.001, lon)
                .node_at(2, lat + 0.001, lon + 0.001)
                .node_at(3, lat - 0.001, lon + 0.002)
                .node_at(4, lat, lon - 0.001)
                .node_at(5, lat, lon + 0.003)
                .way(10, &[1, 2, 3], &[])
                .way(11, &[4, 5], &[])
                .done(),
        );
        let out = n.run("create_junction", &n.ways(&[10, 11])).unwrap();
        assert_eq!(out.status, "Created 2 junctions");
        let a = n.editable().way_node_ids(WayId(10)).unwrap();
        let b = n.editable().way_node_ids(WayId(11)).unwrap();
        assert_eq!((a.len(), b.len()), (5, 4));
        // Along 10 the crossings come before and after its middle node, and
        // along 11 they run west to east in the same order.
        assert_eq!((a[1], a[3]), (b[1], b[2]));
    }

    #[test]
    fn join_and_separate_are_offered_for_the_right_selections() {
        let n = net();
        let node4 = n.feature(FeatureKind::Node, 4);
        assert!(n.applicable(&n.ways(&[100, 101])).contains(&"join"));
        // One way, ways that don't connect, or a ring: nothing to join.
        assert!(!n.applicable(&n.ways(&[100])).contains(&"join"));
        assert!(!n.applicable(&n.ways(&[100, 103])).contains(&"join"));
        assert!(!n.applicable(&n.ways(&[108, 100])).contains(&"join"));
        // A conflicting join is still offered, so running it can explain.
        assert!(n.applicable(&n.ways(&[101, 105])).contains(&"join"));

        assert!(n.applicable(&[node4]).contains(&"separate"));
        // Node 4 with a way that uses it, or one that doesn't.
        let with_way = [node4, n.feature(FeatureKind::Way, 103)];
        assert!(n.applicable(&with_way).contains(&"separate"));
        let unrelated = [node4, n.feature(FeatureKind::Way, 100)];
        assert!(!n.applicable(&unrelated).contains(&"separate"));
        // Used by one way only; and two nodes at once.
        assert!(!n
            .applicable(&[n.feature(FeatureKind::Node, 1)])
            .contains(&"separate"));
        let two = [node4, n.feature(FeatureKind::Node, 3)];
        assert!(!n.applicable(&two).contains(&"separate"));
        assert!(!n.applicable(&[]).contains(&"separate"));
    }

    /// Ways 200 and 201: two overlapping 0.002-degree squares, 201 shifted
    /// by 0.001 in both directions, so their outlines cross twice. 201 has an
    /// extra tag. Node 25 is a tagged corner of 200 inside 201.
    fn overlapping_squares() -> Net {
        use osm_gpui::osm::{OsmData, OsmNode, OsmWay};
        let node = |id: i64, lat: f64, lon: f64, tags: Tags| {
            (
                NodeId(id),
                OsmNode {
                    id: NodeId(id),
                    lat,
                    lon,
                    version: 1,
                    tags,
                },
            )
        };
        let square = |first: i64, lat: f64, lon: f64| {
            [(0.0, 0.0), (0.0, 0.002), (0.002, 0.002), (0.002, 0.0)]
                .iter()
                .enumerate()
                .map(|(i, (dlat, dlon))| {
                    node(first + i as i64, lat + dlat, lon + dlon, Tags::new())
                })
                .collect::<Vec<_>>()
        };
        let mut nodes: std::collections::HashMap<_, _> = square(21, 40.0, -74.0)
            .into_iter()
            .chain(square(31, 40.001, -73.999))
            .chain(square(41, 40.0025, -73.9975))
            .collect();
        // Node 23 is 200's far corner, inside 201.
        nodes.get_mut(&NodeId(23)).unwrap().tags = Tags::from([("note", "keep me")]);
        let way = |id: i64, nodes: &[i64], tags: &[(&str, &str)]| {
            (
                WayId(id),
                OsmWay {
                    id: WayId(id),
                    nodes: NodeId::from_raw_vec(nodes),
                    version: 1,
                    tags: Tags::from(tags),
                },
            )
        };
        let data = OsmData {
            nodes,
            ways: std::collections::HashMap::from([
                way(200, &[21, 22, 23, 24, 21], &[("building", "yes")]),
                way(
                    201,
                    &[31, 32, 33, 34, 31],
                    &[("building", "yes"), ("name", "Annex")],
                ),
                // Overlaps 201 only.
                way(202, &[41, 42, 43, 44, 41], &[("building", "yes")]),
            ]),
            relations: Vec::new(),
            bounds: Vec::new(),
        };
        let layer_id = LayerId(1);
        let mut layers = LayerManager::new();
        layers.add_layer(Box::new(OsmLayer::new_with_data(
            layer_id,
            "Squares".to_string(),
            std::sync::Arc::new(data),
        )));
        Net {
            layers,
            layer_id,
            clipboards: Clipboards::default(),
        }
    }

    #[test]
    fn join_unites_every_selected_overlapping_closed_way() {
        let mut n = overlapping_squares();
        // 202 overlaps only 201, so 200 and 202 unite through it.
        let all = n.ways(&[200, 202, 201]);
        assert!(n.applicable(&all).contains(&"join"));
        let out = n.run("join", &all).unwrap();
        assert_eq!(out.select, Some(n.ways(&[200])));
        let nodes = n.editable().way_node_ids(WayId(200)).unwrap();
        assert_eq!(nodes.first(), nodes.last());
        // 200 and 201 give 6 corners and 2 crossings; 201's corner inside
        // 202 drops off, and 202 adds 3 corners and 2 crossings: 12, closed.
        assert_eq!(nodes.len(), 13);
        assert!(n.editable().way_node_ids(WayId(201)).is_none());
        assert!(n.editable().way_node_ids(WayId(202)).is_none());

        // A way that overlaps none of the others is not joined in.
        let n = overlapping_squares();
        assert!(!n.applicable(&n.ways(&[200, 202])).contains(&"join"));
    }

    #[test]
    fn join_unites_two_overlapping_closed_ways_into_the_first() {
        let mut n = overlapping_squares();
        let both = n.ways(&[200, 201]);
        assert!(n.applicable(&both).contains(&"join"));
        let out = n.run("join", &both).unwrap();
        assert_eq!(out.select, Some(n.ways(&[200])));

        let nodes = n.editable().way_node_ids(WayId(200)).unwrap();
        // Six corners and two crossings, closed.
        assert_eq!(nodes.len(), 9);
        assert_eq!(nodes.first(), nodes.last());
        assert!(n.editable().way_node_ids(WayId(201)).is_none());
        assert_eq!(
            n.tags_of(FeatureKind::Way, 200),
            pairs(&[("building", "yes"), ("name", "Annex")])
        );
        // Each way's corner inside the other is off the outline (23, 31);
        // the untagged one is deleted, the tagged one stays on the map.
        for inside in [NodeId(23), NodeId(31)] {
            assert!(!nodes.contains(&inside));
        }
        assert!(n.editable().node_lat_lon(NodeId(31)).is_none());
        assert!(n.editable().node_lat_lon(NodeId(23)).is_some());
        // The far corners stay.
        for outside in [NodeId(21), NodeId(33)] {
            assert!(nodes.contains(&outside));
        }

        let ops = edit_of(&out).1.to_vec();
        let mut failures = Vec::new();
        let layer_id = n.layer_id;
        let layer = n.layers.find_layer_mut(layer_id).unwrap();
        osm_gpui::edit_ops::replay(&ops, false, layer.as_editable_mut().unwrap(), &mut failures);
        assert!(failures.is_empty(), "{failures:?}");
        assert_eq!(n.editable().way_node_ids(WayId(200)).unwrap().len(), 5);
        assert!(n.editable().way_node_ids(WayId(201)).is_some());
    }

    #[test]
    fn replace_geometry_gives_the_server_way_the_new_ways_shape() {
        let mut n = overlapping_squares();
        // Both are server ways, so the first selected keeps its identity.
        let both = n.ways(&[200, 201]);
        assert!(n.applicable(&both).contains(&"replace_geometry"));
        let out = n.run("replace_geometry", &both).unwrap();
        assert_eq!(out.select, Some(n.ways(&[200])));
        // 200 (server id) keeps its id and takes 201's nodes and tags it lacked.
        assert_eq!(
            n.editable().way_node_ids(WayId(200)),
            Some(NodeId::from_raw_vec(&[31, 32, 33, 34, 31]))
        );
        assert!(n.editable().way_node_ids(WayId(201)).is_none());
        assert_eq!(
            n.tags_of(FeatureKind::Way, 200),
            pairs(&[("building", "yes"), ("name", "Annex")])
        );
        // 200's old corners are gone, except the tagged one.
        assert!(n.editable().node_lat_lon(NodeId(21)).is_none());
        assert!(n.editable().node_lat_lon(NodeId(23)).is_some());

        let ops = edit_of(&out).1.to_vec();
        let mut failures = Vec::new();
        let layer_id = n.layer_id;
        let layer = n.layers.find_layer_mut(layer_id).unwrap();
        osm_gpui::edit_ops::replay(&ops, false, layer.as_editable_mut().unwrap(), &mut failures);
        assert!(failures.is_empty(), "{failures:?}");
        assert_eq!(n.editable().way_node_ids(WayId(200)).unwrap().len(), 5);
        assert!(n.editable().way_node_ids(WayId(201)).is_some());
    }

    #[test]
    fn join_of_overlapping_ways_with_conflicting_tags_changes_nothing() {
        let mut n = overlapping_squares();
        n.tag(FeatureKind::Way, 200, "name", "Main");
        let Err(err) = n.run("join", &n.ways(&[200, 201])) else {
            panic!("conflicting tags should refuse");
        };
        assert!(err.contains("name"), "{err}");
        assert_eq!(n.editable().way_node_ids(WayId(200)).unwrap().len(), 5);
        assert!(n.editable().way_node_ids(WayId(201)).is_some());
    }

    #[test]
    fn replace_geometry_needs_two_ways_of_the_same_kind() {
        let n = net();
        // An open and a closed way, and a single way, are not offered.
        assert!(!n
            .applicable(&n.ways(&[100, 108]))
            .contains(&"replace_geometry"));
        assert!(!n.applicable(&n.ways(&[100])).contains(&"replace_geometry"));
        assert!(n
            .applicable(&n.ways(&[100, 102]))
            .contains(&"replace_geometry"));
    }

    #[test]
    fn join_chains_the_ways_unions_tags_and_leaves_the_result_selected() {
        let mut n = net();
        let out = n.run("join", &n.ways(&[100, 101])).unwrap();
        assert_eq!(out.status, "Joined 2 ways");
        assert_eq!(out.select, Some(n.ways(&[100])));
        assert!(!out.clear_selection);
        assert_eq!(
            n.editable().way_node_ids(WayId(100)),
            Some(vec![NodeId(1), NodeId(2), NodeId(3), NodeId(4), NodeId(5)])
        );
        assert_eq!(n.editable().way_node_ids(WayId(101)), None);
        let tags = n
            .editable()
            .feature_tags(&n.feature(FeatureKind::Way, 100))
            .unwrap();
        assert!(tags.is("name", "Main"));
        assert!(tags.is("highway", "residential"));

        // Marked modified, and the upload diff sees the survivor as changed
        // and the other way as deleted (nodes are untouched).
        assert!(n.layer().is_modified());
        assert_eq!(n.layer().diff_for_upload().counts(), (0, 1, 1));
        let (label, ops) = edit_of(&out);
        assert_eq!(label, &EditLabel::Text("Joined 2 ways".into()));
        assert_eq!(shape(ops), ["way_nodes", "tag", "remove"]);
    }

    #[test]
    fn join_keeps_the_first_selected_when_several_are_server_ways() {
        let mut n = net();
        n.run("join", &n.ways(&[101, 100])).unwrap();
        assert_eq!(
            n.editable().way_node_ids(WayId(101)),
            Some(vec![NodeId(1), NodeId(2), NodeId(3), NodeId(4), NodeId(5)])
        );
        assert_eq!(n.editable().way_node_ids(WayId(100)), None);
    }

    #[test]
    fn join_refuses_conflicting_tags_naming_the_key() {
        let mut n = net();
        let Err(message) = n.run("join", &n.ways(&[101, 105])) else {
            panic!("expected a refusal");
        };
        assert_eq!(
            message,
            "Can't join: the ways have different values for 'name'"
        );
        assert!(!n.layer().is_modified());
    }

    #[test]
    fn join_points_a_removed_members_relation_at_the_survivor() {
        let mut n = net();
        // 102 (a member of relation 900) would be deleted: 101 is first and
        // both are server ways. 101 isn't in the relation, so 102's
        // membership is re-pointed at it.
        let out = n.run("join", &n.ways(&[101, 102])).unwrap();
        assert_eq!(n.members(), members_of(&[(101, ""), (7, "stop")]));
        assert_eq!(
            n.editable().way_node_ids(WayId(101)),
            Some(vec![NodeId(3), NodeId(4), NodeId(5), NodeId(6)])
        );
        assert_eq!(n.layer().diff_for_upload().counts(), (0, 2, 1));
        let (_, ops) = edit_of(&out);
        assert_eq!(shape(ops), ["way_nodes", "members", "remove"]);
        assert!(matches!(
            ops[1],
            EditOp::SetRelationMembers {
                id: RelationId(900),
                ..
            }
        ));
        // Selected the other way round, the member way survives untouched.
        let mut n = net();
        assert!(n.run("join", &n.ways(&[102, 101])).is_ok());
        assert_eq!(
            n.editable().way_node_ids(WayId(102)),
            Some(vec![NodeId(3), NodeId(4), NodeId(5), NodeId(6)])
        );
        assert_eq!(n.relation_edits(), 0);
    }

    #[test]
    fn join_drops_the_removed_way_when_the_survivor_is_a_member_with_the_same_role() {
        use MemberType::Way;
        let mut n = net_with(relation_900(
            "route",
            &[(Way, 100, "forward"), (Way, 101, "forward"), (Way, 102, "")],
        ));
        n.run("join", &n.ways(&[100, 101])).unwrap();
        assert_eq!(n.members(), members_of(&[(100, "forward"), (102, "")]));
    }

    #[test]
    fn join_refuses_different_roles_and_restrictions_and_changes_nothing() {
        use MemberType::{Node, Way};
        let mut n = net_with(relation_900(
            "route",
            &[(Way, 100, "forward"), (Way, 101, "backward")],
        ));
        let Err(message) = n.run("join", &n.ways(&[100, 101])) else {
            panic!("expected a refusal");
        };
        assert_eq!(
            message,
            "Can't join: way 101 has a different role in relation 900 than the way it would be joined into"
        );
        assert!(!n.layer().is_modified());
        assert_eq!(
            n.editable().way_node_ids(WayId(101)),
            Some(vec![NodeId(3), NodeId(4), NodeId(5)])
        );

        let mut n = net_with(relation_900(
            "restriction",
            &[(Way, 100, "from"), (Node, 3, "via"), (Way, 101, "to")],
        ));
        let Err(message) = n.run("join", &n.ways(&[100, 101])) else {
            panic!("expected a refusal");
        };
        assert_eq!(
            message,
            "Can't join: way 101 is part of turn restriction 900"
        );
        assert!(!n.layer().is_modified());
    }

    #[test]
    fn join_refuses_to_reverse_a_oneway() {
        let mut n = net();
        let Err(message) = n.run("join", &n.ways(&[106, 107])) else {
            panic!("expected a refusal");
        };
        assert!(message.contains("depend on its direction"), "{message}");
        assert!(!n.layer().is_modified());
    }

    #[test]
    fn separate_gives_the_other_way_a_new_untagged_node_at_the_same_spot() {
        let mut n = net();
        let node4 = n.feature(FeatureKind::Node, 4);
        let out = n.run("separate", &[node4]).unwrap();
        assert_eq!(out.status, "Separated a node into 2 copies");
        // The node stays selected: no selection change requested.
        assert!(out.select.is_none() && !out.clear_selection);

        // Way 101 keeps node 4; 103 got a new negative node.
        assert_eq!(
            n.editable().way_node_ids(WayId(101)),
            Some(vec![NodeId(3), NodeId(4), NodeId(5)])
        );
        let moved = n.editable().way_node_ids(WayId(103)).unwrap();
        assert_eq!((moved[0], moved[2]), (NodeId(8), NodeId(9)));
        let new_id = moved[1];
        assert!(new_id < NodeId(0));
        assert_eq!(
            n.editable().node_lat_lon(new_id),
            n.editable().node_lat_lon(NodeId(4))
        );
        assert!(n
            .editable()
            .feature_tags(&n.feature(FeatureKind::Node, new_id.get()))
            .unwrap()
            .is_empty());
        assert_eq!(
            n.editable().feature_tags(&node4).unwrap(),
            Tags::from([("highway", "crossing")])
        );

        // One new node and one changed way show up in the upload diff.
        assert!(n.layer().is_modified());
        assert_eq!(n.layer().diff_for_upload().counts(), (1, 1, 0));
        assert_eq!(shape(edit_of(&out).1), ["put", "way_nodes"]);

        // Nothing left to separate.
        assert!(n.run("separate", &[node4]).is_err());
        assert!(!n.applicable(&[node4]).contains(&"separate"));
    }

    #[test]
    fn separate_with_a_way_selected_detaches_only_that_way() {
        let mut n = net();
        let sel = [
            n.feature(FeatureKind::Node, 4),
            n.feature(FeatureKind::Way, 101),
        ];
        n.run("separate", &sel).unwrap();
        // 103 keeps the original this time; 101 got the new node.
        assert_eq!(
            n.editable().way_node_ids(WayId(103)),
            Some(vec![NodeId(8), NodeId(4), NodeId(9)])
        );
        let nodes = n.editable().way_node_ids(WayId(101)).unwrap();
        assert!(nodes[1] < NodeId(0) && nodes[0] == NodeId(3) && nodes[2] == NodeId(5));
    }

    impl Net {
        fn tag(&mut self, kind: FeatureKind, id: i64, key: &str, value: &str) {
            self.layers
                .find_layer_mut(self.layer_id)
                .unwrap()
                .as_editable_mut()
                .unwrap()
                .set_tag(kind, id, key, value)
                .unwrap();
        }
        fn tags_of(&self, kind: FeatureKind, id: i64) -> Vec<(String, String)> {
            self.editable()
                .feature_tags(&self.feature(kind, id))
                .unwrap()
                .to_sorted_vec()
        }
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn extract_moves_poi_tags_onto_a_new_node_inside_the_building() {
        let mut n = net();
        for (k, v) in [
            ("shop", "bakery"),
            ("name", "Bread"),
            ("addr:housenumber", "5"),
        ] {
            n.tag(FeatureKind::Way, 108, k, v);
        }
        let ring = n.ways(&[108]);
        assert!(n.applicable(&ring).contains(&"extract"));

        let out = n.run("extract", &ring).unwrap();
        assert_eq!(out.status, "Extracted 1 point from a way");
        let new = out.select.as_ref().unwrap()[0];
        assert!(new.kind == FeatureKind::Node && new.id < 0);
        assert!(out.clear_selection);

        assert_eq!(
            n.tags_of(FeatureKind::Way, 108),
            pairs(&[("addr:housenumber", "5"), ("building", "yes")])
        );
        assert_eq!(
            n.tags_of(FeatureKind::Node, new.id),
            pairs(&[("name", "Bread"), ("shop", "bakery")])
        );
        // Inside the ring's bounding box.
        let LatLon { lat, lon } = n.editable().node_lat_lon(NodeId(new.id)).unwrap();
        let pts: Vec<_> = [14, 15, 16]
            .iter()
            .map(|&i| n.editable().node_lat_lon(NodeId(i)).unwrap())
            .collect();
        let range = |f: fn(&LatLon) -> f64| {
            let v: Vec<f64> = pts.iter().map(f).collect();
            (
                v.iter().cloned().fold(f64::MAX, f64::min),
                v.iter().cloned().fold(f64::MIN, f64::max),
            )
        };
        let (la, lb) = range(|p| p.lat);
        let (oa, ob) = range(|p| p.lon);
        assert!((la..=lb).contains(&lat) && (oa..=ob).contains(&lon));

        // Nothing left to extract.
        assert!(!n.applicable(&ring).contains(&"extract"));
        assert!(n.run("extract", &ring).is_err());
        // Open ways never qualify.
        assert!(!n.applicable(&n.ways(&[100])).contains(&"extract"));

        let shape = shape(edit_of(&out).1);
        assert_eq!(shape[0], "put");
        assert!(shape[1..].iter().all(|name| *name == "tag"));
    }

    #[test]
    fn reverse_flips_direction_tags_in_the_same_undo_step() {
        let mut n = net();
        n.tag(FeatureKind::Way, 106, "lanes:forward", "2");
        n.tag(FeatureKind::Way, 106, "incline", "8%");
        let out = n.run("reverse", &n.ways(&[106])).unwrap();
        assert_eq!(
            n.editable().way_node_ids(WayId(106)),
            Some(vec![NodeId(12), NodeId(11)])
        );
        // oneway=yes stays; the direction-relative tags flip.
        assert_eq!(
            n.tags_of(FeatureKind::Way, 106),
            pairs(&[
                ("highway", "residential"),
                ("incline", "-8%"),
                ("lanes:backward", "2"),
                ("oneway", "yes"),
            ])
        );
        let (label, ops) = edit_of(&out);
        assert_eq!(label, &EditLabel::Reversed(1));
        // The node order, then the three tag flips, in one step.
        assert_eq!(shape(ops), ["reverse", "tag", "tag", "tag"]);
        assert_eq!(n.layer().diff_for_upload().counts(), (0, 1, 0));
    }

    impl Net {
        fn nudge(&mut self, node: i64, lat: f64, lon: f64) {
            self.layers
                .find_layer_mut(self.layer_id)
                .unwrap()
                .as_editable_mut()
                .unwrap()
                .commit_node_moves(&[(NodeId(node), LatLon::new(lat, lon))])
                .unwrap();
        }
    }

    /// A dragged node is only previewed until release, so the join must use
    /// the drop point, not the node's stored position (which projects onto
    /// an end of the segment and looked like a merge into a way node).
    #[test]
    fn join_node_into_way_uses_the_drop_point_not_the_stored_position() {
        let mut n = net();
        let layer_id = n.layer_id;
        let way = 100;
        let ids = n.editable().way_node_ids(WayId(way)).unwrap();
        let a = n.editable().node_lat_lon(ids[0]).unwrap();
        let b = n.editable().node_lat_lon(ids[1]).unwrap();
        let mid = LatLon::new((a.lat + b.lat) / 2.0, (a.lon + b.lon) / 2.0);
        // A node far from the way, as it is stored while being dragged.
        let node = n
            .editable_mut()
            .create_node(LatLon::new(a.lat + 1.0, a.lon + 1.0), None)
            .unwrap();
        let actions = join_node_into_way(
            n.editable_mut(),
            layer_id,
            node,
            WayId(way),
            Some(0),
            Some(mid),
        )
        .unwrap();
        assert_eq!(actions.len(), 2);
        let after = n.editable().way_node_ids(WayId(way)).unwrap();
        assert_eq!(after[1], node);
        let at = n.editable().node_lat_lon(node).unwrap();
        assert!((at.lat - mid.lat).abs() < 1e-9 && (at.lon - mid.lon).abs() < 1e-9);
    }

    impl Net {
        fn editable_mut(&mut self) -> &mut dyn EditableLayer {
            self.layers
                .find_layer_mut(self.layer_id)
                .unwrap()
                .as_editable_mut()
                .unwrap()
        }
        fn nodes(&self, ids: &[i64]) -> Vec<FeatureRef> {
            ids.iter()
                .map(|&id| self.feature(FeatureKind::Node, id))
                .collect()
        }
    }

    fn feature_list(n: &Net, list: &[(FeatureKind, i64)]) -> Vec<FeatureRef> {
        list.iter().map(|&(k, id)| n.feature(k, id)).collect()
    }

    #[test]
    fn copy_remembers_the_tags_of_exactly_one_tagged_feature() {
        let mut n = net();
        assert_eq!(n.clipboards.tags, Tags::new());
        let out = n.run("copy_tags", &n.ways(&[101])).unwrap();
        assert_eq!(out.status, "Copied 2 tags");
        assert!(out.undo.is_none() && out.select.is_none() && !out.clear_selection);
        assert_eq!(
            n.clipboards.tags,
            Tags::from(&[("highway", "residential"), ("name", "Main")])
        );
        // Copying changes no data.
        assert!(!n.layer().is_modified());

        // One tag reads "1 tag"; more than one feature, or one without
        // tags, copy nothing and leave the clipboard alone.
        let single = n
            .run("copy_tags", &[n.feature(FeatureKind::Way, 103)])
            .unwrap();
        assert_eq!(single.status, "Copied 1 tag");
        assert!(n.run("copy_tags", &n.ways(&[100, 101])).is_err());
        assert!(n.run("copy_tags", &n.nodes(&[1])).is_err());
        assert!(n.run("copy_tags", &[]).is_err());
        assert_eq!(n.clipboards.tags, Tags::from(&[("highway", "footway")]));
        assert!(n.applicable(&n.ways(&[101])).contains(&"copy_tags"));
        assert!(!n.applicable(&n.ways(&[100, 101])).contains(&"copy_tags"));
        assert!(!n.applicable(&n.nodes(&[1])).contains(&"copy_tags"));
        assert!(n.applicable(&n.nodes(&[4])).contains(&"copy_tags"));
    }

    #[test]
    fn paste_overwrites_copied_keys_keeps_others_and_is_one_set_tags_step() {
        let mut n = net();
        n.run("copy_tags", &n.ways(&[101])).unwrap();
        // Way 103 is a footway; node 8 has no tags; node 4 is a crossing.
        let targets = feature_list(
            &n,
            &[
                (FeatureKind::Way, 103),
                (FeatureKind::Node, 8),
                (FeatureKind::Node, 4),
            ],
        );
        let out = n.run("paste_tags", &targets).unwrap();
        assert_eq!(out.status, "Pasted 2 tags onto 3 features");
        assert_eq!(
            n.tags_of(FeatureKind::Way, 103),
            pairs(&[("highway", "residential"), ("name", "Main")])
        );
        assert_eq!(
            n.tags_of(FeatureKind::Node, 8),
            pairs(&[("highway", "residential"), ("name", "Main")])
        );
        // The crossing's own `highway` is overwritten; nothing else it had
        // is lost (it had nothing else).
        assert_eq!(
            n.tags_of(FeatureKind::Node, 4),
            pairs(&[("highway", "residential"), ("name", "Main")])
        );
        // Untouched features stay as they were.
        assert_eq!(
            n.tags_of(FeatureKind::Way, 100),
            pairs(&[("highway", "residential")])
        );
        let (label, ops) = edit_of(&out);
        // Way 103: 2 (highway overwritten, name added); node 8: 2; node 4: 2.
        assert_eq!(label, &EditLabel::ChangedTags(6));
        assert_eq!(shape(ops), ["tag"; 6]);
        let overwrite = ops
            .iter()
            .find_map(|op| match op {
                EditOp::SetTag {
                    kind: FeatureKind::Way,
                    id: 103,
                    key,
                    before,
                    after,
                } if key == "highway" => Some((before, after)),
                _ => None,
            })
            .unwrap();
        assert_eq!(overwrite.0.as_deref(), Some("footway"));
        assert_eq!(overwrite.1.as_deref(), Some("residential"));
        // Ways modified: 103 (tags); nodes: 8 and 4 (tags).
        assert_eq!(n.layer().diff_for_upload().counts(), (0, 3, 0));

        // Nothing left to change.
        assert_eq!(
            n.run("paste_tags", &targets).err().as_deref(),
            Some("The selected features already have the copied tags")
        );
    }

    #[test]
    fn paste_counts_only_features_that_changed() {
        let mut n = net();
        n.run("copy_tags", &n.ways(&[101])).unwrap();
        // Way 100 already has highway=residential: only `name` is new.
        // Way 101 is the source and has both.
        let out = n.run("paste_tags", &n.ways(&[100, 101])).unwrap();
        assert_eq!(out.status, "Pasted 2 tags onto 1 feature");
        assert_eq!(shape(edit_of(&out).1), ["tag"]);
    }

    #[test]
    fn paste_needs_a_clipboard_and_something_selected() {
        let mut n = net();
        let sel = n.ways(&[100]);
        assert!(!n.applicable(&sel).contains(&"paste_tags"));
        assert_eq!(
            n.run("paste_tags", &sel).err().as_deref(),
            Some("Copy a feature's tags first, then select what to paste them onto")
        );
        n.run("copy_tags", &n.ways(&[101])).unwrap();
        assert!(n.applicable(&sel).contains(&"paste_tags"));
        assert!(n.applicable(&n.nodes(&[1, 2])).contains(&"paste_tags"));
        assert!(!n.applicable(&[]).contains(&"paste_tags"));
        // Features of another layer are not pasted onto.
        let elsewhere = FeatureRef {
            layer_id: LayerId(99),
            kind: FeatureKind::Way,
            id: 100,
        };
        assert!(!n.applicable(&[elsewhere]).contains(&"paste_tags"));
    }

    #[test]
    fn shortcut_labels_show_modifier_symbols() {
        assert_eq!(display_shortcut_for("cmd-shift-c", true), "⇧⌘C");
        assert_eq!(display_shortcut_for("cmd-alt-ctrl-z", true), "⌃⌥⌘Z");
        assert_eq!(display_shortcut_for("cmd--", true), "⌘-");
        assert_eq!(display_shortcut_for("secondary-shift-c", true), "⇧⌘C");
        assert_eq!(display_shortcut_for("q", true), "Q");
        assert_eq!(display_shortcut_for("backspace", true), "⌫");
    }

    #[test]
    fn shortcut_labels_are_spelled_out_off_macos() {
        assert_eq!(
            display_shortcut_for("secondary-shift-c", false),
            "Ctrl+Shift+C"
        );
        assert_eq!(display_shortcut_for("secondary--", false), "Ctrl+-");
        assert_eq!(display_shortcut_for("ctrl-alt-z", false), "Ctrl+Alt+Z");
        assert_eq!(display_shortcut_for("cmd-j", false), "Win+J");
        assert_eq!(display_shortcut_for("q", false), "Q");
    }

    #[test]
    fn split_is_offered_for_an_interior_node_or_two_ring_nodes() {
        let n = net();
        assert!(n.applicable(&n.nodes(&[4])).contains(&"split"));
        assert!(n.applicable(&n.nodes(&[2])).contains(&"split"));
        // Node 4 with a way that uses it, or one that doesn't.
        let with_way = [
            n.feature(FeatureKind::Node, 4),
            n.feature(FeatureKind::Way, 103),
        ];
        assert!(n.applicable(&with_way).contains(&"split"));
        let unrelated = [
            n.feature(FeatureKind::Node, 4),
            n.feature(FeatureKind::Way, 100),
        ];
        assert!(!n.applicable(&unrelated).contains(&"split"));
        // End nodes, a node on no way, nothing at all.
        assert!(!n.applicable(&n.nodes(&[1])).contains(&"split"));
        assert!(!n.applicable(&n.nodes(&[7])).contains(&"split"));
        assert!(!n.applicable(&[]).contains(&"split"));
        // Several nodes of an open way split it into several parts (an end
        // node among them is ignored); of a ring they are fine, and one
        // ring node alone only turns the ring so it starts there.
        assert!(n.applicable(&n.nodes(&[2, 3])).contains(&"split"));
        assert!(n.applicable(&n.nodes(&[14, 16])).contains(&"split"));
        assert!(!n.applicable(&n.nodes(&[14])).contains(&"split"));
        assert!(!n.applicable(&n.ways(&[100])).contains(&"split"));
    }

    #[test]
    fn split_at_a_shared_node_splits_every_way_and_copies_tags() {
        let mut n = net();
        let out = n.run("split", &n.nodes(&[4])).unwrap();
        assert_eq!(out.status, "Split 2 ways");
        assert!(out.select.is_none() && !out.clear_selection);
        // Equal halves: the originals keep their first part.
        assert_eq!(
            n.editable().way_node_ids(WayId(101)),
            Some(vec![NodeId(3), NodeId(4)])
        );
        assert_eq!(
            n.editable().way_node_ids(WayId(103)),
            Some(vec![NodeId(8), NodeId(4)])
        );
        // The new ways (negative ids) take the rest, and everything still
        // meets at node 4.
        let users = n.editable().ways_using_node(NodeId(4));
        let new: Vec<WayId> = users.iter().copied().filter(|&id| id < WayId(0)).collect();
        assert_eq!(new.len(), 2);
        assert_eq!(users.len(), 4);
        let mut rests: Vec<Vec<NodeId>> = new
            .iter()
            .map(|&id| n.editable().way_node_ids(id).unwrap())
            .collect();
        rests.sort();
        assert_eq!(
            rests,
            vec![vec![NodeId(4), NodeId(5)], vec![NodeId(4), NodeId(9)]]
        );
        // Each new way carries a copy of its original's tags.
        let tags_of_new: Vec<Vec<(String, String)>> = new
            .iter()
            .map(|&id| n.tags_of(FeatureKind::Way, id.get()))
            .collect();
        assert!(tags_of_new.contains(&pairs(&[("highway", "residential"), ("name", "Main")])));
        assert!(tags_of_new.contains(&pairs(&[("highway", "footway")])));
        // The node itself is untouched.
        assert_eq!(
            n.tags_of(FeatureKind::Node, 4),
            pairs(&[("highway", "crossing")])
        );

        // Two new ways, two modified ones.
        assert_eq!(n.layer().diff_for_upload().counts(), (2, 2, 0));
        let (label, ops) = edit_of(&out);
        assert_eq!(label, &EditLabel::Text("Split 2 ways".into()));
        assert_eq!(shape(ops), ["put", "way_nodes", "put", "way_nodes"]);
    }

    #[test]
    fn split_with_a_way_selected_splits_only_that_way() {
        let mut n = net();
        let sel = [
            n.feature(FeatureKind::Node, 4),
            n.feature(FeatureKind::Way, 103),
        ];
        let out = n.run("split", &sel).unwrap();
        assert_eq!(out.status, "Split 1 way");
        assert_eq!(
            n.editable().way_node_ids(WayId(101)),
            Some(vec![NodeId(3), NodeId(4), NodeId(5)])
        );
        assert_eq!(
            n.editable().way_node_ids(WayId(103)),
            Some(vec![NodeId(8), NodeId(4)])
        );
        assert_eq!(n.layer().diff_for_upload().counts(), (1, 1, 0));
    }

    #[test]
    fn split_keeps_the_longer_part_in_the_original() {
        let mut n = net();
        // Make way 100 longer: [1,2,3,4,5]-ish by pointing it at more nodes.
        n.editable_mut()
            .set_way_nodes(
                WayId(100),
                vec![NodeId(1), NodeId(2), NodeId(3), NodeId(9), NodeId(10)],
            )
            .unwrap();
        n.run("split", &n.nodes(&[2])).unwrap();
        assert_eq!(
            n.editable().way_node_ids(WayId(100)),
            Some(vec![NodeId(2), NodeId(3), NodeId(9), NodeId(10)])
        );
        let new = n.editable().ways_using_node(NodeId(1))[0];
        assert!(new < WayId(0));
        assert_eq!(
            n.editable().way_node_ids(new),
            Some(vec![NodeId(1), NodeId(2)])
        );
    }

    #[test]
    fn split_a_ring_at_two_nodes_makes_two_open_ways() {
        let mut n = net();
        let out = n.run("split", &n.nodes(&[16, 14])).unwrap();
        assert_eq!(out.status, "Split 1 way");
        // Ring [14,15,16,14]: arcs 14-15-16 (3 nodes) and 16-14 (2).
        assert_eq!(
            n.editable().way_node_ids(WayId(108)),
            Some(vec![NodeId(14), NodeId(15), NodeId(16)])
        );
        let new = n.editable().ways_using_node(NodeId(14));
        assert_eq!(new.len(), 2);
        assert_eq!(
            n.editable().way_node_ids(new[0]),
            Some(vec![NodeId(16), NodeId(14)])
        );
        assert_eq!(
            n.tags_of(FeatureKind::Way, new[0].get()),
            pairs(&[("building", "yes")])
        );
        assert_eq!(n.layer().diff_for_upload().counts(), (1, 1, 0));
    }

    /// A relation with id 900 and the given `type`, over the test network.
    fn relation_900(kind: &str, members: &[(MemberType, i64, &str)]) -> OsmRelation {
        OsmRelation {
            id: RelationId(900),
            version: 1,
            tags: Tags::from([("type", kind)]),
            members: members
                .iter()
                .map(|&(member_type, reference, role)| OsmMember {
                    member_type,
                    reference,
                    role: role.to_string(),
                })
                .collect(),
        }
    }

    /// The network with relation 900 replaced by `relation`.
    fn net_with(relation: OsmRelation) -> Net {
        net_with_relations(vec![relation])
    }

    fn net_with_relations(relations: Vec<OsmRelation>) -> Net {
        let mut data = test_support::network_data();
        data.relations = relations;
        let layer_id = LayerId(1);
        let layer = OsmLayer::new_with_data(layer_id, "Net".to_string(), std::sync::Arc::new(data));
        let mut layers = LayerManager::new();
        layers.add_layer(Box::new(layer));
        Net {
            layers,
            layer_id,
            clipboards: Clipboards::default(),
        }
    }

    impl Net {
        /// Relation 900's members as `(ref, role)`.
        fn members(&self) -> Vec<(i64, String)> {
            self.editable()
                .relation(RelationId(900))
                .unwrap()
                .members
                .iter()
                .map(|m| (m.reference, m.role.clone()))
                .collect()
        }
        /// Node 4 plus a way through it: split just that way there.
        fn at_4_in(&self, way: i64) -> Vec<FeatureRef> {
            vec![
                self.feature(FeatureKind::Node, 4),
                self.feature(FeatureKind::Way, way),
            ]
        }
        fn relation_edits(&self) -> usize {
            self.layer().diff_for_upload().modified_relations.len()
        }
    }

    fn members_of(list: &[(i64, &str)]) -> Vec<(i64, String)> {
        list.iter().map(|&(r, s)| (r, s.to_string())).collect()
    }

    /// The id of the one way created by a split (the only negative id).
    fn the_new_way(n: &Net) -> i64 {
        let ids: Vec<i64> = n
            .layer()
            .diff_for_upload()
            .created_ways
            .iter()
            .map(|w| w.id.get())
            .collect();
        assert_eq!(ids.len(), 1, "{ids:?}");
        ids[0]
    }

    #[test]
    fn split_adds_the_new_way_to_the_relation_next_to_the_original() {
        use MemberType::Way;
        // Way 101 [3,4,5] splits at 4 into [3,4] (kept) and [4,5] (new). Way
        // 100 ends at 3, way 102 starts at 5.
        let mut n = net_with(relation_900(
            "route",
            &[(Way, 100, ""), (Way, 101, "forward"), (Way, 102, "")],
        ));
        let out = n.run("split", &n.at_4_in(101)).unwrap();
        let new = the_new_way(&n);
        // The new half follows the original: it is the one that meets 102.
        assert_eq!(
            n.members(),
            members_of(&[(100, ""), (101, "forward"), (new, "forward"), (102, "")])
        );
        assert_eq!(n.relation_edits(), 1);

        // One undo step, with the relation change last.
        let (_, ops) = edit_of(&out);
        assert_eq!(shape(ops), ["put", "way_nodes", "members"]);
        assert!(matches!(
            &ops[2],
            EditOp::SetRelationMembers { id: RelationId(900), before, after }
                if before.len() == 3 && after.len() == 4
        ));
    }

    #[test]
    fn split_here_adds_a_node_and_the_chosen_part_keeps_the_original_way() {
        for (keep, original_len) in [(KeepHistory::First, 2), (KeepHistory::Second, 3)] {
            let mut n = net();
            // Way 101 is [3,4,5]; cut its first segment.
            let (a, b) = (
                n.editable().node_lat_lon(NodeId(3)).unwrap(),
                n.editable().node_lat_lon(NodeId(4)).unwrap(),
            );
            let mid = LatLon::new((a.lat + b.lat) / 2.0, (a.lon + b.lon) / 2.0);
            let layer_id = n.layer_id;
            let editable = n
                .layers
                .find_layer_mut(layer_id)
                .unwrap()
                .as_editable_mut()
                .unwrap();
            let (ops, label) = split_way_at(editable, layer_id, WayId(101), 0, mid, keep).unwrap();
            assert_eq!(label, "Split 1 way");
            assert!(!ops.is_empty());
            let kept = n.editable().way_node_ids(WayId(101)).unwrap();
            assert_eq!(kept.len(), original_len, "{keep:?}");
            let new = the_new_way(&n);
            let other = n.editable().way_node_ids(WayId(new)).unwrap();
            assert_eq!(kept.len() + other.len(), 5, "{keep:?}");
            // Both parts share the one new (negative id) node.
            let joint: Vec<&NodeId> = kept
                .iter()
                .filter(|id| id.get() < 0 && other.contains(id))
                .collect();
            assert_eq!(joint.len(), 1, "{keep:?}");
        }
    }

    #[test]
    fn split_here_refuses_a_closed_way_and_changes_nothing() {
        let mut n = net();
        let layer_id = n.layer_id;
        let editable = n
            .layers
            .find_layer_mut(layer_id)
            .unwrap()
            .as_editable_mut()
            .unwrap();
        let err = split_way_at(
            editable,
            layer_id,
            WayId(108),
            0,
            LatLon::new(0.0, 0.0),
            KeepHistory::First,
        );
        assert!(err.is_err());
        assert!(n.layer().diff_for_upload().created_ways.is_empty());
    }

    #[test]
    fn split_puts_the_new_way_before_the_original_when_the_route_runs_backwards() {
        use MemberType::Way;
        let mut n = net_with(relation_900(
            "route",
            &[(Way, 102, ""), (Way, 101, ""), (Way, 100, "")],
        ));
        n.run("split", &n.at_4_in(101)).unwrap();
        let new = the_new_way(&n);
        assert_eq!(
            n.members(),
            members_of(&[(102, ""), (new, ""), (101, ""), (100, "")])
        );
    }

    #[test]
    fn split_inserts_after_when_the_neighbours_do_not_say() {
        use MemberType::{Node, Way};
        let mut n = net_with(relation_900("route", &[(Node, 7, "stop"), (Way, 101, "")]));
        n.run("split", &n.at_4_in(101)).unwrap();
        let new = the_new_way(&n);
        assert_eq!(
            n.members(),
            members_of(&[(7, "stop"), (101, ""), (new, "")])
        );
        // Neighbours that touch neither half count for nothing either.
        let mut n = net_with(relation_900("route", &[(Way, 106, ""), (Way, 101, "")]));
        n.run("split", &n.at_4_in(101)).unwrap();
        let new = the_new_way(&n);
        assert_eq!(n.members(), members_of(&[(106, ""), (101, ""), (new, "")]));
    }

    #[test]
    fn splitting_two_ways_of_one_relation_adds_both_halves() {
        use MemberType::Way;
        let mut n = net_with(relation_900("route", &[(Way, 103, ""), (Way, 101, "")]));
        // Node 4 is shared by ways 101 [3,4,5] and 103 [8,4,9].
        n.run("split", &n.nodes(&[4])).unwrap();
        let members = n.members();
        assert_eq!(members.len(), 4);
        assert_eq!(members[0].0, 103);
        assert_eq!(members[2].0, 101);
        assert!(members[1].0 < 0 && members[3].0 < 0 && members[1].0 != members[3].0);
        assert_eq!(n.relation_edits(), 1);
    }

    #[test]
    fn split_of_a_restriction_keeps_only_the_half_touching_the_via_node() {
        use MemberType::{Node, Way};
        // Way 101 [3,4,5]; the restriction's via node 5 is on the new half.
        let mut n = net_with(relation_900(
            "restriction",
            &[(Way, 101, "from"), (Node, 5, "via"), (Way, 102, "to")],
        ));
        n.run("split", &n.at_4_in(101)).unwrap();
        let new = the_new_way(&n);
        assert_eq!(
            n.members(),
            members_of(&[(new, "from"), (5, "via"), (102, "to")])
        );

        // Via node 3 is on the original's half: the relation is untouched.
        let mut n = net_with(relation_900(
            "restriction",
            &[(Way, 101, "to"), (Node, 3, "via"), (Way, 100, "from")],
        ));
        let out = n.run("split", &n.at_4_in(101)).unwrap();
        assert_eq!(n.relation_edits(), 0);
        assert_eq!(
            shape(edit_of(&out).1),
            ["put", "way_nodes"],
            "no relation step"
        );
    }

    #[test]
    fn split_of_a_restriction_finds_the_via_way_end() {
        use MemberType::Way;
        // Via way 102 [5,6] meets way 101 at node 5.
        let mut n = net_with(relation_900(
            "restriction:hgv",
            &[(Way, 101, "from"), (Way, 102, "via"), (Way, 105, "to")],
        ));
        n.run("split", &n.at_4_in(101)).unwrap();
        let new = the_new_way(&n);
        assert_eq!(n.members()[0], (new, "from".to_string()));
        assert_eq!(n.members().len(), 3);
    }

    #[test]
    fn split_refuses_a_restriction_whose_via_is_unknown_and_changes_nothing() {
        use MemberType::{Node, Way};
        for members in [
            // No via member.
            vec![(Way, 101, "from"), (Way, 102, "to")],
            // A via node that isn't on the way.
            vec![(Way, 101, "from"), (Node, 7, "via"), (Way, 102, "to")],
        ] {
            let mut n = net_with(relation_900("restriction", &members));
            let before = n.layer().diff_for_upload().counts();
            let Err(message) = n.run("split", &n.at_4_in(101)) else {
                panic!("expected a refusal");
            };
            assert_eq!(
                message,
                "Can't split: can't tell which part of way 101 belongs in turn restriction 900"
            );
            assert_eq!(n.layer().diff_for_upload().counts(), before);
            assert_eq!(
                n.editable().way_node_ids(WayId(101)),
                Some(vec![NodeId(3), NodeId(4), NodeId(5)])
            );
            assert!(!n.layer().is_modified());
        }
    }

    #[test]
    fn splitting_a_closed_multipolygon_member_keeps_both_halves_with_the_role() {
        use MemberType::Way;
        // Ring 108 [14,15,16,14] split at 16 and 14.
        let mut n = net_with(relation_900(
            "multipolygon",
            &[(Way, 100, "inner"), (Way, 108, "outer")],
        ));
        n.run("split", &n.nodes(&[16, 14])).unwrap();
        let new = the_new_way(&n);
        assert_eq!(
            n.members(),
            members_of(&[(100, "inner"), (108, "outer"), (new, "outer")])
        );
    }

    #[test]
    fn split_explains_when_inapplicable() {
        let mut n = net();
        let Err(message) = n.run("split", &n.nodes(&[1])) else {
            panic!("expected a refusal");
        };
        assert_eq!(
            message,
            "Select one or more nodes inside a way (two or more nodes of a closed way) to split it"
        );
        assert!(!n.layer().is_modified());
    }

    #[test]
    fn merge_is_offered_for_two_or_more_nodes() {
        let n = net();
        assert!(n.applicable(&n.nodes(&[1, 2])).contains(&"merge"));
        assert!(n.applicable(&n.nodes(&[1, 2, 3])).contains(&"merge"));
        assert!(!n.applicable(&n.nodes(&[1])).contains(&"merge"));
        assert!(!n.applicable(&n.nodes(&[1, 1])).contains(&"merge"));
        assert!(!n.applicable(&n.ways(&[100, 101])).contains(&"merge"));
        assert!(!n.applicable(&[]).contains(&"merge"));
    }

    #[test]
    fn merge_rewrites_ways_unions_tags_and_deletes_the_other_nodes() {
        let mut n = net();
        // Node 4 (a crossing) merged into the untagged node 8, selected first.
        let out = n.run("merge", &n.nodes(&[8, 4])).unwrap();
        assert_eq!(out.status, "Merged 2 nodes");
        assert_eq!(out.select, Some(n.nodes(&[8])));
        // 101 now passes through 8; 103 would have had 8 twice in a row.
        assert_eq!(
            n.editable().way_node_ids(WayId(101)),
            Some(vec![NodeId(3), NodeId(8), NodeId(5)])
        );
        assert_eq!(
            n.editable().way_node_ids(WayId(103)),
            Some(vec![NodeId(8), NodeId(9)])
        );
        assert_eq!(n.editable().node_lat_lon(NodeId(4)), None);
        // The survivor keeps its place and picks up the crossing tag.
        assert_eq!(
            n.tags_of(FeatureKind::Node, 8),
            pairs(&[("highway", "crossing")])
        );
        assert_eq!(
            n.editable().node_lat_lon(NodeId(8)),
            Some(LatLon::new(40.0 + 0.0 * 0.001, -74.0 + 8.0 * 0.001))
        );

        // Node 4 deleted; node 8 (tag) and ways 101 and 103 modified.
        assert_eq!(n.layer().diff_for_upload().counts(), (0, 3, 1));
        let (label, ops) = edit_of(&out);
        assert_eq!(label, &EditLabel::Text("Merged 2 nodes".into()));
        assert_eq!(shape(ops), ["tag", "way_nodes", "way_nodes", "remove"]);
    }

    #[test]
    fn merge_keeps_the_server_node_over_a_new_one() {
        let mut n = net();
        let fresh = n
            .layers
            .find_layer_mut(n.layer_id)
            .unwrap()
            .as_editable_mut()
            .unwrap()
            .create_node(LatLon::new(40.5, -74.5), None)
            .unwrap();
        assert!(fresh < NodeId(0));
        // The new node is selected first but node 6 is on the server.
        let out = n.run("merge", &n.nodes(&[fresh.get(), 6])).unwrap();
        assert_eq!(out.select, Some(n.nodes(&[6])));
        assert_eq!(n.editable().node_lat_lon(fresh), None);
        // Merging into an existing node leaves no trace of the new one.
        assert_eq!(n.layer().diff_for_upload().counts(), (0, 0, 0));
    }

    #[test]
    fn merge_survivor_that_is_shared_joins_ways() {
        let mut n = net();
        // Ways 102 [5,6] and 105 [5,10]: merge their far ends, 6 and 10.
        n.run("merge", &n.nodes(&[6, 10])).unwrap();
        assert_eq!(
            n.editable().way_node_ids(WayId(105)),
            Some(vec![NodeId(5), NodeId(6)])
        );
        assert_eq!(
            n.editable().way_node_ids(WayId(102)),
            Some(vec![NodeId(5), NodeId(6)])
        );
        assert_eq!(n.layer().diff_for_upload().counts(), (0, 1, 1));
    }

    #[test]
    fn merge_refuses_conflicting_tags_naming_the_key() {
        let mut n = net();
        n.tag(FeatureKind::Node, 8, "highway", "bus_stop");
        let Err(message) = n.run("merge", &n.nodes(&[8, 4])) else {
            panic!("expected a refusal");
        };
        assert_eq!(
            message,
            "Can't merge: the nodes have different values for 'highway'"
        );
        assert_eq!(
            n.editable().way_node_ids(WayId(103)),
            Some(vec![NodeId(8), NodeId(4), NodeId(9)])
        );
    }

    #[test]
    fn merge_refuses_to_leave_a_way_with_one_node() {
        let mut n = net();
        let Err(message) = n.run("merge", &n.nodes(&[5, 10])) else {
            panic!("expected a refusal");
        };
        assert_eq!(
            message,
            "Can't merge: way 105 would be left with fewer than two distinct nodes"
        );
        assert!(!n.layer().is_modified());
    }

    #[test]
    fn merge_moves_a_relation_membership_to_the_survivor() {
        let mut n = net();
        // Node 7 is a "stop" in relation 900 (with way 102); with 6 selected
        // first, 7 is the one removed.
        let out = n.run("merge", &n.nodes(&[6, 7])).unwrap();
        assert_eq!(n.members(), members_of(&[(102, ""), (6, "stop")]));
        assert_eq!(n.editable().node_lat_lon(NodeId(7)), None);
        // Relation 900, the way untouched, the node gone.
        assert_eq!(n.layer().diff_for_upload().counts(), (0, 1, 1));
        let (_, ops) = edit_of(&out);
        assert_eq!(shape(ops), ["members", "remove"]);
        assert!(matches!(
            &ops[0],
            EditOp::SetRelationMembers { id: RelationId(900), before, after }
                if before.len() == 2 && after.len() == 2
        ));
        // Selected the other way round, the member survives unchanged.
        let mut n = net();
        n.run("merge", &n.nodes(&[7, 6])).unwrap();
        assert_eq!(n.members(), members_of(&[(102, ""), (7, "stop")]));
        assert_eq!(
            n.editable().way_node_ids(WayId(102)),
            Some(vec![NodeId(5), NodeId(7)])
        );
    }

    #[test]
    fn merge_drops_an_adjacent_duplicate_membership_it_creates() {
        use MemberType::{Node, Way};
        let mut n = net_with(relation_900(
            "route",
            &[
                (Node, 6, "stop"),
                (Node, 7, "stop"),
                (Way, 102, ""),
                (Node, 7, "platform"),
            ],
        ));
        n.run("merge", &n.nodes(&[6, 7])).unwrap();
        // 6/7 collapse where role and neighbours match; the platform keeps
        // its own role.
        assert_eq!(
            n.members(),
            members_of(&[(6, "stop"), (102, ""), (6, "platform")])
        );
    }

    #[test]
    fn merge_leaves_unrelated_relations_alone() {
        use MemberType::Way;
        let mut n = net_with(relation_900("route", &[(Way, 100, "")]));
        n.run("merge", &n.nodes(&[6, 7])).unwrap();
        assert_eq!(n.relation_edits(), 0);
    }

    #[test]
    fn straighten_is_offered_for_open_ways_with_three_nodes() {
        let n = net();
        assert!(n.applicable(&n.ways(&[100])).contains(&"straighten"));
        assert!(n.applicable(&n.ways(&[100, 102])).contains(&"straighten"));
        // Two nodes, a ring, or no way at all: nothing to straighten.
        assert!(!n.applicable(&n.ways(&[102])).contains(&"straighten"));
        assert!(!n.applicable(&n.ways(&[108])).contains(&"straighten"));
        assert!(!n.applicable(&[]).contains(&"straighten"));
        assert!(!n
            .applicable(&[n.feature(FeatureKind::Node, 2)])
            .contains(&"straighten"));
    }

    #[test]
    fn straighten_puts_the_wobbly_node_back_on_the_line_in_one_move_step() {
        let mut n = net();
        // Way 100 is a straight line; push its middle node ~5 m off it.
        let straight = n.editable().node_lat_lon(NodeId(2)).unwrap();
        n.nudge(2, straight.lat + 0.00005, straight.lon);
        let out = n.run("straighten", &n.ways(&[100])).unwrap();
        assert_eq!(out.status, "Straightened 1 way");
        let [EditOp::MoveNodes { moves }] = edit_of(&out).1 else {
            panic!("expected one MoveNodes op");
        };
        // Only the interior node moved: from the nudge back onto the line.
        assert_eq!(moves.len(), 1);
        let (id, before, after) = moves[0];
        assert_eq!(id, NodeId(2));
        assert_eq!(before, LatLon::new(straight.lat + 0.00005, straight.lon));
        // Projected onto the line through nodes 1 and 3 (the nudge was
        // sideways to a diagonal line, so it also slides along it a little).
        let (a, c) = (
            n.editable().node_lat_lon(NodeId(1)).unwrap(),
            n.editable().node_lat_lon(NodeId(3)).unwrap(),
        );
        let k = ((a.lat + c.lat) / 2.0).to_radians().cos();
        let cross =
            (after.lon - a.lon) * k * (c.lat - a.lat) - (after.lat - a.lat) * (c.lon - a.lon) * k;
        assert!(cross.abs() < 1e-11, "not on the line: {cross}");
        assert!((after.lat - straight.lat).abs() < 1e-4);
        assert_eq!(n.editable().node_lat_lon(NodeId(2)), Some(after));
        // The way itself is untouched.
        assert_eq!(
            n.editable().way_node_ids(WayId(100)),
            Some(vec![NodeId(1), NodeId(2), NodeId(3)])
        );
        // Straight now: running again has nothing to do.
        assert_eq!(
            n.run("straighten", &n.ways(&[100])).err().as_deref(),
            Some("The selected ways are already straight")
        );
    }

    #[test]
    fn straighten_refuses_a_zigzag_and_changes_nothing() {
        let mut n = net();
        let Err(message) = n.run("straighten", &n.ways(&[101])) else {
            panic!("expected a refusal");
        };
        assert_eq!(
            message,
            "Can't straighten: the way bends more than 10% of its length"
        );
        assert!(!n.layer().is_modified());
        // One curved way among several refuses all of them.
        assert!(n.run("straighten", &n.ways(&[100, 101])).is_err());
        assert!(!n.layer().is_modified());
    }

    #[test]
    fn join_and_separate_explain_when_inapplicable() {
        let n = net();
        let none = ActionEnv {
            selection: &[],
            active_layer: Some(n.layer_id),
            layers: &n.layers,
            clipboards: &NO_CLIPBOARDS,
            todo: &osm_gpui::todo::EMPTY,
        };
        assert_eq!(
            find("join").unwrap().why_not(&none),
            "Select two or more ways that connect end to end, or overlapping closed ways, to join them"
        );
        assert_eq!(
            find("separate").unwrap().why_not(&none),
            "Select a node shared by two or more ways to separate it"
        );
        let no_layer = ActionEnv {
            selection: &[],
            active_layer: None,
            layers: &n.layers,
            clipboards: &NO_CLIPBOARDS,
            todo: &osm_gpui::todo::EMPTY,
        };
        assert_eq!(
            find("join").unwrap().why_not(&no_layer),
            "Open or download OSM data first"
        );
    }

    #[test]
    fn extend_is_offered_for_one_open_way_or_one_open_end() {
        let n = net();
        let node = |id| n.feature(FeatureKind::Node, id);
        assert!(n.applicable(&n.ways(&[100])).contains(&"extend"));
        // A ring has no end; two ways are ambiguous.
        assert!(!n.applicable(&n.ways(&[108])).contains(&"extend"));
        assert!(!n.applicable(&n.ways(&[100, 101])).contains(&"extend"));
        // Node 1 starts way 100 and node 6 ends way 102.
        assert!(n.applicable(&[node(1)]).contains(&"extend"));
        assert!(n.applicable(&[node(6)]).contains(&"extend"));
        // Middle nodes, nodes that end two ways, and ring nodes: no.
        assert!(!n.applicable(&[node(2)]).contains(&"extend"));
        assert!(!n.applicable(&[node(3)]).contains(&"extend"));
        assert!(!n.applicable(&[node(5)]).contains(&"extend"));
        assert!(!n.applicable(&[node(14)]).contains(&"extend"));
        assert!(!n.applicable(&[]).contains(&"extend"));
    }

    #[test]
    fn extend_changes_no_data_and_points_add_mode_at_the_right_end() {
        let mut n = net();
        let out = n.run("extend", &n.ways(&[100])).unwrap();
        assert!(out.undo.is_none());
        assert_eq!(
            out.continue_way,
            Some(topology::Continuation {
                way_id: 100,
                from_node: 3,
                at_start: false
            })
        );
        assert_eq!(out.select, Some(n.ways(&[100])));

        let first = n.feature(FeatureKind::Node, 1);
        let out = n.run("extend", &[first]).unwrap();
        assert_eq!(
            out.continue_way,
            Some(topology::Continuation {
                way_id: 100,
                from_node: 1,
                at_start: true
            })
        );
        assert!(!n.layer().is_modified());

        let none = ActionEnv {
            selection: &n.ways(&[108]),
            active_layer: Some(n.layer_id),
            layers: &n.layers,
            clipboards: &NO_CLIPBOARDS,
            todo: &osm_gpui::todo::EMPTY,
        };
        assert_eq!(
            find("extend").unwrap().why_not(&none),
            "Select an open way, or the end node of one, to continue drawing it"
        );
        assert!(n.run("extend", &n.ways(&[108])).is_err());
    }

    // -- server size limits (default limits: 2,000 way nodes, 32,000 members) --

    /// Way 100 reshaped to `len` nodes from node 1 to node 3 (shared with way 101), the middle
    /// alternating nodes 2 and 1.
    fn long_way_100(n: &mut Net, len: usize) {
        let mut nodes = vec![1];
        nodes.extend((0..len - 2).map(|i| if i % 2 == 0 { 2 } else { 1 }));
        nodes.push(3);
        assert!(n
            .editable_mut()
            .set_way_nodes(
                WayId(100),
                nodes.into_iter().map(NodeId).collect::<Vec<_>>()
            )
            .is_ok());
    }

    #[test]
    fn join_is_refused_when_the_result_would_pass_the_way_node_limit() {
        // 100 + 101 [3,4,5] share node 3, so the join is len + 2 nodes.
        let mut n = net();
        long_way_100(&mut n, 1999);
        let Err(message) = n.run("join", &n.ways(&[100, 101])) else {
            panic!("expected a refusal");
        };
        assert_eq!(
            message,
            "Can't join: the combined way would have 2,001 nodes; the server allows 2,000"
        );
        // Nothing changed: both ways are still there.
        assert_eq!(n.editable().way_node_ids(WayId(100)).unwrap().len(), 1999);
        assert!(n.editable().way_node_ids(WayId(101)).is_some());

        // Exactly at the limit is fine.
        let mut n = net();
        long_way_100(&mut n, 1998);
        n.run("join", &n.ways(&[100, 101])).unwrap();
        assert_eq!(n.editable().way_node_ids(WayId(100)).unwrap().len(), 2000);
    }

    #[test]
    fn an_already_oversized_way_can_still_be_edited_otherwise() {
        let mut n = net();
        long_way_100(&mut n, 2001);
        n.run("reverse", &n.ways(&[100])).unwrap();
        assert_eq!(n.editable().way_node_ids(WayId(100)).unwrap()[0], NodeId(3));
    }

    fn members_of_kind(count: usize) -> Vec<osm_gpui::osm::OsmMember> {
        (0..count)
            .map(|i| osm_gpui::osm::OsmMember {
                member_type: MemberType::Node,
                reference: 1000 + i as i64,
                role: String::new(),
            })
            .collect()
    }

    #[test]
    fn add_to_relation_is_refused_past_the_member_limit() {
        // Relation 900 with 31,999 members: one more is the limit, two is over.
        let mut n = net_with(relation_900("route", &[]));
        n.editable_mut()
            .set_relation_members(RelationId(900), members_of_kind(31_999))
            .unwrap();
        let node1 = n.feature(FeatureKind::Node, 1);
        let node2 = n.feature(FeatureKind::Node, 2);

        let result = add_to_relation(
            &mut n.layers,
            &[node1, node2],
            Some(n.layer_id),
            RelationId(900),
        );
        assert_eq!(
            result.err().as_deref(),
            Some(
                "Can't add to the relation: it would have 32,001 members; the server allows 32,000"
            )
        );
        assert_eq!(
            n.editable()
                .relation(RelationId(900))
                .unwrap()
                .members
                .len(),
            31_999
        );

        add_to_relation(&mut n.layers, &[node1], Some(n.layer_id), RelationId(900)).unwrap();
        assert_eq!(
            n.editable()
                .relation(RelationId(900))
                .unwrap()
                .members
                .len(),
            32_000
        );
    }

    #[test]
    fn new_relation_is_refused_past_the_member_limit() {
        let mut n = net();
        let existing = n.editable().relation_ids().len();
        let mut selection = Vec::new();
        for i in 0..32_001 {
            let id = n
                .editable_mut()
                .add_node(LatLon::new(1.0 + i as f64 * 1e-6, 2.0));
            selection.push(n.feature(FeatureKind::Node, id.get()));
        }
        let Err(message) = n.run("new_relation", &selection) else {
            panic!("expected a refusal");
        };
        assert_eq!(
            message,
            "Can't create the relation: 32,001 members is more than the server allows (32,000)"
        );
        assert_eq!(n.editable().relation_ids().len(), existing);

        selection.pop();
        n.run("new_relation", &selection).unwrap();
        assert_eq!(n.editable().relation_ids().len(), existing + 1);
    }

    #[test]
    fn split_is_refused_when_a_full_relation_could_not_take_the_new_half() {
        use MemberType::Way;
        let mut members = vec![(Way, 101, "")];
        members.extend(std::iter::repeat_n((Way, 100, ""), 31_999));
        let mut n = net_with(relation_900("route", &members));
        let Err(message) = n.run("split", &n.at_4_in(101)) else {
            panic!("expected a refusal");
        };
        assert!(
            message.contains("32,001") && message.contains("32,000"),
            "{message}"
        );
        // Changed nothing: no new way, way 101 intact.
        assert_eq!(
            n.editable().way_node_ids(WayId(101)),
            Some(vec![NodeId(3), NodeId(4), NodeId(5)])
        );
        assert!(!n.layer().is_modified());
    }

    fn parallel(
        n: &mut Net,
        ids: &[i64],
        params: osm_gpui::parallel::ParallelParams,
    ) -> Result<ActionOutcome, String> {
        let selection = n.ways(ids);
        create_parallel_ways(&mut n.layers, &selection, Some(n.layer_id), params)
    }

    #[test]
    fn parallel_way_is_new_unconnected_tagged_and_selected() {
        let mut n = net();
        let out = parallel(&mut n, &[100], Default::default()).unwrap();
        assert_eq!(out.status, "Created 1 parallel way");
        let select = out.select.clone().unwrap();
        assert_eq!(select.len(), 1);
        let new_id = select[0].id;
        assert!(new_id < 0);
        let nodes = n.editable().way_node_ids(WayId(new_id)).unwrap();
        assert_eq!(nodes.len(), 3);
        assert!(nodes.iter().all(|&id| id < NodeId(0)));
        // The original is untouched, and the copy shares no node with it.
        assert_eq!(
            n.editable().way_node_ids(WayId(100)),
            Some(vec![NodeId(1), NodeId(2), NodeId(3)])
        );
        let tags = n.editable().feature_tags(&select[0]).unwrap();
        assert!(tags.is("highway", "residential"));
        // One undo step: nodes first, then the way.
        assert_eq!(shape(edit_of(&out).1), ["put", "put", "put", "put"]);
        let (_, ops) = edit_of(&out);
        assert!(matches!(
            &ops[3],
            EditOp::PutFeature { snapshot } if snapshot.kind == FeatureKind::Way
        ));
        // 5 m to the right of the first segment, in metres on the ground.
        let (a, b) = (
            n.editable().node_lat_lon(NodeId(1)).unwrap(),
            n.editable().node_lat_lon(NodeId(2)).unwrap(),
        );
        let (c, d) = (
            n.editable().node_lat_lon(nodes[0]).unwrap(),
            n.editable().node_lat_lon(nodes[1]).unwrap(),
        );
        let p = geometry::LocalProjection::new(a);
        let (a, b, c, d) = (p.project(a), p.project(b), p.project(c), p.project(d));
        assert!(((c.0 - a.0).hypot(c.1 - a.1) - 5.0).abs() < 0.05);
        let along = ((b.0 - a.0), (b.1 - a.1));
        let right = (along.1, -along.0);
        assert!((c.0 - a.0) * right.0 + (c.1 - a.1) * right.1 > 0.0);
        assert!(
            ((d.0 - c.0) * along.1 - (d.1 - c.1) * along.0).abs() < 0.05 * along.0.hypot(along.1)
        );
    }

    #[test]
    fn parallel_way_can_skip_tags_reverse_and_go_left() {
        let mut n = net();
        let params = osm_gpui::parallel::ParallelParams {
            offset_m: -8.0,
            copy_tags: false,
            reverse: true,
        };
        let out = parallel(&mut n, &[101], params).unwrap();
        let new_way = out.select.unwrap()[0];
        assert!(n.editable().feature_tags(&new_way).unwrap().is_empty());
        let nodes = n.editable().way_node_ids(WayId(new_way.id)).unwrap();
        // Reversed: the copy starts beside original node 5, not node 3.
        let first = n.editable().node_lat_lon(nodes[0]).unwrap();
        let near = |id: i64| {
            let o = n.editable().node_lat_lon(NodeId(id)).unwrap();
            ((first.lat - o.lat) * 111_000.0).hypot((first.lon - o.lon) * 85_000.0)
        };
        assert!(near(5) < near(3));
    }

    #[test]
    fn parallel_of_a_ring_is_a_ring_and_leaves_relations_alone() {
        let mut n = net();
        let before = n.editable().relation(RelationId(900)).unwrap();
        let out = parallel(&mut n, &[108, 102], Default::default()).unwrap();
        assert_eq!(out.status, "Created 2 parallel ways");
        let new_ways = out.select.unwrap();
        let ring = n.editable().way_node_ids(WayId(new_ways[0].id)).unwrap();
        assert_eq!(ring.first(), ring.last());
        assert_eq!(ring.len(), 4);
        assert_eq!(n.editable().relation(RelationId(900)).unwrap(), before);
        assert!(n
            .editable()
            .relations_containing_way(WayId(new_ways[1].id))
            .is_empty());
    }

    #[test]
    fn parallel_needs_a_way_with_two_different_nodes() {
        let n = net();
        assert!(!n
            .applicable(&[n.feature(FeatureKind::Node, 1)])
            .contains(&"parallel"));
        assert!(n.applicable(&n.ways(&[100])).contains(&"parallel"));
        let mut n = net();
        // Collapse way 102's two nodes onto one point: nothing to offset.
        let at = n.editable().node_lat_lon(NodeId(5)).unwrap();
        n.layers
            .find_layer_mut(n.layer_id)
            .unwrap()
            .as_editable_mut()
            .unwrap()
            .commit_node_moves(&[(NodeId(6), at)])
            .unwrap();
        let result = parallel(&mut n, &[102], Default::default());
        assert!(result.is_err());
        assert_eq!(
            n.editable().way_node_ids(WayId(102)),
            Some(vec![NodeId(5), NodeId(6)])
        );
    }

    fn nodes(n: &Net, ids: &[i64]) -> Vec<FeatureRef> {
        ids.iter()
            .map(|&id| n.feature(FeatureKind::Node, id))
            .collect()
    }

    fn positions(n: &Net, ids: &[i64]) -> Vec<LatLon> {
        ids.iter()
            .map(|&id| n.editable().node_lat_lon(NodeId(id)).unwrap())
            .collect()
    }

    #[test]
    fn align_and_distribute_are_offered_for_three_or_more_nodes() {
        let n = net();
        assert!(!n.applicable(&nodes(&n, &[1, 2])).contains(&"align"));
        assert!(n.applicable(&nodes(&n, &[1, 2, 4])).contains(&"align"));
        assert!(n.applicable(&nodes(&n, &[1, 2, 4])).contains(&"distribute"));
        // A way alone is Straighten's job.
        assert!(!n.applicable(&n.ways(&[100])).contains(&"align"));
        assert!(n.applicable(&n.ways(&[100])).contains(&"straighten"));
    }

    #[test]
    fn align_keeps_the_anchors_moves_the_rest_and_leaves_relations_alone() {
        let mut n = net();
        let ids = [7, 2, 6, 11, 5];
        let relation = n.editable().relation(RelationId(900)).unwrap();
        let before = positions(&n, &ids);
        let out = n.run("align", &nodes(&n, &ids)).unwrap();
        assert_eq!(shape(edit_of(&out).1), ["move"]);
        let after = positions(&n, &ids);
        assert_ne!(after, before);
        // Collinear within a millimetre.
        let proj = geometry::LocalProjection::new(after[0]);
        let pts: Vec<(f64, f64)> = after.iter().map(|&p| proj.project(p)).collect();
        let (a, b) = pts
            .iter()
            .flat_map(|p| pts.iter().map(move |q| (*p, *q)))
            .max_by(|x, y| {
                let d = |(p, q): &((f64, f64), (f64, f64))| (p.0 - q.0).hypot(p.1 - q.1);
                d(x).total_cmp(&d(y))
            })
            .unwrap();
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        for p in &pts {
            let off = ((p.0 - a.0) * dy - (p.1 - a.1) * dx).abs() / dx.hypot(dy);
            assert!(off < 1e-3, "{off}");
        }
        // Exactly two nodes (the anchors) did not move.
        let unmoved = before.iter().zip(&after).filter(|(b, a)| b == a).count();
        assert_eq!(unmoved, 2);
        assert_eq!(n.editable().relation(RelationId(900)).unwrap(), relation);
        assert!(n.layer().is_modified());
    }

    #[test]
    fn distribute_refuses_nodes_in_one_place_and_aligned_input_is_a_no_op() {
        let mut n = net();
        // Nodes 1, 2, 3 are already evenly spaced on a line.
        let Err(message) = n.run("distribute", &nodes(&n, &[1, 2, 3])) else {
            panic!("expected a refusal");
        };
        assert_eq!(message, "The selected nodes are already in place");
        assert!(!n.layer().is_modified());
        // Collapse three nodes onto one point.
        let p = n.editable().node_lat_lon(NodeId(1)).unwrap();
        n.layers
            .find_layer_mut(n.layer_id)
            .unwrap()
            .as_editable_mut()
            .unwrap()
            .commit_node_moves(&[(NodeId(2), p), (NodeId(3), p)])
            .unwrap();
        let Err(message) = n.run("align", &nodes(&n, &[1, 2, 3])) else {
            panic!("expected a refusal");
        };
        assert!(message.starts_with("Can't align"), "{message}");
    }
}

#[cfg(test)]
#[path = "selection_actions_edit_tests.rs"]
mod edit_tests;
