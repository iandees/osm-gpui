//! The selection-action table says how each action runs (`Run`), where the
//! menus list it and which one the context menu sets apart; these tests pin
//! that, and check the one upload guard in `run_selection_action`.

use crate::clipboard_actions::ClipboardOp;
use crate::selection_actions::{in_menu, Dialog, Interactive, MenuSlot, Run, TodoOp, ACTIONS};
use crate::test_support::{with_session, Build, W};
use gpui::TestAppContext;
use osm_gpui::transfer::{TransferHandle, TransferKind, TransferPhase};

fn pinned(slot: MenuSlot) -> Vec<(String, &'static str)> {
    in_menu(slot).map(|a| (a.label_key(), a.id)).collect()
}

#[test]
fn every_action_has_the_run_kind_its_id_implies() {
    for action in ACTIONS {
        let expected = match action.id {
            "cut_features" => Some(Run::Clipboard(ClipboardOp::Cut)),
            "copy_features" => Some(Run::Clipboard(ClipboardOp::Copy)),
            "paste_features" => Some(Run::Clipboard(ClipboardOp::Paste)),
            "paste_features_source" => Some(Run::Clipboard(ClipboardOp::PasteAtSource)),
            "duplicate_features" => Some(Run::Clipboard(ClipboardOp::Duplicate)),
            "copy_coordinates" => Some(Run::Clipboard(ClipboardOp::CopyCoordinates)),
            "add_to_relation" => Some(Run::Dialog(Dialog::RelationPicker)),
            "parallel" => Some(Run::Dialog(Dialog::ParallelOffset)),
            "terrace" => Some(Run::Dialog(Dialog::TerraceParts)),
            "rotate" => Some(Run::Interactive(Interactive::Rotate)),
            "scale" => Some(Run::Interactive(Interactive::Scale)),
            "todo_add" => Some(Run::Todo(TodoOp::Add)),
            "todo_done" => Some(Run::Todo(TodoOp::Done)),
            _ => None,
        };
        match (action.run, expected) {
            (Run::Apply(_), None) => {}
            (Run::TagClipboard(_), None) => {
                assert!(
                    matches!(action.id, "copy_tags" | "paste_tags"),
                    "{}",
                    action.id
                )
            }
            (Run::Clipboard(a), Some(Run::Clipboard(b))) => assert_eq!(a, b, "{}", action.id),
            (Run::Dialog(a), Some(Run::Dialog(b))) => assert_eq!(a, b, "{}", action.id),
            (Run::Interactive(a), Some(Run::Interactive(b))) => assert_eq!(a, b, "{}", action.id),
            (Run::Todo(a), Some(Run::Todo(b))) => assert_eq!(a, b, "{}", action.id),
            _ => panic!("{} has the wrong kind of Run", action.id),
        }
    }
}

#[test]
fn action_ids_are_unique() {
    for (i, a) in ACTIONS.iter().enumerate() {
        assert!(
            ACTIONS[i + 1..].iter().all(|b| b.id != a.id),
            "duplicate id {}",
            a.id
        );
    }
}

#[test]
fn only_copy_and_the_to_do_actions_are_allowed_during_an_upload() {
    let readers: Vec<_> = ACTIONS
        .iter()
        .filter(|a| !a.run.edits())
        .map(|a| a.id)
        .collect();
    assert_eq!(
        readers,
        ["copy_features", "copy_coordinates", "todo_add", "todo_done"]
    );
}

#[test]
fn only_delete_is_set_apart_in_the_context_menu() {
    let apart: Vec<_> = ACTIONS
        .iter()
        .filter(|a| a.destructive)
        .map(|a| a.id)
        .collect();
    assert_eq!(apart, ["delete"]);
}

#[test]
fn the_context_menu_groups_actions_into_blocks() {
    use crate::selection_actions::ContextGroup::*;
    let group = |id: &str| ACTIONS.iter().find(|a| a.id == id).unwrap().context_group();
    assert_eq!(group("square"), Shape);
    assert_eq!(group("reverse"), Shape);
    assert_eq!(group("rotate"), Transform);
    assert_eq!(group("parallel"), Transform);
    assert_eq!(group("join"), Structure);
    assert_eq!(group("copy_features"), Clipboard);
    assert_eq!(group("paste_tags"), Clipboard);
    assert_eq!(group("add_to_relation"), Relations);
    assert_eq!(group("todo_add"), Todo);
    assert_eq!(group("extract"), Structure);
    assert_eq!(group("purge"), Delete);
    assert_eq!(group("delete"), Delete);
}

