//! An extension's access to the editing layer: the data snapshot its calls
//! read, its edits (applied as one undo step each) and its selection
//! requests, and noticing when the data changed so subscribers hear of it.

use std::sync::Arc;

use osm_gpui::extensions::edit::{apply_ops, resolve_refs, Handles};
use osm_gpui::extensions::runtime::{EditOp, FeatureRef as ExtFeatureRef};
use osm_gpui::layers::LayerId;
use osm_gpui::osm::OsmData;
use osm_gpui::selection::FeatureRef;
use osm_gpui::tr;

use crate::selection_actions::record_edit;
use crate::undo::{EditLabel, UndoableAction};
use crate::MapViewer;

impl MapViewer {
    /// The layer extensions read and change: the active one, else the first
    /// OSM data layer.
    pub(crate) fn extension_data_layer(&self) -> Option<LayerId> {
        let editable = |id: LayerId| {
            self.layer_manager
                .find_layer(id)
                .is_some_and(|l| l.as_osm().is_some())
        };
        self.active_layer.filter(|id| editable(*id)).or_else(|| {
            self.layer_manager
                .layers()
                .iter()
                .find(|l| l.as_osm().is_some())
                .map(|l| l.id())
        })
    }

    /// A snapshot of that layer's data (cheap: it shares the layer's).
    pub(crate) fn extension_data(&self) -> Option<Arc<OsmData>> {
        let id = self.extension_data_layer()?;
        self.layer_manager.find_layer(id)?.as_osm()?.get_osm_data()
    }

    /// Changes whenever the data an extension would read has.
    pub(crate) fn extension_data_key(&self) -> (u64, u64, u64) {
        let layer = self
            .extension_data_layer()
            .and_then(|id| self.layer_manager.find_layer(id))
            .and_then(|l| l.as_osm())
            .map_or(0, |l| l.edit_revision());
        (self.undo_stack.revision, self.data_generation, layer)
    }

    /// Apply an extension's `edit`: all of it as one undo step, or none of it.
    pub(crate) fn apply_extension_edit(
        &mut self,
        extension: &str,
        label: String,
        ops: Vec<EditOp>,
        handles: &mut Handles,
    ) {
        if self.refuse_edit_during_upload() {
            return;
        }
        let name = self.extension_name(extension);
        let Some(layer_id) = self.extension_data_layer() else {
            self.set_status(tr!("extensions.no_data_layer", name = name));
            return;
        };
        let Some(editable) = self
            .layer_manager
            .find_layer_mut(layer_id)
            .and_then(|l| l.as_editable_mut())
        else {
            self.set_status(tr!("extensions.no_data_layer", name = name));
            return;
        };
        // Handles made by a refused edit are forgotten with it.
        let mut made = handles.clone();
        match record_edit(layer_id, editable, |rec| apply_ops(rec, &ops, &mut made)) {
            Ok(((), recorded)) => {
                *handles = made;
                if !recorded.is_empty() {
                    self.undo_stack.push(UndoableAction::edit(
                        layer_id,
                        EditLabel::Text(label),
                        recorded,
                    ));
                }
            }
            Err(detail) => {
                self.set_status(tr!("extensions.edit_refused", name = name, detail = detail));
            }
        }
    }

    /// Apply an extension's `select`.
    pub(crate) fn apply_extension_select(&mut self, refs: Vec<ExtFeatureRef>, handles: &Handles) {
        let Some(layer_id) = self.extension_data_layer() else {
            return;
        };
        let selection: Vec<FeatureRef> = resolve_refs(handles, &refs)
            .into_iter()
            .filter(|&(kind, id)| {
                self.layer_manager
                    .find_layer(layer_id)
                    .and_then(|l| l.as_editable())
                    .is_some_and(|e| e.has_feature(kind, id))
            })
            .map(|(kind, id)| FeatureRef { layer_id, kind, id })
            .collect();
        self.set_selection(selection);
    }
}
