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
fn a_pin_is_dropped_with_the_label_typed_for_it(cx: &mut TestAppContext) {
    use crate::live_session_ui::DrawTool;
    use gpui::{point, px, size, AppContext};
    use osm_gpui::edit_mode::EditMode;
    use osm_gpui::live_session::DrawingKind;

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
        view.join_live_link(LINK_A, cx);
        server_says(view, &welcome(false, &[]));
        view.live_pick_tool(DrawTool::Pin, cx);
        // A click on the map drops the pin; moving the pointer after it
        // leaves it where it is.
        assert!(view.live_draw_press(point(px(500.0), px(400.0)), cx));
        assert!(view.live_draw_release(cx));
        assert!(!view.live_pointer_moved(point(px(600.0), px(300.0)), cx));
        let st = view.live_session_state().unwrap();
        let st = st.lock().unwrap();
        let pin = st.draft.as_ref().expect("a pin waits for its label");
        assert_eq!(pin.kind, DrawingKind::Pin);
        assert_eq!(pin.coords.len(), 1);
        assert!(st.drawings.is_empty(), "not sent before it has a label");
    });
    // The panel draws the label box and gives it the keys.
    draw(vcx);
    let add_key = osm_gpui::keybindings::effective_spec(
        &osm_gpui::settings_store::snapshot(),
        EditMode::Add.shortcut_id(),
    );
    vcx.simulate_keystrokes(&format!("{add_key} space g a t e enter"));
    draw(vcx);

    viewer.update(vcx, |view, cx| {
        assert_eq!(view.mode(), EditMode::Select, "the keys went to the label");
        let st = view.live_session_state().unwrap();
        let st = st.lock().unwrap();
        assert!(st.draft.is_none());
        let pins: Vec<_> = st
            .drawings
            .iter()
            .filter(|d| d.kind == DrawingKind::Pin)
            .collect();
        assert_eq!(pins.len(), 1);
        assert_eq!(
            pins[0].label.as_deref(),
            Some(format!("{add_key} gate").as_str())
        );
        assert_eq!(pins[0].from, "p1");
        drop(st);

        // Another click drops another pin; switching the tool off drops it.
        assert!(view.live_draw_press(point(px(300.0), px(300.0)), cx));
        view.live_pick_tool(DrawTool::Pin, cx);
        let st = view.live_session_state().unwrap();
        assert!(st.lock().unwrap().draft.is_none());
        view.leave_live(false, cx);
    });
}

/// Apply what the server would send to the open session.
fn server_says(view: &crate::MapViewer, json: &str) {
    let state = view.live_session_state().expect("a session is open");
    state
        .lock()
        .unwrap()
        .apply(serde_json::from_str(json).unwrap());
}

/// A welcome with me (`p1`, a host when `host`) and `others` online.
fn welcome(host: bool, others: &[(&str, bool)]) -> String {
    let mut peers = vec![serde_json::json!({
        "id": "p1", "name": "me", "color": "#111111", "host": host, "online": true})];
    for (id, is_host) in others {
        peers.push(serde_json::json!({
            "id": id, "name": format!("name-{id}"), "color": "#222222",
            "host": is_host, "online": true}));
    }
    serde_json::json!({"t": "welcome", "self": "p1",
        "session": {"id": "aaaaaaaaaaaaaaaa", "passcode": true}, "peers": peers})
    .to_string()
}

#[gpui::test]
fn a_link_with_a_passcode_keeps_it_for_the_link_it_shares(cx: &mut TestAppContext) {
    let window = new_window(cx);
    window
        .update(cx, |view, _, cx| {
            view.join_live_link(&format!("{LINK_A}#p=k7x%20q2"), cx);
            let state = view.live_session_state().unwrap();
            assert_eq!(state.lock().unwrap().passcode.as_deref(), Some("k7x q2"));
            server_says(view, &welcome(false, &[]));
            assert_eq!(
                state.lock().unwrap().share_link(),
                format!("{LINK_A}#p=k7x%20q2")
            );
            view.leave_live(false, cx);
        })
        .unwrap();
}

#[gpui::test]
fn a_host_leaving_others_behind_is_offered_to_hand_over(cx: &mut TestAppContext) {
    let window = new_window(cx);
    window
        .update(cx, |view, _, cx| {
            // A host with someone else here: asked first, still in.
            view.join_live_link(LINK_A, cx);
            server_says(view, &welcome(true, &[("p2", false)]));
            view.request_leave_live(cx);
            assert!(view.live_leaving());
            assert!(view.live.is_active());

            // That someone leaves: there is nobody to hand to any more.
            server_says(
                view,
                r##"{"t":"peer","peer":{"id":"p2","name":"b","color":"#222222","online":false}}"##,
            );
            assert!(view.live_state_changed(cx));
            assert!(!view.live_leaving());

            // A host on their own ends it, and is out.
            view.request_leave_live(cx);
            assert!(!view.live.is_active());

            // Someone who is not a host just leaves.
            view.join_live_link(LINK_B, cx);
            server_says(view, &welcome(false, &[("p2", true)]));
            view.request_leave_live(cx);
            assert!(!view.live.is_active());
        })
        .unwrap();
}

#[gpui::test]
fn a_private_session_asks_for_its_passcode_and_a_refusal_leaves(cx: &mut TestAppContext) {
    use osm_gpui::live_session::{Refusal, Status};
    let window = new_window(cx);
    window
        .update(cx, |view, _, cx| {
            view.join_live_link(LINK_A, cx);
            let state = view.live_session_state().unwrap();
            // Refused for want of a passcode: the panel asks, the session stays.
            state.lock().unwrap().status = Status::NeedsPasscode { wrong: false };
            assert!(view.live_state_changed(cx));
            assert!(view.live.is_active());

            // Removed by a host: out, and told why.
            state.lock().unwrap().status = Status::Refused(Refusal::Removed);
            assert!(!view.live_state_changed(cx));
            assert!(!view.live.is_active());
            assert_eq!(
                crate::test_support::status_message(view).map(|s| s.to_string()),
                Some(osm_gpui::tr!("live.status.removed").to_string())
            );
        })
        .unwrap();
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
