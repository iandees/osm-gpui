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

/// A window as the app has it (the viewer inside gpui-component's Root,
/// which text inputs need), with a way to draw it.
struct PanelWindow {
    vcx: gpui::VisualTestContext,
    viewer: gpui::Entity<crate::MapViewer>,
    root: gpui::Entity<gpui_component::Root>,
}

impl PanelWindow {
    fn new(cx: &mut TestAppContext) -> Self {
        use gpui::AppContext;
        cx.update(gpui_component::init);
        let window = cx.add_window(|window, cx| {
            let viewer = cx.new(|cx| crate::MapViewer::new(window, cx));
            gpui_component::Root::new(viewer, window, cx)
        });
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).unwrap();
        let viewer = root
            .read_with(&vcx, |root, _| root.view().clone())
            .downcast()
            .unwrap();
        Self { vcx, viewer, root }
    }

    fn draw(&mut self) {
        use gpui::{point, px, size};
        let root = self.root.clone();
        self.vcx.draw(
            point(px(0.0), px(0.0)),
            size(
                gpui::AvailableSpace::Definite(px(1200.0)),
                gpui::AvailableSpace::Definite(px(800.0)),
            ),
            |_, _| gpui::AnyView::from(root),
        );
    }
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

#[gpui::test]
fn coming_back_to_a_session_is_the_same_person_and_still_host(cx: &mut TestAppContext) {
    use osm_gpui::live_session as live;
    const SERVER: &str = "http://127.0.0.1:9";
    const ID: &str = "cccccccccccccccc";
    let window = new_window(cx);
    window
        .update(cx, |view, _, cx| {
            // Joined as the host, with the passcode, from the host link.
            view.join_live_link(&format!("{SERVER}/s/{ID}#host=tok123&p=abcd2345"), cx);
            let first = live::saved_session(SERVER, ID).expect("kept");
            assert_eq!(first.host_token.as_deref(), Some("tok123"));
            view.leave_live(false, cx);

            // The plain link later (or after a restart): same key, host
            // again, and the passcode for the link it shares.
            view.join_live_link(&format!("{SERVER}/s/{ID}"), cx);
            let again = live::saved_session(SERVER, ID).unwrap();
            assert_eq!(again.key, first.key);
            let st = view.live_session_state().unwrap();
            {
                let st = st.lock().unwrap();
                assert_eq!(st.host_token.as_deref(), Some("tok123"));
                assert_eq!(st.passcode.as_deref(), Some("abcd2345"));
            }
            // The Join dialog offers it, without the passcode.
            assert_eq!(
                live::last_saved_session().map(|s| live::share_link(&s.server, &s.id, None)),
                Some(format!("{SERVER}/s/{ID}"))
            );

            // Once it ends there is nothing to come back to.
            server_says(view, r#"{"t":"session.end"}"#);
            view.live_state_changed(cx);
            assert!(!view.live.is_active());
            assert!(live::saved_session(SERVER, ID).is_none());
        })
        .unwrap();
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

            // That someone leaves: the question stays (now: end it, or
            // leave it open), and nothing has been sent.
            server_says(
                view,
                r##"{"t":"peer","peer":{"id":"p2","name":"b","color":"#222222","online":false}}"##,
            );
            assert!(view.live_state_changed(cx));
            assert!(view.live_leaving());
            assert!(view.live.is_active());

            // A host on their own is asked too, before anything ends.
            view.request_leave_live(cx);
            assert!(view.live_leaving());
            assert!(view.live.is_active());
            assert!(view.live_sent().is_empty());

            // Should the host stop being one, there is nothing to ask.
            server_says(
                view,
                r##"{"t":"peer","peer":{"id":"p1","name":"me","color":"#111111","host":false,"online":true}}"##,
            );
            view.live_state_changed(cx);
            assert!(!view.live_leaving());
            view.leave_live(false, cx);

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

#[gpui::test]
fn clicking_my_name_changes_it_and_my_colour_and_keeps_the_name(cx: &mut TestAppContext) {
    use osm_gpui::live_session as live;
    let mut w = PanelWindow::new(cx);
    w.viewer.update(&mut w.vcx, |view, cx| {
        view.join_live_link(LINK_A, cx);
        server_says(view, &welcome(false, &[]));
        view.live_sent();
    });
    w.draw();
    let viewer = w.viewer.clone();
    w.vcx.update(|window, cx| {
        viewer.update(cx, |view, cx| view.live_click_my_name(window, cx));
    });
    w.draw();
    // The box holds my name ("me") and has the keys: type a new one, then
    // Enter. The colour was left alone, so it is not sent.
    w.vcx
        .simulate_keystrokes("backspace backspace space A n a enter");
    w.draw();

    w.viewer.update(&mut w.vcx, |view, cx| {
        let sent = view.live_sent();
        assert_eq!(sent, vec![r#"{"t":"rename","name":"Ana"}"#.to_string()]);
        let saved = live::saved_session("http://127.0.0.1:9", "aaaaaaaaaaaaaaaa").unwrap();
        assert_eq!(saved.name.as_deref(), Some("Ana"));
        view.leave_live(false, cx);
    });
}

#[gpui::test]
fn erasing_takes_my_sketches_off_and_a_host_can_take_anyones(cx: &mut TestAppContext) {
    use crate::live_session_ui::DrawTool;
    use osm_gpui::coordinates::LatLon;
    let window = new_window(cx);
    window
        .update(cx, |view, _, cx| {
            view.viewport = crate::test_support::centered_viewport();
            let c = view.viewport.screen_to_geo(gpui::point(gpui::px(400.0), gpui::px(300.0)));
            let at = |dx: f64| format!("[{},{}]", c.lon + dx, c.lat);
            let screen = |view: &crate::MapViewer, dx: f64| {
                view.viewport.geo_to_screen(LatLon::new(c.lat, c.lon + dx))
            };
            let session = |host: bool| {
                format!(
                    r##"{{"t":"welcome","self":"p1","session":{{"id":"aaaaaaaaaaaaaaaa"}},
                    "peers":[{{"id":"p1","name":"me","color":"#111111","host":{host},"online":true}},
                             {{"id":"p2","name":"other","color":"#222222","online":true}}],
                    "drawings":[
                      {{"id":"d-p1-1","from":"p1","kind":"stroke","coords":[{a},{b}],"color":"#111111","width":4}},
                      {{"id":"d-p2-1","from":"p2","kind":"pin","coords":[{p}],"color":"#222222","width":3,"label":"x"}}],
                    "photos":[{{"id":"ph1","from":"p2","ts":1,"at":{q}}}]}}"##,
                    a = at(-0.001),
                    b = at(0.0),
                    p = at(0.002),
                    q = at(0.004),
                )
            };
            view.join_live_link(LINK_A, cx);
            server_says(view, &session(false));
            view.live_pick_tool(DrawTool::Erase, cx);
            view.live_sent();

            // Someone else's pin and photo stay; my stroke goes.
            let pin_tip = screen(view, 0.002);
            assert!(view.live_draw_press(pin_tip, cx));
            assert!(view.live_draw_release(cx));
            let photo = screen(view, 0.004);
            assert!(view.live_draw_press(gpui::point(photo.x, photo.y - gpui::px(30.0)), cx));
            assert!(view.live_sent().is_empty());
            let on_stroke = screen(view, -0.0005);
            view.live_draw_press(on_stroke, cx);
            assert_eq!(view.live_sent(), vec![r#"{"t":"draw.remove","id":"d-p1-1"}"#]);
            let st = view.live_session_state().unwrap();
            assert_eq!(st.lock().unwrap().drawings.len(), 1);

            // As a host, anyone's pin (by its head) and photo.
            server_says(view, &session(true));
            view.live_draw_press(gpui::point(pin_tip.x, pin_tip.y - gpui::px(20.0)), cx);
            view.live_draw_press(gpui::point(photo.x, photo.y - gpui::px(30.0)), cx);
            assert_eq!(
                view.live_sent(),
                vec![
                    r#"{"t":"draw.remove","id":"d-p2-1"}"#.to_string(),
                    r#"{"t":"photo.remove","id":"ph1"}"#.to_string(),
                ]
            );
            view.leave_live(false, cx);
        })
        .unwrap();
}
