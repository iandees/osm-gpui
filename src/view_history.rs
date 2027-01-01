//! View > Previous View: the places the app has jumped the map away from.
//!
//! Only jumps are remembered (Zoom to ..., Go to Place and the like), so that
//! one step back undoes the last of them however far the map was then panned
//! or scrolled by hand.

use gpui::{Context, Window};
use osm_gpui::coordinates::LatLon;

use crate::{MapViewer, PreviousView};

/// How many steps back are kept.
const LIMIT: usize = 50;

impl MapViewer {
    /// Move the map to `center` at `zoom`, remembering where it was.
    pub(crate) fn jump_to(&mut self, center: LatLon, zoom: f64) {
        let before = (self.viewport.center(), self.viewport.zoom_level());
        self.viewport.pan_to(center);
        self.viewport.set_zoom(zoom);
        // A jump to where the map already is would be a step that does nothing.
        if (self.viewport.center(), self.viewport.zoom_level()) != before {
            if self.view_history.len() == LIMIT {
                self.view_history.remove(0);
            }
            self.view_history.push(before);
        }
    }

    pub(crate) fn on_previous_view(
        &mut self,
        _: &PreviousView,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.view_history.pop() {
            Some((center, zoom)) => {
                self.viewport.pan_to(center);
                self.viewport.set_zoom(zoom);
            }
            None => self.set_status(crate::tr!("status.no_previous_view")),
        }
        cx.notify();
    }
}
