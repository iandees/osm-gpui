//! Changing a building's heights by dragging it on the tilted map, as in the
//! `building-3d` extension: in Select mode, press the roof of a selected
//! building or part and drag up or down to change its `height`; hold Shift
//! to lift the whole part (`min_height` and `height` together); press the
//! underside of a raised part to change its `min_height`. The part is drawn
//! at its new heights while dragging, and the release writes the tags as one
//! undo step (rescaling `building:levels` to match when it is tagged).

use gpui::{Pixels, Point};
use osm_gpui::interaction::DRAG_THRESHOLD;
use osm_gpui::layers::LayerId;
use osm_gpui::map3d::buildings::Face;
use osm_gpui::map3d::edit::{
    apply_vertical, drag_height, format_height, grabbed, retag_heights, snap_height, Heights,
    VerticalEdit,
};
use osm_gpui::selection::{FeatureKind, FeatureRef};

use crate::selection_actions::{record_edit, refused};
use crate::undo::{EditLabel, UndoableAction};
use crate::MapViewer;

/// Other buildings' heights within this many metres pull a drag onto them.
const SNAP_TOLERANCE_M: f64 = 0.5;
/// How far around the part (metres) other buildings count for snapping.
const SNAP_REACH_M: f64 = 60.0;

/// A grabbed roof or underside.
pub(crate) struct HeightDrag {
    layer_id: LayerId,
    way: i64,
    edit: VerticalEdit,
    /// The point grabbed: Mercator x, y and height in Mercator meters.
    anchor: [f64; 3],
    merc_per_m: f64,
    start: Heights,
    current: Heights,
    down: Point<Pixels>,
    moved: bool,
}

impl MapViewer {
    /// A Select-mode press on the roof or underside of a selected building
    /// on the tilted map starts a height drag. Returns whether it did.
    pub(crate) fn height_drag_press(
        &mut self,
        position: Point<Pixels>,
        modifiers: gpui::Modifiers,
    ) -> bool {
        self.pointer.height_drag = None;
        if !self.viewport.is_perspective() {
            return false;
        }
        let Some(layer_id) = self.active_layer else {
            return false;
        };
        let Some(osm) = self
            .layer_manager
            .find_layer(layer_id)
            .and_then(|l| l.as_osm())
        else {
            return false;
        };
        let Some(pick) = osm.pick_building(&self.viewport, position) else {
            return false;
        };
        let selected = self
            .selected
            .iter()
            .any(|f| f.layer_id == layer_id && f.kind == FeatureKind::Way && f.id == pick.way);
        if !selected {
            return false;
        }
        let edit = match pick.face {
            Face::Roof if modifiers.shift => VerticalEdit::Lift,
            Face::Roof => VerticalEdit::Top,
            Face::Bottom => VerticalEdit::Bottom,
            // Walls are for reshaping the footprint (not yet here).
            Face::Wall(_) => return false,
        };
        let Some(start) = osm.building_heights(pick.way) else {
            return false;
        };
        let merc_per_m = osm.building_merc_per_m();
        self.pointer.interaction = osm_gpui::interaction::Interaction::Idle;
        self.pointer.height_drag = Some(HeightDrag {
            layer_id,
            way: pick.way,
            edit,
            anchor: pick.at,
            merc_per_m,
            start,
            current: start,
            down: position,
            moved: false,
        });
        true
    }

