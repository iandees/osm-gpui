//! Joining a live session: through Remote Control's `join_live_session` and
//! the Join dialog's link.

use crate::test_support::new_window;
use gpui::TestAppContext;
use osm_gpui::layers::LayerKind;
use osm_gpui::remote_control::Command;

/// Nothing listens on port 9, so the connection thread just keeps retrying
/// in the background; the app side is what is tested here.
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
