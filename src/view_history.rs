//! View > Previous View and Next View: the places the app has jumped the map
//! away from, and back and forth between them.
//!
//! Only jumps are remembered (Zoom to ..., Go to Place and the like), so that
//! one step back undoes the last of them however far the map was then panned
//! or scrolled by hand.

use gpui::{Context, Window};
use osm_gpui::coordinates::LatLon;

use crate::{MapViewer, NextView, PreviousView};

/// How many steps back are kept.
const LIMIT: usize = 50;

/// Where the map was: its centre and zoom.
type View = (LatLon, f64);

#[derive(Default)]
pub(crate) struct ViewHistory {
    /// Views to go back to, newest last.
    back: Vec<View>,
    /// Views gone back from, the next one to return to last.
    forward: Vec<View>,
}

impl MapViewer {
    fn current_view(&self) -> View {
        (self.viewport.center(), self.viewport.zoom_level())
    }

    fn show_view(&mut self, (center, zoom): View) {
        self.viewport.pan_to(center);
        self.viewport.set_zoom(zoom);
    }

    /// Move the map to `center` at `zoom`, remembering where it was.
    pub(crate) fn jump_to(&mut self, center: LatLon, zoom: f64) {
        let before = self.current_view();
        self.show_view((center, zoom));
        // A jump to where the map already is would be a step that does nothing.
        if self.current_view() != before {
            if self.view_history.back.len() == LIMIT {
                self.view_history.back.remove(0);
            }
            self.view_history.back.push(before);
            // Going somewhere new leaves the views gone back from behind.
            self.view_history.forward.clear();
        }
    }

    pub(crate) fn on_previous_view(
        &mut self,
        _: &PreviousView,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.view_history.back.pop() {
            Some(view) => {
                let here = self.current_view();
                self.view_history.forward.push(here);
                self.show_view(view);
            }
            None => self.set_status(crate::tr!("status.no_previous_view")),
        }
        cx.notify();
    }

    pub(crate) fn on_next_view(&mut self, _: &NextView, _: &mut Window, cx: &mut Context<Self>) {
        match self.view_history.forward.pop() {
            Some(view) => {
                let here = self.current_view();
                self.view_history.back.push(here);
                self.show_view(view);
            }
            None => self.set_status(crate::tr!("status.no_next_view")),
        }
        cx.notify();
    }
}
