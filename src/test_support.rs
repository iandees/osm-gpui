//! Shared fixtures for the tests that drive a `MapViewer` directly: a window
//! with a viewport and one OSM layer, a small data builder, and a `Session`
//! wrapper with the inspection helpers the edge-case tests use.

use crate::{EditMode, MapViewer};
use gpui::{px, size, Context, TestAppContext, Window, WindowHandle};
use osm_gpui::coordinates::LatLon;
use osm_gpui::layers::diff::LayerDiff;
use osm_gpui::layers::osm_layer::OsmLayer;
use osm_gpui::layers::{EditableLayer, LayerId};
use osm_gpui::osm::{MemberType, OsmData, OsmMember, OsmNode, OsmRelation, OsmWay};
use osm_gpui::selection::{FeatureKind, FeatureRef};
use osm_gpui::tags::Tags;
use osm_gpui::viewport::Viewport;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use osm_gpui::ids::{NodeId, RelationId, WayId};
pub(crate) use osm_gpui::selection::FeatureKind::{Node as N, Relation as R, Way as W};

/// Builds a server-side data set (everything has a positive id and version 3
/// unless the id is negative).
#[derive(Default)]
pub(crate) struct Build {
    pub(crate) data: Option<OsmData>,
}

pub(crate) fn tag_map(tags: &[(&str, &str)]) -> Tags {
    Tags::from(tags)
}

impl Build {
    pub(crate) fn new() -> Self {
        Build {
            data: Some(OsmData {
                nodes: HashMap::new(),
                ways: HashMap::new(),
                relations: Vec::new(),
                bounds: Vec::new(),
            }),
        }
    }
    pub(crate) fn d(&mut self) -> &mut OsmData {
        self.data.as_mut().unwrap()
    }
    /// A node on a rough grid derived from its id (distinct, near 40N 74W).
    pub(crate) fn node(mut self, id: i64, tags: &[(&str, &str)]) -> Self {
        let a = id.unsigned_abs() as f64;
        self.d().nodes.insert(
            NodeId(id),
            OsmNode {
                id: NodeId(id),
                lat: 40.0 + (a % 7.0) * 0.0004,
                lon: -74.0 + a * 0.0003,
                version: 3,
                tags: tag_map(tags),
            },
        );
        self
    }
    /// A node at an exact position.
    pub(crate) fn node_at(mut self, id: i64, lat: f64, lon: f64) -> Self {
        self.d().nodes.insert(
            NodeId(id),
            OsmNode {
                id: NodeId(id),
                lat,
                lon,
                version: 3,
                tags: Tags::new(),
            },
        );
        self
    }
    pub(crate) fn nodes(mut self, ids: &[i64]) -> Self {
        for &id in ids {
            self = self.node(id, &[]);
        }
        self
    }
    pub(crate) fn way(mut self, id: i64, nodes: &[i64], tags: &[(&str, &str)]) -> Self {
        self.d().ways.insert(
            WayId(id),
            OsmWay {
                id: WayId(id),
                nodes: NodeId::from_raw_vec(nodes),
                version: 3,
                tags: tag_map(tags),
            },
        );
        self
    }
    pub(crate) fn relation(
        mut self,
        id: i64,
        tags: &[(&str, &str)],
        members: &[(MemberType, i64, &str)],
    ) -> Self {
        self.d().relations.push(OsmRelation {
            id: RelationId(id),
            version: 2,
            tags: tag_map(tags),
            members: members
                .iter()
                .map(|&(member_type, reference, role)| OsmMember {
                    member_type,
                    reference,
                    role: role.to_string(),
                })
                .collect(),
        });
        self
    }
    pub(crate) fn done(self) -> OsmData {
        self.data.unwrap()
    }
}

pub(crate) fn wm(id: i64, role: &str) -> (MemberType, i64, &str) {
    (MemberType::Way, id, role)
}
pub(crate) fn nm(id: i64, role: &str) -> (MemberType, i64, &str) {
    (MemberType::Node, id, role)
}
pub(crate) fn rm(id: i64, role: &str) -> (MemberType, i64, &str) {
    (MemberType::Relation, id, role)
}

/// Everything about a layer's data that an undo must restore exactly.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Snap {
    pub(crate) nodes: BTreeMap<i64, (osm_gpui::coordinates::LatLon, TagList)>,
    pub(crate) ways: BTreeMap<i64, (Vec<i64>, TagList)>,
    pub(crate) relations: BTreeMap<i64, (TagList, Vec<MemberRow>)>,
}

type MemberRow = (String, i64, String);

type TagList = Vec<(String, String)>;

pub(crate) struct Session<'a, 'c> {
    pub view: &'a mut MapViewer,
    pub cx: &'a mut Context<'c, MapViewer>,
    pub layer: LayerId,
}

