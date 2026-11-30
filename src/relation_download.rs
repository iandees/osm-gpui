//! Downloading the members of a relation that the loaded data is missing, from
//! the right-click menu of a relation in the side panel.
//!
//! A relation's members are often only partly loaded: a route is bigger than
//! the area that was downloaded. The server's `relation/#id/full` returns the
//! relation with its member nodes and ways and those ways' nodes, which merge
//! into the layer like any other download, keeping local edits.

use gpui::{Context, Window};
use schemars::JsonSchema;
use serde::Deserialize;

use osm_gpui::ids::{NodeId, RelationId, WayId};
use osm_gpui::layers::LayerId;
use osm_gpui::{auth, settings_store, tr};

use crate::MapViewer;

/// Action: download what is missing of relation `relation` in layer `layer`.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema, gpui::Action)]
#[action(namespace = relations)]
#[serde(deny_unknown_fields)]
pub(crate) struct DownloadRelationMembers {
    pub(crate) layer: u64,
    pub(crate) relation: i64,
}

impl MapViewer {
    /// How many members of the relation aren't fully loaded in the layer
    /// (see `osm_gpui::relations::missing_members`).
    pub(crate) fn missing_member_count(&self, layer_id: LayerId, relation_id: RelationId) -> usize {
        let Some(editable) = self
            .layer_manager
            .find_layer(layer_id)
            .and_then(|l| l.as_editable())
        else {
            return 0;
        };
        let Some(relation) = editable.relation(relation_id) else {
            return 0;
        };
        let node = |id: NodeId| editable.node_lat_lon(id);
        let way_nodes = |id: WayId| editable.way_node_ids(id);
        let find = |id: RelationId| editable.relation(id);
        let lookup = osm_gpui::relations::MemberLookup {
            node: &node,
            way_nodes: &way_nodes,
            relation: &find,
        };
        osm_gpui::relations::missing_members(&relation, &lookup).len()
    }

    pub(crate) fn on_download_relation_members(
        &mut self,
        action: &DownloadRelationMembers,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let layer_id = LayerId(action.layer);
        let id = action.relation;
        if self.missing_member_count(layer_id, RelationId(id)) == 0 {
            self.set_status(tr!("status.relation_members.none", id = id));
            cx.notify();
            return;
        }
        self.set_status(tr!("status.relation_members.downloading", id = id));
        cx.notify();

        let http = self.http.clone();
        let base_url = settings_store::api_base_url();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    // Like a map download, this works anonymously: the token
                    // is used only if it is already loaded.
                    let token = auth::fresh_token_if_loaded(
                        http.as_ref(),
                        &auth::oauth_base_for(&base_url),
                    )
                    .map(|t| t.access_token);
                    osm_gpui::osm_api::fetch_relation_full_with(
                        http.as_ref(),
                        &base_url,
                        token.as_deref(),
                        id,
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let message = match result {
                    Ok(data) => match this
                        .layer_manager
                        .find_layer_mut(layer_id)
                        .and_then(|l| l.as_editable_mut())
                    {
                        Some(editable) => {
                            let stats = editable.merge_download(data);
                            this.data_generation += 1;
                            tr!(
                                "status.relation_members.done",
                                id = id,
                                summary = stats.summary()
                            )
                        }
                        // The layer was closed while the request ran.
                        None => return,
                    },
                    Err(e) => tr!(
                        "status.relation_members.failed",
                        id = id,
                        detail = e.to_string()
                    ),
                };
                this.set_status(message);
                cx.notify();
            });
        })
        .detach();
    }
}