#[test]
fn the_edit_menu_lists_the_clipboard_and_tag_actions() {
    let key = |s: &str| format!("action.{s}.label");
    assert_eq!(
        pinned(MenuSlot::EditClipboard),
        vec![
            (key("cut_features"), "cut_features"),
            (key("copy_features"), "copy_features"),
            (key("paste_features"), "paste_features"),
            (key("paste_features_source"), "paste_features_source"),
            (key("duplicate_features"), "duplicate_features"),
            (key("copy_coordinates"), "copy_coordinates"),
        ]
    );
    assert_eq!(
        pinned(MenuSlot::EditTags),
        vec![
            (key("copy_tags"), "copy_tags"),
            (key("paste_tags"), "paste_tags"),
        ]
    );
}

#[test]
fn the_tools_menu_lists_every_other_action_but_delete_and_the_edit_ones() {
    let tools: Vec<_> = in_menu(MenuSlot::Tools).map(|a| a.id).collect();
    for hidden in [
        "cut_features",
        "copy_features",
        "paste_features",
        "paste_features_source",
        "duplicate_features",
        "copy_coordinates",
        "copy_tags",
        "paste_tags",
        "delete",
    ] {
        assert!(!tools.contains(&hidden), "{hidden} is not a Tools item");
    }
    assert_eq!(tools.len() + 9, ACTIONS.len());
}

#[test]
fn most_tools_actions_sit_in_a_named_submenu() {
    use crate::selection_actions::tools_group;
    let top: Vec<_> = in_menu(MenuSlot::Tools)
        .filter(|a| tools_group(a.id).is_none())
        .map(|a| a.id)
        .collect();
    assert_eq!(top, ["purge", "todo_add", "todo_done"]);
}

#[gpui::test]
fn the_upload_guard_refuses_every_editing_action_in_one_place(cx: &mut TestAppContext) {
    let data = Build::new()
        .nodes(&[1, 2, 3])
        .way(10, &[1, 2, 3], &[("highway", "path")])
        .done();
    with_session(cx, data, |s| {
        s.select(&[(W, 10)]);
        s.view.transfer = Some(TransferHandle::new(
            TransferKind::Upload,
            TransferPhase::OpeningChangeset,
        ));
        let blocked = osm_gpui::tr!("status.upload_blocks_edits").to_string();
        for action in ACTIONS.iter().filter(|a| a.run.edits()) {
            s.view.status_message = None;
            let steps = s.steps();
            s.view.run_selection_action(action.id, s.cx);
            assert_eq!(s.status(), blocked, "{} was not refused", action.id);
            assert_eq!(s.steps(), steps, "{}", action.id);
            assert!(s.view.dialogs.pending_opens.is_empty(), "{}", action.id);
            assert!(s.view.pointer.transform_session.is_none(), "{}", action.id);
        }
        // Copy only reads, so the guard lets it through.
        s.view.status_message = None;
        s.view.run_selection_action("copy_features", s.cx);
        assert_ne!(s.status(), blocked);
    });
}

mod paste_applicability {
    use crate::clipboard_actions::Clipboards;
    use crate::selection_actions::{find, ActionEnv};
    use crate::test_support::{Build, N, W};
    use osm_gpui::feature_clipboard::FeatureClipboard;
    use osm_gpui::layers::osm_layer::OsmLayer;
    use osm_gpui::layers::{LayerId, LayerManager};
    use osm_gpui::selection::FeatureRef;
    use osm_gpui::tags::Tags;
    use std::sync::Arc;

    fn applicable(id: &str, env: &ActionEnv) -> bool {
        (find(id).unwrap().is_applicable)(env)
    }