/// The viewport centre every fixture uses.
pub(crate) const LAT: f64 = 40.0;
pub(crate) const LON: f64 = -74.0;

/// Run `f` against a fresh window whose viewport is centred on (`LAT`, `LON`)
/// at zoom 18, 800x600, with no layers.
pub(crate) fn with_view(
    cx: &mut TestAppContext,
    f: impl FnOnce(&mut MapViewer, &mut Window, &mut Context<MapViewer>) + 'static,
) {
    let window = new_window(cx);
    window
        .update(cx, |view, window, cx| f(view, window, cx))
        .unwrap();
}

/// The viewport every fixture uses: centred on (`LAT`, `LON`) at zoom 18,
/// 800x600.
pub(crate) fn centered_viewport() -> Viewport {
    Viewport::new(LatLon::new(LAT, LON), 18.0, size(px(800.0), px(600.0)))
}

/// A fresh headless window with `centered_viewport` and no layers, for tests
/// that keep the handle and update it several times.
pub(crate) fn new_window(cx: &mut TestAppContext) -> WindowHandle<MapViewer> {
    cx.update(gpui_component::init);
    let window = cx.add_window(MapViewer::new);
    window
        .update(cx, |view, _window, _cx| {
            view.viewport = centered_viewport();
        })
        .unwrap();
    window
}

/// Add an OSM layer holding `data`, make it the active layer and enter edit
/// mode `mode`.
pub(crate) fn activate_osm_layer(
    view: &mut MapViewer,
    name: &str,
    data: OsmData,
    mode: EditMode,
) -> LayerId {
    let layer = add_osm_layer(view, name, data);
    view.active_layer = Some(layer);
    view.enter_mode(mode);
    layer
}

/// `new_window` with `activate_osm_layer` already applied, returning the handle.
pub(crate) fn osm_window(
    cx: &mut TestAppContext,
    name: &'static str,
    data: OsmData,
    mode: EditMode,
) -> WindowHandle<MapViewer> {
    let window = new_window(cx);
    window
        .update(cx, |view, _window, _cx| {
            activate_osm_layer(view, name, data, mode);
        })
        .unwrap();
    window
}

/// Add an OSM layer holding `data` as its server baseline. It is not made
/// the active layer.
pub(crate) fn add_osm_layer(view: &mut MapViewer, name: &str, data: OsmData) -> LayerId {
    let id = view.layer_manager.alloc_id();
    view.layer_manager
        .add_layer(Box::new(OsmLayer::new_with_data(
            id,
            name.to_string(),
            Arc::new(data),
        )));
    id
}

pub(crate) fn empty_data() -> OsmData {
    Build::new().done()
}

/// Run `f` against a view whose active layer holds `data` as its server
/// baseline, in edit mode `mode`.
pub(crate) fn with_osm(
    cx: &mut TestAppContext,
    data: OsmData,
    mode: EditMode,
    f: impl FnOnce(&mut MapViewer, &mut Window, &mut Context<MapViewer>, LayerId) + 'static,
) {
    with_view(cx, move |view, window, cx| {
        let layer = activate_osm_layer(view, "Net", data, mode);
        f(view, window, cx, layer);
    });
}

/// `with_osm` for tests written against a `Session`.
pub(crate) fn with_session_in(
    cx: &mut TestAppContext,
    data: OsmData,
    mode: EditMode,
    f: impl FnOnce(&mut Session<'_, '_>) + 'static,
) {
    with_osm(cx, data, mode, |view, _window, cx, layer| {
        f(&mut Session { view, cx, layer })
    });
}

/// Run `f` against a view in Select mode whose active layer holds `data` as
/// its server baseline.
pub(crate) fn with_session(
    cx: &mut TestAppContext,
    data: OsmData,
    f: impl FnOnce(&mut Session<'_, '_>) + 'static,
) {
    with_session_in(cx, data, EditMode::Select, f);
}

pub(crate) fn editable_layer(view: &MapViewer, layer: LayerId) -> &dyn EditableLayer {
    view.layer_manager
        .find_layer(layer)
        .unwrap()
        .as_editable()
        .unwrap()
}

pub(crate) fn editable_layer_mut(view: &mut MapViewer, layer: LayerId) -> &mut dyn EditableLayer {
    view.layer_manager
        .find_layer_mut(layer)
        .unwrap()
        .as_editable_mut()
        .unwrap()
}

/// The tags of `kind` `id` in `layer`, sorted; `None` when it is not there.
pub(crate) fn sorted_tags(
    view: &MapViewer,
    layer: LayerId,
    kind: FeatureKind,
    id: i64,
) -> Option<Vec<(String, String)>> {
    editable_layer(view, layer)
        .feature_tags(&FeatureRef {
            layer_id: layer,
            kind,
            id,
        })
        .map(|tags| tags.to_sorted_vec())
}

