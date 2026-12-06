//! Preset field edits and reversing a way from the panel.

use super::{pairs, redo_step, select, setup, setup_network, tags_of, undo_step, way_nodes};
use crate::MapViewer;
use gpui::TestAppContext;

#[gpui::test]
fn reverse_is_one_undo_step_and_redoable(cx: &mut TestAppContext) {
    let window = setup(cx);
    window
        .update(cx, |view, _window, cx| {
            let layer_id = view.active_layer.unwrap();
            view.set_selection(vec![osm_gpui::selection::FeatureRef {
                layer_id,
                kind: osm_gpui::selection::FeatureKind::Way,
                id: 10,
            }]);
            view.run_selection_action("reverse", cx);
            assert_eq!(way_nodes(view, layer_id, 10), vec![2, 1]);
            assert_eq!(view.undo_stack.actions.len(), 1);

            let action = view.undo_stack.undo().unwrap();
            view.apply_undo_action(&action, false);
            assert_eq!(way_nodes(view, layer_id, 10), vec![1, 2]);
            let action = view.undo_stack.redo().unwrap();
            view.apply_undo_action(&action, true);
            assert_eq!(way_nodes(view, layer_id, 10), vec![2, 1]);
        })
        .unwrap();
}

fn field_edit(view: &mut MapViewer, id: i64, key: &str, value: &str) {
    let layer_id = view.active_layer.unwrap();
    let way = osm_gpui::selection::FeatureRef {
        layer_id,
        kind: osm_gpui::selection::FeatureKind::Way,
        id,
    };
    view.apply_field_values(
        &way,
        std::collections::HashMap::from([(key.to_string(), value.to_string())]),
    );
}

#[gpui::test]
fn name_field_on_a_road_sets_changes_and_clears_the_tag_one_undo_step_each(
    cx: &mut TestAppContext,
) {
    use osm_gpui::selection::FeatureKind::Way;
    let window = setup(cx);
    window
        .update(cx, |view, _window, _cx| {
            field_edit(view, 10, "highway", "tertiary");
            let base = view.undo_stack.actions.len();

            field_edit(view, 10, "name", "Fixture Street");
            assert_eq!(view.undo_stack.actions.len(), base + 1);
            assert!(tags_of(view, Way, 10).contains(&("name".into(), "Fixture Street".into())));

            field_edit(view, 10, "name", "Other Street");
            assert_eq!(view.undo_stack.actions.len(), base + 2);
            assert!(tags_of(view, Way, 10).contains(&("name".into(), "Other Street".into())));

            // Clearing removes the tag; it is not left as `name=`.
            field_edit(view, 10, "name", "");
            assert_eq!(view.undo_stack.actions.len(), base + 3);
            assert!(tags_of(view, Way, 10).iter().all(|(k, _)| k != "name"));

            // Clearing what is already empty changes nothing.
            field_edit(view, 10, "name", "  ");
            assert_eq!(view.undo_stack.actions.len(), base + 3);

            // Each edit undoes on its own.
            undo_step(view);
            assert!(tags_of(view, Way, 10).contains(&("name".into(), "Other Street".into())));
            undo_step(view);
            assert!(tags_of(view, Way, 10).contains(&("name".into(), "Fixture Street".into())));
            undo_step(view);
            assert!(tags_of(view, Way, 10).iter().all(|(k, _)| k != "name"));
            assert!(tags_of(view, Way, 10).contains(&("highway".into(), "tertiary".into())));
        })
        .unwrap();
}

#[gpui::test]
fn combo_field_edit_sets_and_clears_its_key(cx: &mut TestAppContext) {
    use osm_gpui::selection::FeatureKind::Way;
    let window = setup(cx);
    window
        .update(cx, |view, _window, _cx| {
            let surface = osm_gpui::fields::field_index().get("surface").unwrap();
            assert_eq!(surface.widget(), osm_gpui::fields::Widget::Combo);
            let option = surface.options[0].value.clone();
            field_edit(view, 10, &surface.key, &option);
            assert!(tags_of(view, Way, 10).contains(&("surface".into(), option)));
            assert_eq!(view.undo_stack.actions.len(), 1);
            field_edit(view, 10, &surface.key, "");
            assert!(tags_of(view, Way, 10).iter().all(|(k, _)| k != "surface"));
            undo_step(view);
            assert!(tags_of(view, Way, 10).iter().any(|(k, _)| k == "surface"));
        })
        .unwrap();
}