    /// Paste and Paste Tags are decided by the `ActionEnv` alone: the same
    /// selection and layers give a different answer only when the clipboards
    /// in the env differ, and the answer repeats.
    #[test]
    fn paste_applicability_is_a_pure_function_of_the_env() {
        let layer_id = LayerId(1);
        let data = Build::new()
            .nodes(&[1, 2])
            .way(10, &[1, 2], &[("highway", "path")])
            .done();
        let mut layers = LayerManager::new();
        layers.add_layer(Box::new(OsmLayer::new_with_data(
            layer_id,
            "L".to_string(),
            Arc::new(data),
        )));
        let way = FeatureRef {
            layer_id,
            kind: W,
            id: 10,
        };
        let node = FeatureRef {
            layer_id,
            kind: N,
            id: 1,
        };
        let selection = [way];
        let empty = Clipboards::default();
        let any_paste = |clipboards: &Clipboards| -> (bool, bool) {
            let env = ActionEnv {
                selection: &selection,
                active_layer: Some(layer_id),
                layers: &layers,
                clipboards,
                todo: &osm_gpui::todo::EMPTY,
            };
            let tags = applicable("paste_tags", &env);
            let features = applicable("paste_features", &env);
            assert_eq!(features, applicable("paste_features_source", &env));
            assert_eq!(tags, applicable("paste_tags", &env), "repeatable");
            (tags, features)
        };
        assert_eq!(any_paste(&empty), (false, false));

        let mut tags_only = Clipboards::default();
        tags_only.set_tags(Tags::from([("a", "b")]));
        let editable = layers.find_layer(layer_id).unwrap().as_editable().unwrap();
        let features_only = Clipboards {
            features: FeatureClipboard::copy(editable, layer_id, &[node]),
            ..Default::default()
        };
        assert!(features_only.has_features());

        assert_eq!(any_paste(&tags_only), (true, false));
        assert_eq!(any_paste(&features_only), (false, true));
        // Back to the empty env: nothing carried over between calls.
        assert_eq!(any_paste(&empty), (false, false));
    }
}

mod cut {
    use crate::test_support::{editable_layer, nm, with_session, Build, N, W};
    use gpui::TestAppContext;
    use osm_gpui::ids::{NodeId, WayId};
    use osm_gpui::selection::FeatureKind;

    /// A way with a tagged node of its own (2) and an end (3) shared with a
    /// second way.
    fn data() -> osm_gpui::osm::OsmData {
        Build::new()
            .node(1, &[])
            .node(2, &[("entrance", "yes")])
            .nodes(&[3, 4])
            .way(10, &[1, 2, 3], &[("highway", "path")])
            .way(11, &[3, 4], &[("highway", "path")])
            .done()
    }

    #[gpui::test]
    fn cut_takes_a_ways_own_nodes_and_leaves_shared_ones(cx: &mut TestAppContext) {
        with_session(cx, data(), |s| {
            s.select(&[(W, 10)]);
            assert!(s.act("cut_features"));
            assert!(s.editable().way_node_ids(WayId(10)).is_none());
            assert!(s.editable().node_lat_lon(NodeId(1)).is_none());
            assert!(s.editable().node_lat_lon(NodeId(2)).is_none());
            assert!(s.editable().node_lat_lon(NodeId(3)).is_some());
            assert!(s.view.clipboards.has_features());
            s.undo();
            assert!(s.editable().way_node_ids(WayId(10)).is_some());
            assert!(s.editable().node_lat_lon(NodeId(2)).is_some());
        });
    }

    #[gpui::test]
    fn features_move_to_a_new_layer(cx: &mut TestAppContext) {
        with_session(cx, data(), |s| {
            s.select(&[(W, 10)]);
            let target = s.view.new_osm_layer(s.cx);
            assert_eq!(s.view.active_layer, Some(target));
            // The selection is still in the first layer, so Cut takes it there.
            assert!(s.act("cut_features"));
            assert!(s.act("paste_features_source"));
            let pasted = editable_layer(s.view, target);
            assert_eq!(pasted.all_features().len(), 4);
            assert!(s.editable().way_node_ids(WayId(10)).is_none());
        });
    }

    #[gpui::test]
    fn a_refused_cut_changes_nothing(cx: &mut TestAppContext) {
        // Node 1 is the only member of relation 100, so it cannot be deleted.
        let data = Build::new()
            .nodes(&[1, 2])
            .relation(100, &[("type", "site")], &[nm(1, "")])
            .done();
        with_session(cx, data, |s| {
            s.select(&[(N, 1), (N, 2)]);
            assert!(!s.act("cut_features"));
            assert!(s.editable().node_lat_lon(NodeId(1)).is_some());
            assert!(s.editable().node_lat_lon(NodeId(2)).is_some());
            assert!(!s.view.clipboards.has_features());
            assert!(s.status().starts_with("Nothing cut."), "{}", s.status());
            assert!(s
                .editable()
                .feature_tags(&s.feature(FeatureKind::Node, 2))
                .is_some());
        });
    }
}
