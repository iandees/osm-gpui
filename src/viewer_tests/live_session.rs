//! The app side of live sessions: joining (through Remote Control's
//! `join_live_session` and the Join dialog's link) and the Live panel.

use crate::test_support::new_window;
use gpui::TestAppContext;
use osm_gpui::layers::LayerKind;
use osm_gpui::remote_control::Command;

/// Test builds never connect (`Connection::offline`), so these lead nowhere.
const LINK_A: &str = "http://127.0.0.1:9/s/aaaaaaaaaaaaaaaa";
const LINK_B: &str = "http://127.0.0.1:9/s/bbbbbbbbbbbbbbbb";

fn live_layers(view: &crate::MapViewer) -> usize {
    view.layer_manager
        .layers()
        .iter()
        .filter(|l| l.kind() == LayerKind::Live)
        .count()
}

fn session_id(view: &crate::MapViewer) -> Option<String> {
    view.live_session_state()
        .map(|s| s.lock().unwrap().session_id.clone())
}

#[gpui::test]
fn remote_control_joins_and_a_second_request_switches_sessions(cx: &mut TestAppContext) {
    let window = new_window(cx);
    window
        .update(cx, |view, _, cx| {
            view.handle_remote_command(Command::JoinLiveSession { url: LINK_A.into() }, cx);
            assert!(view.live.is_active());
            assert_eq!(session_id(view).as_deref(), Some("aaaaaaaaaaaaaaaa"));
            assert_eq!(live_layers(view), 1);

            // Another session's link: leave the first, join the second, with
            // one Live layer still.
            view.handle_remote_command(Command::JoinLiveSession { url: LINK_B.into() }, cx);
            assert_eq!(session_id(view).as_deref(), Some("bbbbbbbbbbbbbbbb"));
            assert_eq!(live_layers(view), 1);

            view.leave_live(false, cx);
            assert!(!view.live.is_active());
            assert_eq!(live_layers(view), 0);
        })
        .unwrap();
}

#[gpui::test]
fn typing_in_the_chat_box_does_not_trigger_map_shortcuts(cx: &mut TestAppContext) {
    use gpui::{point, px, size, AppContext};
    use osm_gpui::edit_mode::EditMode;
    use osm_gpui::selection::FeatureKind::Way;

    // As in the app: the viewer inside gpui-component's Root, which text
    // inputs need.
    cx.update(gpui_component::init);
    let window = cx.add_window(|window, cx| {
        let viewer = cx.new(|cx| crate::MapViewer::new(window, cx));
        gpui_component::Root::new(viewer, window, cx)
    });
    let vcx = &mut gpui::VisualTestContext::from_window(window.into(), cx);
    let root = window.root(vcx).unwrap();
    let viewer: gpui::Entity<crate::MapViewer> = root
        .read_with(vcx, |root, _| root.view().clone())
        .downcast()
        .unwrap();
    let draw = |vcx: &mut gpui::VisualTestContext| {
        let root = root.clone();
        vcx.draw(
            point(px(0.0), px(0.0)),
            size(
                gpui::AvailableSpace::Definite(px(1200.0)),
                gpui::AvailableSpace::Definite(px(800.0)),
            ),
            |_, _| gpui::AnyView::from(root),
        );
    };
    viewer.update(vcx, |view, cx| {
        view.viewport = crate::test_support::centered_viewport();
        crate::test_support::activate_osm_layer(
            view,
            "Net",
            crate::selection_actions::test_support::network_data(),
            EditMode::Select,
        );
        super::select(view, Way, &[100]);
        view.join_live_link(LINK_A, cx);
    });
    // The panel makes its chat box when it is first drawn.
    draw(vcx);
    vcx.update(|window, cx| {
        let input = viewer.read(cx).live_chat_input().expect("chat box drawn");
        let handle = gpui::Focusable::focus_handle(input.read(cx), cx);
        window.focus(&handle, cx);
    });
    draw(vcx);

    // The Add mode's single-key shortcut, then Backspace, which on the map
    // deletes the selection.
    let add_key = osm_gpui::keybindings::effective_spec(
        &osm_gpui::settings_store::snapshot(),
        EditMode::Add.shortcut_id(),
    );
    vcx.simulate_keystrokes(&format!("{add_key} h i backspace"));

    viewer.update(vcx, |view, cx| {
        assert_eq!(view.mode(), EditMode::Select);
        assert_eq!(view.selected.len(), 1, "the selection is untouched");
        assert_eq!(super::pending(view), (0, 0, 0), "nothing was deleted");
        let text = view.live_chat_input().unwrap().read(cx).value().to_string();
        assert_eq!(text, format!("{add_key}h"));
        view.leave_live(false, cx);
    });
}

#[gpui::test]
fn a_link_that_is_not_a_session_joins_nothing(cx: &mut TestAppContext) {
    let window = new_window(cx);
    window
        .update(cx, |view, _, cx| {
            view.join_live_link("https://www.openstreetmap.org/", cx);
            assert!(!view.live.is_active());
            assert_eq!(live_layers(view), 0);
        })
        .unwrap();
}
