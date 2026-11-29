//! Pacing for animation frames.
//!
//! `Window::request_animation_frame` asks for a frame as soon as the current
//! one is done, and frames are not tied to the display's refresh: a fade or a
//! label settle that asks every frame got drawn about 2000 times a second
//! (measured while panning), flooding the GPU and the compositor with frames
//! nobody can see. [`request_frame`] is the same request, but no more often
//! than [`MIN_INTERVAL`] (about 120 a second); a request that comes sooner is
//! held back until the interval is up, so an animation still gets its last
//! frame.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use gpui::Window;

/// The shortest time between two animation-frame requests.
pub const MIN_INTERVAL: Duration = Duration::from_millis(8);

#[derive(Default)]
struct State {
    /// When a frame was last requested.
    last: Option<Instant>,
    /// A held-back request is waiting for its timer.
    pending: bool,
}

static STATE: Mutex<State> = Mutex::new(State {
    last: None,
    pending: false,
});

/// What [`request_frame`] should do now, given the last request and whether a
/// held-back one is waiting.
#[derive(Debug, PartialEq)]
enum Decision {
    /// Ask for the frame now.
    Now,
    /// Ask again after this long.
    After(Duration),
    /// A held-back request already covers this one.
    Covered,
}

fn decide(last: Option<Instant>, pending: bool, now: Instant) -> Decision {
    if pending {
        return Decision::Covered;
    }
    match last {
        Some(last) if now.saturating_duration_since(last) < MIN_INTERVAL => {
            Decision::After(MIN_INTERVAL - now.saturating_duration_since(last))
        }
        _ => Decision::Now,
    }
}

/// `window.request_animation_frame()`, at most once per [`MIN_INTERVAL`].
pub fn request_frame(window: &mut Window) {
    let now = Instant::now();
    let decision = {
        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        let decision = decide(state.last, state.pending, now);
        match decision {
            Decision::Now => state.last = Some(now),
            Decision::After(_) => state.pending = true,
            Decision::Covered => {}
        }
        decision
    };
    match decision {
        Decision::Now => window.request_animation_frame(),
        Decision::Covered => {}
        Decision::After(wait) => {
            // The view being painted now; `request_animation_frame` itself
            // can only be called while one is, which the timer is not.
            let view = window.current_view();
            // Painting has no app handle; the next-frame callback does.
            window.on_next_frame(move |window, cx| {
                window
                    .spawn(cx, async move |cx| {
                        cx.background_executor().timer(wait).await;
                        let _ = cx.update(|_, app| {
                            let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
                            state.pending = false;
                            state.last = Some(Instant::now());
                            drop(state);
                            app.notify(view);
                        });
                    })
                    .detach();
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_request_goes_through() {
        assert_eq!(decide(None, false, Instant::now()), Decision::Now);
    }

    #[test]
    fn a_request_right_after_another_waits_out_the_interval() {
        let t0 = Instant::now();
        let at = t0 + Duration::from_millis(1);
        assert_eq!(
            decide(Some(t0), false, at),
            Decision::After(MIN_INTERVAL - Duration::from_millis(1))
        );
    }

    #[test]
    fn a_request_after_the_interval_goes_through() {
        let t0 = Instant::now();
        assert_eq!(decide(Some(t0), false, t0 + MIN_INTERVAL), Decision::Now);
    }

    #[test]
    fn requests_while_one_is_held_back_add_nothing() {
        let t0 = Instant::now();
        assert_eq!(
            decide(Some(t0), true, t0 + Duration::from_millis(2)),
            Decision::Covered
        );
    }
}
