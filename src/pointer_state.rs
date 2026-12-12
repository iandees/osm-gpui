//! What the mouse and keyboard modifiers are doing on the map right now.

use crate::{ContextMenuState, SnapTarget, TransformSession};
use osm_gpui::interaction::Interaction;

pub(crate) struct PointerState {
    /// Whether Space is currently held with the map focused; a left-drag
    /// then pans instead of selecting.
    pub(crate) space_held: bool,
    /// Current mouse interaction; see `osm_gpui::interaction` for the
    /// click/drag/box-select decision tree this drives.
    pub(crate) interaction: Interaction,
    /// What the pointer would snap onto right now (Add mode hover, or a
    /// single node being dragged), drawn as a highlight. See `SnapTarget`.
    pub(crate) snap_preview: Option<SnapTarget>,
    /// The modifier keys as of the last mouse move, click or modifier change;
    /// Improve Way mode reads it to preview and pick its operation.
    pub(crate) last_modifiers: gpui::Modifiers,
    /// Last known mouse position within the map area; drives live previews
    /// (e.g. Building mode) that need the cursor outside of a drag.
    pub(crate) last_mouse_pos: Option<gpui::Point<gpui::Pixels>>,
    /// The feature under the cursor that a click would select, if any
    /// (Select mode only). Drawn with the hover highlight.
    pub(crate) hovered: Option<osm_gpui::selection::FeatureRef>,
    /// A visible vertex that was pressed without being selected: the move-drag
    /// it started moves just this node, which becomes the selection once the
    /// drag passes the threshold.
    pub(crate) vertex_grab: Option<osm_gpui::selection::FeatureRef>,
    /// A midpoint handle pressed on a selected way (see `modes::midpoint`).
    pub(crate) midpoint_drag: Option<crate::modes::midpoint::MidpointDrag>,
    /// A selected building's roof or underside grabbed on the tilted map
    /// (see `modes::height_drag`).
    pub(crate) height_drag: Option<crate::modes::height_drag::HeightDrag>,
    /// An armed building-part tool (see `modes::part_tool`).
    pub(crate) part_tool: Option<crate::modes::part_tool::PartTool>,
    /// Improve Way mode: the node Shift has locked as the one being improved
    /// (layer, way, node), kept until Shift is released.
    pub(crate) improve_lock: Option<(osm_gpui::layers::LayerId, osm_gpui::ids::WayId, i64)>,
    /// The interactive Rotate in progress, if any (see `TransformSession`).
    pub(crate) transform_session: Option<TransformSession>,
    /// A chord-started Rotate (hold Cmd/Ctrl+Shift and move the pointer) has
    /// already run during this hold of the chord, so it must not restart
    /// (after Escape or a click) until the chord is released.
    pub(crate) rotate_chord_spent: bool,
    /// Window position of the last right-button press on the map, kept until
    /// the button is released: a release within `CLICK_SLOP` of it is a click
    /// (opens the context menu), anything further was a pan.
    pub(crate) right_press: Option<gpui::Point<gpui::Pixels>>,
    /// The left press now in progress began while an in-window menu was open
    /// (so it only closes the menu): the map ignores it and its release.
    pub(crate) menu_swallow_press: bool,
    /// The open right-click context menu, if any.
    pub(crate) context_menu: Option<ContextMenuState>,
}

impl Default for PointerState {
    fn default() -> Self {
        Self {
            space_held: false,
            interaction: Interaction::Idle,
            snap_preview: None,
            last_modifiers: gpui::Modifiers::none(),
            last_mouse_pos: None,
            hovered: None,
            vertex_grab: None,
            midpoint_drag: None,
            height_drag: None,
            part_tool: None,
            improve_lock: None,
            transform_session: None,
            rotate_chord_spent: false,
            right_press: None,
            menu_swallow_press: false,
            context_menu: None,
        }
    }
}