pub(crate) fn ways_using_node(view: &MapViewer, layer: LayerId, node: i64) -> Vec<i64> {
    editable_layer(view, layer)
        .ways_using_node(NodeId(node))
        .into_iter()
        .map(|w| w.get())
        .collect()
}

/// The `(reference, role)` pairs of relation `relation` in `layer`, in order.
pub(crate) fn relation_member_list(
    view: &MapViewer,
    layer: LayerId,
    relation: i64,
) -> Vec<(i64, String)> {
    editable_layer(view, layer)
        .relation(RelationId(relation))
        .unwrap()
        .members
        .iter()
        .map(|m| (m.reference, m.role.clone()))
        .collect()
}

/// What `layer` would upload now.
pub(crate) fn layer_diff(view: &MapViewer, layer: LayerId) -> LayerDiff {
    view.layer_manager
        .find_layer(layer)
        .unwrap()
        .as_osm()
        .unwrap()
        .diff_for_upload()
}

/// Make exactly `items` of `layer` the selection.
pub(crate) fn select_features(view: &mut MapViewer, layer: LayerId, items: &[(FeatureKind, i64)]) {
    let list = items
        .iter()
        .map(|&(kind, id)| FeatureRef {
            layer_id: layer,
            kind,
            id,
        })
        .collect();
    view.set_selection(list);
}

pub(crate) fn status_message(view: &MapViewer) -> Option<&str> {
    view.status_message.as_ref().map(|(m, _)| m.as_str())
}

/// Undo the newest step the way the Undo action does.
pub(crate) fn undo_step(view: &mut MapViewer) {
    let action = view.undo_stack.undo().expect("something to undo");
    view.apply_undo_action(&action, false);
}

/// Redo the newest undone step the way the Redo action does.
pub(crate) fn redo_step(view: &mut MapViewer) {
    let action = view.undo_stack.redo().expect("something to redo");
    view.apply_undo_action(&action, true);
}

pub(crate) fn way_node_ids(view: &MapViewer, layer: LayerId, way: i64) -> Option<Vec<i64>> {
    editable_layer(view, layer)
        .way_node_ids(WayId(way))
        .map(|nodes| NodeId::to_raw_vec(&nodes))
}

pub(crate) fn node_lat_lon(
    view: &MapViewer,
    layer: LayerId,
    id: i64,
) -> Option<osm_gpui::coordinates::LatLon> {
    editable_layer(view, layer).node_lat_lon(NodeId(id))
}

/// (node count, way count) of the OSM layer `layer`.
pub(crate) fn osm_counts(view: &MapViewer, layer: LayerId) -> (usize, usize) {
    let l = view.layer_manager.find_layer(layer).unwrap();
    let osm = l.as_osm().unwrap();
    let data = osm.get_osm_data().unwrap();
    (data.nodes.len(), data.ways.len())
}