    /// Pointer movement during a height drag. Returns whether one is in
    /// progress (the move is then fully handled).
    pub(crate) fn height_drag_move(
        &mut self,
        position: Point<Pixels>,
        modifiers: gpui::Modifiers,
        left_pressed: bool,
    ) -> bool {
        if self.pointer.height_drag.is_none() {
            return false;
        }
        if !left_pressed {
            self.cancel_height_drag();
            return false;
        }
        let (origin, dir) = self
            .viewport
            .projector()
            .ray(position.x.as_f32(), position.y.as_f32());
        let Some(drag) = self.pointer.height_drag.as_mut() else {
            return false;
        };
        let (dx, dy) = (
            position.x.as_f32() - drag.down.x.as_f32(),
            position.y.as_f32() - drag.down.y.as_f32(),
        );
        drag.moved |= dx.hypot(dy) >= DRAG_THRESHOLD;
        if !drag.moved {
            return true;
        }
        let Some(z) = drag_height(origin, dir, drag.anchor) else {
            return true;
        };
        // How far the grabbed point has gone up or down, in metres.
        let delta_m = (z - drag.anchor[2]) / drag.merc_per_m;
        let raw = grabbed(drag.start, drag.edit) + delta_m;
        let (layer_id, way, anchor, merc_per_m) =
            (drag.layer_id, drag.way, drag.anchor, drag.merc_per_m);
        let osm = self
            .layer_manager
            .find_layer(layer_id)
            .and_then(|l| l.as_osm());
        let candidates = if osm_gpui::snap::snapping_disabled(modifiers.alt, modifiers.control) {
            Vec::new()
        } else {
            osm.map(|o| {
                o.building_heights_near(way, anchor[0], anchor[1], SNAP_REACH_M * merc_per_m)
            })
            .unwrap_or_default()
        };
        let Some(drag) = self.pointer.height_drag.as_mut() else {
            return false;
        };
        let value = snap_height(raw, &candidates, SNAP_TOLERANCE_M);
        drag.current = apply_vertical(drag.start, drag.edit, value);
        let (current, edit) = (drag.current, drag.edit);
        if let Some(osm) = osm {
            osm.set_building_preview(Some((way, current)));
        }
        self.set_status(match edit {
            VerticalEdit::Top => format!("height {} m", format_height(current.top)),
            VerticalEdit::Bottom => format!("min_height {} m", format_height(current.min)),
            VerticalEdit::Lift => format!(
                "min_height {} m, height {} m",
                format_height(current.min),
                format_height(current.top)
            ),
        });
        true
    }

    /// Abandon a height drag (Escape, or the button let go elsewhere).
    /// Returns whether there was one.
    pub(crate) fn cancel_height_drag(&mut self) -> bool {
        let Some(drag) = self.pointer.height_drag.take() else {
            return false;
        };
        if let Some(osm) = self
            .layer_manager
            .find_layer(drag.layer_id)
            .and_then(|l| l.as_osm())
        {
            osm.set_building_preview(None);
        }
        true
    }

    /// The left button came up. Returns whether a height drag was in
    /// progress: one that moved writes the new heights; a press that did not
    /// move is a plain click.
    pub(crate) fn height_drag_release(
        &mut self,
        event: &gpui::MouseUpEvent,
        up_pos: Point<Pixels>,
        cx: &mut gpui::Context<Self>,
    ) -> bool {
        let Some(drag) = self.pointer.height_drag.as_ref() else {
            return false;
        };
        let (moved, layer_id, way, start, current) = (
            drag.moved,
            drag.layer_id,
            drag.way,
            drag.start,
            drag.current,
        );
        self.cancel_height_drag();
        if !moved {
            self.handle_map_click(
                up_pos,
                event.modifiers.shift,
                event.click_count,
                osm_gpui::snap::snapping_disabled(event.modifiers.alt, event.modifiers.control),
                cx,
            );
            cx.notify();
            return true;
        }
        if current == start || self.refuse_edit_during_upload() {
            cx.notify();
            return true;
        }
        let Some(editable) = self
            .layer_manager
            .find_layer_mut(layer_id)
            .and_then(|l| l.as_editable_mut())
        else {
            return true;
        };
        let feature = FeatureRef {
            layer_id,
            kind: FeatureKind::Way,
            id: way,
        };
        let Some(before) = editable.feature_tags(&feature) else {
            return true;
        };
        let after = retag_heights(&before, start, current);
        let result = record_edit(layer_id, editable, |rec| {
            let mut keys: Vec<&String> = before.keys().chain(after.keys()).collect();
            keys.sort();
            keys.dedup();
            for key in keys {
                match (before.get(key), after.get(key)) {
                    (a, Some(b)) if a != Some(b) => rec
                        .set_tag(FeatureKind::Way, way, key, b)
                        .map_err(refused)?,
                    (Some(_), None) => rec
                        .remove_tag(FeatureKind::Way, way, key)
                        .map_err(refused)?,
                    _ => {}
                }
            }
            Ok(())
        });
        match result {
            Ok(((), ops)) if !ops.is_empty() => {
                let label = format!("Set building height to {} m", format_height(current.top));
                self.undo_stack.push(UndoableAction::edit(
                    layer_id,
                    EditLabel::Text(label.clone()),
                    ops,
                ));
                self.set_status(label);
            }
            Ok(_) => {}
            Err(message) => self.set_status(message),
        }
        cx.notify();
        true
    }
}