#[gpui::test]
fn reverse_flips_direction_tags_as_one_undoable_step(cx: &mut TestAppContext) {
    use osm_gpui::selection::FeatureKind::Way;
    let window = setup_network(cx);
    window
        .update(cx, |view, _window, cx| {
            let layer_id = view.active_layer.unwrap();
            let original = {
                let layer = view.layer_manager.find_layer_mut(layer_id).unwrap();
                let editable = layer.as_editable_mut().unwrap();
                editable.set_tag(Way, 100, "cycleway:left", "lane").unwrap();
                editable.set_tag(Way, 100, "incline", "5%").unwrap();
                tags_of(view, Way, 100)
            };
            select(view, Way, &[100]);
            view.run_selection_action("reverse", cx);
            assert_eq!(view.undo_stack.actions.len(), 1);
            assert_eq!(way_nodes(view, layer_id, 100), vec![3, 2, 1]);
            let flipped = pairs(&[
                ("cycleway:right", "lane"),
                ("highway", "residential"),
                ("incline", "-5%"),
            ]);
            assert_eq!(tags_of(view, Way, 100), flipped);

            undo_step(view);
            assert_eq!(way_nodes(view, layer_id, 100), vec![1, 2, 3]);
            assert_eq!(tags_of(view, Way, 100), original);

            redo_step(view);
            assert_eq!(way_nodes(view, layer_id, 100), vec![3, 2, 1]);
            assert_eq!(tags_of(view, Way, 100), flipped);
        })
        .unwrap();
}

/// Select way 10 in a window wrapped in gpui-component's `Root` (the preset
/// picker needs it to draw), let `prepare` adjust the view, draw it, and
/// click the middle of the Selection header's preset row. Returns whether
/// the preset picker is open afterwards.
fn click_the_preset_header(cx: &mut TestAppContext, prepare: impl FnOnce(&mut MapViewer)) -> bool {
    use gpui::{point, px, size, AppContext as _};
    cx.update(gpui_component::init);
    let window = cx.add_window(|window, cx| {
        let view = cx.new(|cx| MapViewer::new(window, cx));
        gpui_component::Root::new(view, window, cx)
    });
    let vcx = &mut gpui::VisualTestContext::from_window(window.into(), cx);
    let root = window.root(vcx).unwrap();
    let view: gpui::Entity<MapViewer> = root
        .read_with(vcx, |root, _| root.view().clone())
        .downcast::<MapViewer>()
        .unwrap();
    view.update_in(vcx, |view, _, _| {
        crate::test_support::activate_osm_layer(
            view,
            "L",
            super::way_fixture(super::CENTER_LAT, super::CENTER_LON),
            crate::EditMode::Select,
        );
        select(view, osm_gpui::selection::FeatureKind::Way, &[10]);
        prepare(view);
    });
    vcx.draw(
        point(px(0.0), px(0.0)),
        size(
            gpui::AvailableSpace::Definite(px(1200.0)),
            gpui::AvailableSpace::Definite(px(800.0)),
        ),
        |_, _| gpui::AnyView::from(root),
    );
    let header = vcx
        .debug_bounds("selection-header-preset")
        .expect("the preset header is drawn");
    vcx.simulate_click(header.center(), gpui::Modifiers::none());
    view.read_with(vcx, |view, _| view.dialogs.preset_picker_dialog.is_some())
}

/// Clicking the preset icon and name in the Selection header opens the
/// preset picker, as Edit > Change Feature Type does.
#[gpui::test]
fn clicking_the_preset_header_opens_the_preset_picker(cx: &mut TestAppContext) {
    assert!(click_the_preset_header(cx, |_| {}));
}

/// While an upload freezes the layers the header is drawn but not clickable.
#[gpui::test]
fn the_preset_header_does_nothing_during_an_upload(cx: &mut TestAppContext) {
    use osm_gpui::transfer::{TransferHandle, TransferKind, TransferPhase};
    assert!(!click_the_preset_header(cx, |view| {
        view.transfer = Some(TransferHandle::new(
            TransferKind::Upload,
            TransferPhase::OpeningChangeset,
        ));
    }));
}