impl Session<'_, '_> {
    pub(crate) fn editable(&self) -> &dyn EditableLayer {
        editable_layer(self.view, self.layer)
    }
    pub(crate) fn editable_mut(&mut self) -> &mut dyn EditableLayer {
        editable_layer_mut(self.view, self.layer)
    }
    pub(crate) fn feature(&self, kind: FeatureKind, id: i64) -> FeatureRef {
        FeatureRef {
            layer_id: self.layer,
            kind,
            id,
        }
    }
    pub(crate) fn select(&mut self, items: &[(FeatureKind, i64)]) {
        select_features(self.view, self.layer, items);
    }
    /// Run a selection action the way the toolbar / shortcut does. Returns
    /// whether it recorded an undo step.
    ///
    /// A Delete that changes relations is asked about first; this answers
    /// yes. Use [`Self::act_unconfirmed`] to see the question instead.
    pub(crate) fn act(&mut self, action: &str) -> bool {
        self.view.relation_delete_confirmed = true;
        let recorded = self.act_unconfirmed(action);
        self.view.relation_delete_confirmed = false;
        recorded
    }
    /// Like [`Self::act`], but without answering the confirmation a Delete
    /// that changes relations asks for.
    pub(crate) fn act_unconfirmed(&mut self, action: &str) -> bool {
        let before = self.view.undo_stack.revision;
        self.view.run_selection_action(action, self.cx);
        self.view.undo_stack.revision != before
    }
    /// The relations a queued "delete and change relations?" question names.
    pub(crate) fn pending_relation_delete(&self) -> Option<Vec<String>> {
        self.view
            .dialogs
            .pending_opens
            .iter()
            .find_map(|o| match o {
                crate::dialogs::PendingOpen::ConfirmRelationDelete(_, names) => Some(names.clone()),
                _ => None,
            })
    }
    pub(crate) fn status(&self) -> String {
        status_message(self.view)
            .map(str::to_string)
            .unwrap_or_default()
    }
    pub(crate) fn undo(&mut self) {
        undo_step(self.view);
    }
    pub(crate) fn redo(&mut self) {
        redo_step(self.view);
    }
    pub(crate) fn steps(&self) -> usize {
        self.view.undo_stack.actions.len()
    }
    pub(crate) fn snap(&self) -> Snap {
        let e = self.editable();
        let tags = |kind, id| {
            e.feature_tags(&self.feature(kind, id))
                .unwrap_or_default()
                .to_sorted_vec()
        };
        let mut s = Snap {
            nodes: BTreeMap::new(),
            ways: BTreeMap::new(),
            relations: BTreeMap::new(),
        };
        for f in e.all_features() {
            match f.kind {
                FeatureKind::Node => {
                    s.nodes.insert(
                        f.id,
                        (e.node_lat_lon(NodeId(f.id)).unwrap(), tags(f.kind, f.id)),
                    );
                }
                FeatureKind::Way => {
                    s.ways.insert(
                        f.id,
                        (
                            NodeId::to_raw_vec(&e.way_node_ids(WayId(f.id)).unwrap()),
                            tags(f.kind, f.id),
                        ),
                    );
                }
                FeatureKind::Relation => {}
            }
        }
        for r in e.relations() {
            let mut t: Vec<(String, String)> = r.tags.into_iter().collect();
            t.sort();
            s.relations.insert(
                r.id.get(),
                (
                    t,
                    r.members
                        .iter()
                        .map(|m| (m.member_type.to_string(), m.reference, m.role.clone()))
                        .collect(),
                ),
            );
        }
        s
    }
    pub(crate) fn way_nodes(&self, id: i64) -> Option<Vec<i64>> {
        self.editable()
            .way_node_ids(WayId(id))
            .map(|nodes| NodeId::to_raw_vec(&nodes))
    }
    pub(crate) fn tags(&self, kind: FeatureKind, id: i64) -> Vec<(String, String)> {
        sorted_tags(self.view, self.layer, kind, id).unwrap_or_default()
    }
    pub(crate) fn has_way(&self, id: i64) -> bool {
        self.editable().way_node_ids(WayId(id)).is_some()
    }
    pub(crate) fn has_node(&self, id: i64) -> bool {
        self.editable().node_lat_lon(NodeId(id)).is_some()
    }
    pub(crate) fn members(&self, relation: i64) -> Vec<(i64, String)> {
        relation_member_list(self.view, self.layer, relation)
    }
    pub(crate) fn typed_members(&self, relation: i64) -> Vec<(MemberType, i64, String)> {
        self.editable()
            .relation(RelationId(relation))
            .unwrap()
            .members
            .iter()
            .map(|m| (m.member_type, m.reference, m.role.clone()))
            .collect()
    }
    pub(crate) fn diff(&self) -> LayerDiff {
        layer_diff(self.view, self.layer)
    }
    pub(crate) fn counts(&self) -> (usize, usize, usize) {
        self.diff().counts()
    }
    pub(crate) fn xml(&self) -> String {
        osm_gpui::osm_upload::build_osm_change_xml(1, &[("Net", self.diff())])
    }
    pub(crate) fn set_tag(&mut self, kind: FeatureKind, id: i64, k: &str, v: &str) {
        self.editable_mut().set_tag(kind, id, k, v).unwrap();
    }
    /// The one way that exists now but did not before (ids below zero).
    pub(crate) fn new_ways(&self) -> Vec<i64> {
        let mut ids: Vec<i64> = self
            .snap()
            .ways
            .keys()
            .copied()
            .filter(|&i| i < 0)
            .collect();
        ids.sort();
        ids
    }
    /// Every relation member and way node refers to something the layer has.
    pub(crate) fn assert_no_dangling(&self) {
        let s = self.snap();
        for (w, (nodes, _)) in &s.ways {
            for n in nodes {
                assert!(s.nodes.contains_key(n), "way {w} names missing node {n}");
            }
        }
        for (r, (_, members)) in &s.relations {
            for (t, id, _) in members {
                let ok = match t.as_str() {
                    "node" => s.nodes.contains_key(id),
                    "way" => s.ways.contains_key(id),
                    _ => s.relations.contains_key(id),
                };
                // Members that were never loaded are allowed to be absent
                // only if the test says so by using ids above 9000.
                assert!(ok || *id > 9000, "relation {r} names missing {t} {id}");
            }
        }
    }
}

/// Position of `needle` in `hay`, panicking with context if absent.
pub(crate) fn at(hay: &str, needle: &str) -> usize {
    hay.find(needle)
        .unwrap_or_else(|| panic!("`{needle}` not found in {hay}"))
}

pub(crate) fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

pub(crate) fn mem(list: &[(i64, &str)]) -> Vec<(i64, String)> {
    list.iter().map(|&(i, r)| (i, r.to_string())).collect()
}
