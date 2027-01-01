use crate::coordinates::Mercator;
use crate::coordinates::{is_point_valid, lat_lon_to_mercator, validate_coords};
use crate::ids::{NodeId, RelationId, WayId};
use crate::layers::area_labels;
use crate::layers::diff::{baseline_for_loaded_file, diff_osm_data, LayerDiff};
use crate::layers::labels;
use crate::layers::merge::{self, MergeStats};
use crate::layers::node_markers::{self, NodeForm};
use crate::layers::paint::{push_triangle, set_path_bounds, PathBatch, EMPTY_BOUNDS};
use crate::layers::resolve;
use crate::layers::view_direction::{self, Facing};
use crate::layers::way_stroke::{self, Layer, PathSink};
use crate::layers::{EditError, EditableLayer, HighlightKind, LayerId, LayerKind, MapLayer};
use crate::osm::{FileEdits, OsmData, OsmNode, OsmWay};
use crate::osm_export::ExportContext;
use crate::osm_upload::UploadResult;
use crate::selection::{
    nearest_point_on_segment, point_to_segment_distance, DeletedFeatureSnapshot,
    DeletedRelationSnapshot, FeatureKind, FeatureRef, HitCandidate, PurgedFeatures,
};
use crate::style::mapcss::{NodeShape, NodeVisual};
use crate::style::{Direction, DirectionStyle, NodeStyle, Stylesheet, TextPosition, WayStyle};
use crate::viewport::Viewport;
use gpui::*;
use rstar::{
    primitives::{GeomWithData, Rectangle},
    RTree, AABB,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

mod buildings3d;
pub use buildings3d::BuildingPreview;
mod change;
mod derived;
mod edit;
mod fill;
mod filters;
mod highlight;
mod hit_test;
#[cfg(test)]
mod label_order_tests;
mod label_pass;
mod map_lanes;
mod markers;
mod multipolygon;
mod node_grid;
mod node_ways;
mod partial_fill;
mod scene;
mod upload;
mod viewfields;

use self::change::*;
use self::derived::*;
use self::filters::FilterState;
use self::hit_test::*;
use self::markers::*;
use self::multipolygon::*;
use self::node_grid::NodeGrid;
use self::node_ways::NodeWays;
use self::scene::*;

/// Highlight color of the members of a selected relation; apart from the
/// theme's selection blue and from the map's own colors.
const RELATION_MEMBER_ACCENT: u32 = 0x7C4DFF;

/// Near-black used for the casing under ways, node marker outlines, and the
/// outer ring of the hover highlight — whatever needs to read against light
/// imagery.
const CASING_COLOR: u32 = 0x1C1C1E;

/// Below this zoom turn-restriction markers aren't drawn or clickable.
/// (Which node markers are shown is decided by `node_markers`.)
const VERTEX_MIN_ZOOM: f64 = 16.0;

/// What a layer's creator asked to protect it from (Remote Control's
/// `layer_locked`, `upload_policy` and `download_policy`, or a historical
/// version). The user can override each with an explicit confirmation, which
/// clears the flag; nothing here is saved with the layer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LayerProtection {
    /// Editing needs the user's confirmation first.
    pub locked: bool,
    /// Uploading needs the user's confirmation first.
    pub no_upload: bool,
    /// Downloads are not merged into this layer (they get a layer of their
    /// own).
    pub no_download: bool,
    /// Why, for the confirmation: a locale key suffix under
    /// `layer_protection.reason.`.
    pub reason: Option<&'static str>,
}

impl LayerProtection {
    pub fn is_any(&self) -> bool {
        self.locked || self.no_upload || self.no_download
    }
}

/// Layer for rendering OSM vector data (nodes and ways)
pub struct OsmLayer {
    id: LayerId,
    name: String,
    visible: bool,
    protection: LayerProtection,
    store: Store,
    derived: Derived,
    render: RenderCaches,
    view: ViewState,
    /// Which features the feature filters hide; see `filters`.
    filter: FilterState,
}

/// Authoritative state: the data, its baseline and the counters edits allocate from.
struct Store {
    osm_data: Option<Arc<OsmData>>,
    /// The data as last loaded, downloaded or uploaded: the "before" state `diff_for_upload`
    /// compares `osm_data` against. Edits leave it alone.
    original_data: Option<Arc<OsmData>>,
    /// Whether this layer has had a committed move since it was loaded.
    modified: bool,
    /// Bumped by every change to the data or its baseline, so autosave can tell whether there is
    /// anything new to write without looking at the data.
    revision: u64,
    /// Next id for a new node: negative (not yet uploaded) and below every
    /// node id in the data, so a reloaded file's local ids cannot collide.
    next_new_id: i64,
    /// Next id for a new way, derived from the way ids the same way.
    next_placeholder_way_id: i64,
    /// The lowest placeholder (negative) id any layer sharing this counter has used, so layers
    /// uploaded together never share a placeholder. Private outside a `LayerManager`.
    id_floor: Arc<AtomicI64>,
    /// The server in use when the layer was made, which is the one its data's
    /// edit metadata was recorded under, and its file's `<osm>` attributes.
    export: ExportContext,
    /// Stylesheet used to pick per-feature colors/weights from OSM tags.
    stylesheet: Arc<Stylesheet>,
}

/// Tables derived from `Store`, read by both rendering and hit testing; the edit primitives patch them in place.
struct Derived {
    /// OSM way id for each entry of `way_bboxes`/`way_vertices`/`way_styles`, aligned by index
    /// (`osm_data.ways` is an unordered `HashMap`).
    way_ids: Vec<WayId>,
    /// Cached bboxes aligned with `osm_data.ways` by index. `None` means the
    /// way had no valid nodes and should be skipped.
    way_bboxes: Vec<Option<WayBbox>>,
    /// Pre-projected way vertex lists (node id + Web Mercator meters), aligned by index, so the
    /// render loop avoids a `HashMap::get` per node. The id is kept to match `drag_preview`.
    way_vertices: Vec<WayGeom>,
    /// Precomputed mercator positions (+ resolved style) for every node.
    node_cache: NodeCache,
    /// Spatial index of all nodes (mercator x/y -> node id), for `hit_test_rect` and `hit_test`.
    node_index: NodeGrid,
    /// Spatial index of way bboxes (mercator meters -> way id). `locate_in_envelope` gives
    /// exactly the "fully enclosed" box-select rule; also a candidate filter for `hit_test`.
    way_index: RTree<GeomWithData<Rectangle<[f64; 2]>, WayId>>,
    /// OSM way id -> index into `way_vertices`/`way_bboxes`/`way_styles`.
    way_id_to_index: HashMap<WayId, usize>,
    /// node id -> indices of ways that reference it, so an edit recomputes only those ways.
    node_to_ways: NodeWays,
    /// Union AABB (mercator) of every node, for `render_canvas`'s off-screen early-out.
    layer_bbox: Option<WayBbox>,
    /// Assembled and triangulated multipolygon relations; see [`MpCache`].
    mp: MpCache,
}

/// Caches only the render path reads.
struct RenderCaches {
    /// Resolved per-way style, aligned with `way_vertices` by index.
    way_styles: Vec<WayStyle>,
    /// Cached earcut triangle indices per way (into `way_vertices[i]` minus
    /// the closing duplicate), `Some` only for closed ways whose resolved
    /// style has a fill. Aligned with `way_vertices`/`way_styles` by index.
    /// See `compute_fill_tris`.
    way_fill_tris: Vec<Option<Vec<u32>>>,
    /// Ids of the ways that are a member of any relation; filled only when
    /// the stylesheet has `way:in-relation` rules (see
    /// [`relation_member_ways`]) and kept current by relation edits.
    member_ways: HashSet<WayId>,
    /// `OsmData::bounds` projected to mercator. Rebuilt wherever the bounds can change:
    /// construction, `set_osm_data` and `clear_osm_data`.
    download_rects: Vec<crate::download_bounds::MercRect>,
    /// Sizes of last frame's way-pass batches (see `VertexHints`).
    vertex_hints: VertexHints,
    /// The fill bands of large areas, from earlier frames (see
    /// `partial_fill`). Keyed by geometry, so it needs no invalidation. A
    /// mutex for the same reason as `label_cache`.
    band_cache: std::sync::Mutex<partial_fill::BandCache>,
    /// Label candidates, shaped text and the last placement; see
    /// [`labels`]. A mutex because painting takes `&self` and layers are
    /// `Sync`; it is only ever locked on the UI thread.
    label_cache: std::sync::Mutex<labels::LabelCache>,
    /// Street-name labels along ways; see `line_labels`.
    line_labels: std::sync::Mutex<crate::layers::line_labels::LineLabelCache>,
    /// The street-name labels chosen at the last settle.
    line_placed: std::sync::Mutex<crate::layers::line_labels::LineState>,
    /// The tilted map's extruded buildings; see `buildings3d`.
    buildings3d: std::sync::Mutex<buildings3d::Buildings3d>,
}

/// Transient view state; never touches `Store`.
struct ViewState {
    /// Feature to highlight (set each frame by MapViewer).
    highlight: Vec<FeatureRef>,
    /// The way under the pointer in Select mode, whose vertices are shown
    /// (small and light) and can be hovered, clicked and dragged. Set by
    /// `update_vertex_preview`; costs nothing while `None`.
    preview_way: Option<WayId>,
    /// The way under the pointer in Select mode, at any zoom (the tilted
    /// map tints it when it is a building). Set by `update_vertex_preview`.
    hovered_way: Option<crate::map3d::buildings::SolidId>,
    /// Transient screen-space offset applied to the given node ids while
    /// rendering, for live drag feedback. Never touches `osm_data`.
    drag_preview: Option<(HashSet<NodeId>, Point<Pixels>)>,
    /// Indices of the ways through the nodes in `drag_preview`: the only ones
    /// whose cached geometry is stale while the drag lasts.
    drag_ways: HashSet<usize>,
}

/// A `MergedDownload` was built from a state the layer has since left.
#[derive(Debug)]
pub struct StaleMerge;

/// A download merge in flight; see `OsmLayer::begin_download_merge`.
pub struct DownloadMergeJob {
    current: Option<Arc<OsmData>>,
    original: Option<Arc<OsmData>>,
    stylesheet: Arc<Stylesheet>,
    base_revision: u64,
}

/// The outcome of a `DownloadMergeJob`, ready for
/// `OsmLayer::finish_download_merge`.
pub struct MergedDownload {
    current: Arc<OsmData>,
    original: Arc<OsmData>,
    caches: BuiltCaches,
    stats: MergeStats,
    base_revision: u64,
}

impl DownloadMergeJob {
    /// Merge `incoming` into the snapshot (see `merge::merge_download`) and
    /// rebuild the derived caches for the result. Touches no layer, so it
    /// can run off the UI thread.
    pub fn run(self, incoming: OsmData) -> MergedDownload {
        let snapshot = |data: &Option<Arc<OsmData>>| {
            data.as_deref().cloned().unwrap_or_else(|| OsmData {
                nodes: HashMap::new(),
                ways: HashMap::new(),
                relations: Vec::new(),
                bounds: Vec::new(),
            })
        };
        let mut current = snapshot(&self.current);
        let mut original = snapshot(&self.original);
        let stats = merge::merge_download(&mut original, &mut current, incoming);
        let caches = build_caches(&current, &self.stylesheet);
        MergedDownload {
            current: Arc::new(current),
            original: Arc::new(original),
            caches,
            stats,
            base_revision: self.base_revision,
        }
    }
}

/// Starting point for `next_new_id`: one below the most negative existing
/// node id, or `-1` if every existing id is non-negative (the normal case
/// for freshly downloaded OSM data).
fn compute_next_new_id(data: &OsmData) -> i64 {
    let min_existing = data.nodes.keys().map(|id| id.get()).min().unwrap_or(0);
    if min_existing < 0 {
        min_existing - 1
    } else {
        -1
    }
}

/// Starting point for `next_placeholder_way_id`, as `compute_next_new_id` is
/// for nodes.
fn compute_next_way_id(data: &OsmData) -> i64 {
    data.ways
        .keys()
        .map(|id| id.get())
        .min()
        .unwrap_or(0)
        .min(0)
        - 1
}

/// Whether `data` holds an element created locally (negative id), which a
/// loaded file's baseline leaves out.
fn has_new_elements(data: &OsmData) -> bool {
    data.nodes.keys().any(|id| id.is_new())
        || data.ways.keys().any(|id| id.is_new())
        || data.relations.iter().any(|r| r.id.is_new())
}

impl OsmLayer {
    /// An empty layer using the built-in default stylesheet. For tests, examples and benches; the
    /// app uses `new_styled`.
    pub fn new(id: LayerId) -> Self {
        Self::new_styled(id, crate::style::custom::built_in())
    }

    /// An empty layer that resolves its styles from `stylesheet`.
    pub fn new_styled(id: LayerId, stylesheet: Arc<Stylesheet>) -> Self {
        Self {
            id,
            name: "OSM Data".to_string(),
            visible: true,
            protection: LayerProtection::default(),
            store: Store {
                osm_data: None,
                original_data: None,
                modified: false,
                revision: 0,
                next_new_id: -1,
                next_placeholder_way_id: -1,
                id_floor: Arc::new(AtomicI64::new(0)),
                export: ExportContext {
                    meta_server: crate::settings_store::api_base_url(),
                    root_attrs: Vec::new(),
                },
                stylesheet,
            },
            derived: Derived {
                way_ids: Vec::new(),
                way_bboxes: Vec::new(),
                way_vertices: Vec::new(),
                node_cache: NodeCache::new(),
                node_index: NodeGrid::default(),
                way_index: RTree::new(),
                way_id_to_index: HashMap::new(),
                node_to_ways: NodeWays::default(),
                layer_bbox: None,
                mp: MpCache::default(),
            },
            render: RenderCaches {
                way_styles: Vec::new(),
                way_fill_tris: Vec::new(),
                member_ways: HashSet::new(),
                download_rects: Vec::new(),
                vertex_hints: VertexHints::default(),
                band_cache: Default::default(),
                label_cache: Default::default(),
                line_labels: Default::default(),
                line_placed: Default::default(),
                buildings3d: Default::default(),
            },
            view: ViewState {
                highlight: Vec::new(),
                preview_way: None,
                hovered_way: None,
                drag_preview: None,
                drag_ways: HashSet::new(),
            },
            filter: FilterState::default(),
        }
    }

    /// A layer over `osm_data` using the built-in default stylesheet. For
    /// tests, examples and benches; the app uses `new_with_data_styled`.
    pub fn new_with_data<N: Into<String>>(id: LayerId, name: N, osm_data: Arc<OsmData>) -> Self {
        Self::new_with_data_styled(id, name, osm_data, crate::style::custom::built_in())
    }

    /// A layer over `osm_data` that resolves its styles from `stylesheet`.
    pub fn new_with_data_styled<N: Into<String>>(
        id: LayerId,
        name: N,
        osm_data: Arc<OsmData>,
        stylesheet: Arc<Stylesheet>,
    ) -> Self {
        let fs_load = crate::frame_stats::start();
        let fs_phase = crate::frame_stats::start();
        let node_cache = compute_node_cache(&osm_data, &stylesheet);
        crate::frame_stats::lap("load.node_cache", fs_phase);
        let fs_phase = crate::frame_stats::start();
        let member_ways = relation_member_ways(&osm_data, &stylesheet);
        let (way_ids, way_bboxes, way_vertices, way_styles, way_fill_tris) =
            compute_way_tables(&osm_data, &node_cache, &stylesheet, &member_ways);
        crate::frame_stats::lap("load.way_tables_and_fill_tris", fs_phase);
        let fs_phase = crate::frame_stats::start();
        let mut mp = MpCache::default();
        mp.rebuild_all(&osm_data, &node_cache, &stylesheet);
        crate::frame_stats::lap("cache.mp_rebuild_all", fs_phase);
        let layer_bbox = compute_layer_bbox(&node_cache);
        let node_index = NodeGrid::build(&node_cache);
        let ways_sorted = sorted_ways(&osm_data);
        let way_index = build_way_index(&way_bboxes, &ways_sorted);
        let way_id_to_index = build_way_id_index(&ways_sorted);
        let node_to_ways = NodeWays::build(&ways_sorted);
        let next_new_id = compute_next_new_id(&osm_data);
        let next_placeholder_way_id = compute_next_way_id(&osm_data);
        let osm_data_bounds = osm_data.bounds.clone();
        crate::frame_stats::lap("load.new_with_data_total", fs_load);
        Self {
            id,
            name: name.into(),
            visible: true,
            protection: LayerProtection::default(),
            store: Store {
                osm_data: Some(osm_data.clone()),
                original_data: Some(osm_data),
                modified: false,
                revision: 0,
                next_new_id,
                next_placeholder_way_id,
                id_floor: Arc::new(AtomicI64::new(0)),
                export: ExportContext {
                    meta_server: crate::settings_store::api_base_url(),
                    root_attrs: Vec::new(),
                },
                stylesheet,
            },
            derived: Derived {
                way_ids,
                way_bboxes,
                way_vertices,
                node_cache,
                node_index,
                way_index,
                way_id_to_index,
                node_to_ways,
                layer_bbox,
                mp,
            },
            render: RenderCaches {
                way_styles,
                way_fill_tris,
                member_ways,
                download_rects: crate::download_bounds::merc_rects(&osm_data_bounds),
                vertex_hints: VertexHints::default(),
                band_cache: Default::default(),
                label_cache: Default::default(),
                line_labels: Default::default(),
                line_placed: Default::default(),
                buildings3d: Default::default(),
            },
            view: ViewState {
                highlight: Vec::new(),
                preview_way: None,
                hovered_way: None,
                drag_preview: None,
                drag_ways: HashSet::new(),
            },
            filter: FilterState::default(),
        }
    }

    /// Keep the file's `<osm>` attributes for the next save, and ask before
    /// uploading from a file marked as not for upload (JOSM's `upload`).
    fn apply_file_settings(&mut self, edits: &FileEdits) {
        self.store.export.root_attrs = edits.root_attrs.clone();
        let no_upload = edits.root_attrs.iter().any(|(key, value)| {
            key == "upload" && matches!(value.as_str(), "never" | "false" | "blocked")
        });
        if no_upload {
            self.protection.no_upload = true;
            self.protection.reason = Some("file");
        }
    }

    /// Build a layer from a loaded file's data and its recorded pending edits (`FileEdits`), so
    /// they stay uploadable after a save and reopen. The baseline comes from
    /// `baseline_for_loaded_file`.
    pub fn new_with_edits<N: Into<String>>(
        id: LayerId,
        name: N,
        osm_data: Arc<OsmData>,
        edits: &FileEdits,
    ) -> Self {
        Self::new_with_edits_styled(id, name, osm_data, edits, crate::style::custom::built_in())
    }

    /// `new_with_edits` that resolves its styles from `stylesheet`.
    pub fn new_with_edits_styled<N: Into<String>>(
        id: LayerId,
        name: N,
        osm_data: Arc<OsmData>,
        edits: &FileEdits,
        stylesheet: Arc<Stylesheet>,
    ) -> Self {
        // No edits and no negative ids: the baseline equals the data, so share one `Arc`; the
        // first edit's `Arc::make_mut` makes the copy.
        if edits.is_empty() && !has_new_elements(&osm_data) {
            let mut layer = Self::new_with_data_styled(id, name, osm_data, stylesheet);
            layer.store.revision += 1;
            layer.apply_file_settings(edits);
            return layer;
        }
        let baseline = baseline_for_loaded_file(&osm_data, edits);
        let mut layer = Self::new_with_data_styled(id, name, osm_data.clone(), stylesheet);
        layer.store.modified = !diff_osm_data(&baseline, &osm_data).is_empty();
        layer.store.revision += 1;
        layer.apply_file_settings(edits);
        layer.store.original_data = Some(Arc::new(baseline));
        layer
    }

    /// What `osm_export` writes beside this layer's data.
    pub fn export_context(&self) -> &ExportContext {
        &self.store.export
    }

    /// This layer as a JOSM-style `.osm` document, including its pending
    /// edits; see `osm_export`. `None` when the layer holds no data.
    pub fn export_xml(&self) -> Option<String> {
        let current = self.store.osm_data.as_deref()?;
        let original = self.store.original_data.as_deref().unwrap_or(current);
        let diff = diff_osm_data(original, current);
        Some(crate::osm_export::to_osm_xml_with_diff(
            original,
            current,
            &diff,
            Some(self.export_context()),
        ))
    }

    /// Load `osm_data`, rebuilding every cache from scratch. It becomes the
    /// server baseline too (`original_data`), so `modified` is cleared.
    pub fn set_osm_data(&mut self, osm_data: Arc<OsmData>) {
        self.rebuild_caches(&osm_data);
        self.store.osm_data = Some(osm_data.clone());
        self.store.original_data = Some(osm_data);
        self.store.modified = false;
        self.store.revision += 1;
    }

    /// Start merging a download without holding the layer: the job snapshots the data (`Arc`
    /// clones) and does the expensive merge and cache rebuild wherever it runs, e.g. a background
    /// thread. Hand its result to `finish_download_merge`.
    pub fn begin_download_merge(&self) -> DownloadMergeJob {
        DownloadMergeJob {
            current: self.store.osm_data.clone(),
            original: self.store.original_data.clone(),
            stylesheet: self.store.stylesheet.clone(),
            base_revision: self.store.revision,
        }
    }

    /// Install a finished `DownloadMergeJob`, like `merge_download`. If the revision moved since
    /// the job began, returns `StaleMerge` for the caller to redo.
    pub fn finish_download_merge(
        &mut self,
        merged: MergedDownload,
    ) -> Result<MergeStats, StaleMerge> {
        if merged.base_revision != self.store.revision {
            return Err(StaleMerge);
        }
        self.install_caches(merged.caches);
        self.store.osm_data = Some(merged.current);
        self.store.original_data = Some(merged.original);
        // `modified` stays as it was: pending edits stay pending.
        self.store.revision += 1;
        self.refresh_hidden();
        Ok(merged.stats)
    }

    /// The rectangles (Web Mercator meters) this layer's data was downloaded
    /// for; empty when that is not known. See `render_all_download_bounds`.
    pub fn download_rects(&self) -> &[crate::download_bounds::MercRect] {
        &self.render.download_rects
    }

    /// The protections set on this layer (see [`LayerProtection`]).
    pub fn protection(&self) -> &LayerProtection {
        &self.protection
    }

    pub fn set_protection(&mut self, protection: LayerProtection) {
        self.protection = protection;
    }

    /// Whether the layer has edits not yet written to a file or uploaded.
    pub fn is_modified(&self) -> bool {
        self.store.modified
    }

    /// Re-derive `is_modified` from the actual diff to the baseline. Edits and undos set the flag
    /// without diffing, so this clears it after undoing back to the baseline.
    pub fn refresh_modified(&mut self) {
        if self.store.modified {
            self.store.modified = !self.diff_for_upload().is_empty();
        }
    }

    /// How many nodes and ways the layer holds; `None` before any data is
    /// loaded.
    pub fn feature_counts(&self) -> Option<(usize, usize)> {
        let data = self.store.osm_data.as_ref()?;
        Some((data.nodes.len(), data.ways.len()))
    }

    /// The layer's change counter; see the `revision` field.
    pub fn edit_revision(&self) -> u64 {
        self.store.revision
    }

    /// Test-only: replace `osm_data` directly, leaving `original_data` and
    /// the derived caches alone.
    #[cfg(test)]
    pub(crate) fn set_osm_data_for_test(&mut self, data: Arc<OsmData>) {
        self.store.osm_data = Some(data);
        self.store.modified = true;
        self.store.revision += 1;
    }

    /// The data as a snapshot: edits go through `Arc::make_mut`, so a held
    /// snapshot never changes, and costs the next edit one copy of the
    /// dataset. Keep snapshots short-lived.
    pub fn get_osm_data(&self) -> Option<Arc<OsmData>> {
        self.store.osm_data.clone()
    }

    pub fn clear_osm_data(&mut self) {
        self.store.osm_data = None;
        self.store.original_data = None;
        self.derived.way_ids.clear();
        self.derived.way_bboxes.clear();
        self.derived.way_vertices.clear();
        self.render.way_styles.clear();
        self.render.way_fill_tris.clear();
        self.derived.mp = MpCache {
            version: self.derived.mp.version + 1,
            ..MpCache::default()
        };
        self.derived.layer_bbox = None;
        self.render.download_rects.clear();
        self.derived.node_cache.clear();
        self.derived.node_index = NodeGrid::default();
        self.derived.way_index = RTree::new();
        self.derived.way_id_to_index.clear();
        self.derived.node_to_ways = NodeWays::default();
        self.view.drag_preview = None;
        self.clear_hidden();
        self.view.drag_ways.clear();
        self.store.modified = false;
        self.store.revision += 1;
        self.store.next_new_id = -1;
        self.store.next_placeholder_way_id = -1;
    }

    /// Share `floor` (one per `LayerManager`) as this layer's placeholder-id
    /// floor, folding in the placeholder ids this layer already holds.
    pub fn share_id_floor(&mut self, floor: Arc<AtomicI64>) {
        floor.fetch_min(
            self.store.id_floor.load(Ordering::Relaxed),
            Ordering::Relaxed,
        );
        self.store.id_floor = floor;
        self.publish_held_ids();
    }

    /// Lower the shared floor to the lowest placeholder id the data holds.
    fn publish_held_ids(&self) {
        let held = (self.store.next_new_id + 1).min(self.store.next_placeholder_way_id + 1);
        let lowest_relation = self
            .store
            .osm_data
            .as_ref()
            .and_then(|d| d.relations.iter().map(|r| r.id.get()).min())
            .unwrap_or(0);
        self.store
            .id_floor
            .fetch_min(held.min(lowest_relation), Ordering::Relaxed);
    }

    /// The next placeholder id at or below `local`, and below every id the
    /// layers sharing the floor have used; records it in the floor.
    fn take_placeholder_id(&self, local: i64) -> i64 {
        let id = local.min(self.store.id_floor.load(Ordering::Relaxed) - 1);
        self.store.id_floor.fetch_min(id, Ordering::Relaxed);
        id
    }

    /// Record an explicitly inserted id (a redo) in the shared floor.
    fn note_placeholder_id(&self, id: i64) {
        self.store.id_floor.fetch_min(id, Ordering::Relaxed);
    }

    pub fn has_data(&self) -> bool {
        self.store.osm_data.is_some()
    }
}

impl MapLayer for OsmLayer {
    fn name(&self) -> &str {
        &self.name
    }

    fn id(&self) -> LayerId {
        self.id
    }

    fn kind(&self) -> LayerKind {
        LayerKind::Osm
    }

    fn is_visible(&self) -> bool {
        self.visible
    }

    fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
    }

    fn extent(&self) -> Option<crate::coordinates::GeoBounds> {
        let mut bounds = None;
        for node in self.store.osm_data.as_ref()?.nodes.values() {
            if let Some(at) = validate_coords(crate::coordinates::LatLon::new(node.lat, node.lon)) {
                crate::coordinates::GeoBounds::extend(&mut bounds, at);
            }
        }
        bounds
    }

    fn as_osm(&self) -> Option<&OsmLayer> {
        Some(self)
    }

    fn as_osm_mut(&mut self) -> Option<&mut OsmLayer> {
        Some(self)
    }

    fn as_editable(&self) -> Option<&dyn EditableLayer> {
        Some(self)
    }

    fn as_editable_mut(&mut self) -> Option<&mut dyn EditableLayer> {
        Some(self)
    }

    fn render_elements(
        &self,
        _viewport: &Viewport,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Vec<AnyElement> {
        // Everything is painted in `render_canvas`, which avoids per-node
        // element layout.
        Vec::new()
    }

    fn render_canvas(&self, viewport: &Viewport, bounds: Bounds<Pixels>, window: &mut Window) {
        if self.store.osm_data.is_none() {
            return;
        }

        let fs_total = crate::frame_stats::start();
        let origin_x = bounds.origin.x;
        let origin_y = bounds.origin.y;
        // Mercator-space view AABB. Culling and projection both happen in
        // this space so nothing in the hot loop touches trig.
        let (vmin_x, vmax_x, vmin_y, vmax_y) = viewport.mercator_view_bounds();

        // Layer-level early-out: if this layer's entire footprint is
        // off-screen, skip all per-vertex work.
        if let Some(lb) = &self.derived.layer_bbox {
            if !lb.intersects((vmin_x, vmax_x, vmin_y, vmax_y)) {
                return;
            }
        }

        // Fills, route overlays, casing and strokes: recorded, then painted.
        self.build_way_scene(viewport, bounds).paint(window);
        let zoom = viewport.zoom_level();
        self.paint_map_lanes(viewport, bounds, window);
        // Tilted, buildings stand up from the ground drawn so far.
        self.paint_buildings_3d(viewport, bounds, window);
        // Which way stop signs, cameras and the like face, under their markers.
        self.paint_viewfields(viewport, bounds, window);

        // Nodes: walk the flat cache, cull in mercator space, and paint visible ones as canvas
        // quads to skip GPUI's per-element layout. One PathBuilder fill path is much slower
        // (Lyon's tessellator isn't tuned for thousands of tiny rects); simple markers below are
        // batched as raw triangles, cheaper still. Per-node style is resolved at load time.
        let fs_phase = crate::frame_stats::start();
        // Tilted, ground vertices would float over the buildings drawn above
        // them; selected and hovered ways still show theirs (highlight pass).
        let show_vertices = zoom >= VERTEX_MIN_ZOOM && !viewport.is_perspective();
        let mut nodes_in_view = 0usize;
        let mut markers_drawn = 0usize;
        // The stylesheet's own markers, one path per colour.
        type MarkerBatch = (Option<Path<Pixels>>, (f32, f32, f32, f32));
        let mut styled: HashMap<u32, MarkerBatch> = HashMap::new();
        let mut simple: Option<Path<Pixels>> = None;
        let mut simple_bounds = EMPTY_BOUNDS;
        // Tilted, each node gets the zoom its spot on the ground is drawn at,
        // and one behind a building is not drawn.
        let cull = self.ground_cull(viewport);
        // Stylesheet tables by quarter zoom (one, flat).
        let mut zoom_tables: HashMap<i32, Option<Arc<Vec<NodeStyle>>>> = HashMap::new();
        let mut occluded = 0usize;
        for (idx, &(id, mx, my)) in self.derived.node_cache.flat.iter().enumerate() {
            if mx < vmin_x || mx > vmax_x || my < vmin_y || my > vmax_y || self.node_hidden_at(idx)
            {
                continue;
            }
            nodes_in_view += 1;
            let node_zoom = cull.zoom_at(mx, my);
            let table = zoom_tables
                .entry((node_zoom * 4.0).floor() as i32)
                .or_insert_with(|| self.node_zoom_table(node_zoom));
            // Selected and hovered nodes and selected ways' nodes are painted
            // in full by `render_highlight`, so only the zoom rule applies.
            let style = self
                .derived
                .node_cache
                .style(idx)
                .at_zoom(table.as_deref().map(Vec::as_slice));
            // An untagged vertex of a way is never drawn here (only the
            // highlight pass draws it, when selected): the way lookup runs
            // only for untagged nodes at zooms where a standalone one shows.
            let form = self
                .styled_node_form(&style, id, node_zoom)
                .unwrap_or_else(|| {
                    let standalone = self.is_standalone(style.tagged, id, node_zoom);
                    node_markers::node_form(style.tagged, standalone, false, node_zoom)
                });
            if form == NodeForm::Hidden {
                continue;
            }
            // A POI inside a building stands on its roof.
            let z = self.marker_height(&cull, id, mx, my);
            if cull.occluded(mx, my, z) {
                occluded += 1;
                continue;
            }
            let mut sp = Self::marker_screen(viewport, mx, my, z);
            if !is_point_valid(sp) {
                continue;
            }
            sp += self.drag_preview_offset(id);
            markers_drawn += 1;
            let at = point(sp.x + origin_x, sp.y + origin_y);
            match form {
                NodeForm::Simple(edge) => {
                    push_simple_node_marker(&mut simple, &mut simple_bounds, at, edge)
                }
                NodeForm::Styled(visual) => {
                    let (path, bounds) = styled.entry(visual.color).or_insert((None, EMPTY_BOUNDS));
                    push_styled_node_marker(path, bounds, at, visual);
                }
                _ => paint_node_marker(window, at, style),
            }
        }
        // All simple markers go out as one raw-triangle path (like the
        // direction arrows): much cheaper than a quad each.
        if let Some(mut path) = simple {
            set_path_bounds(&mut path, simple_bounds);
            window.paint_path(path, rgba(node_markers::SIMPLE_RGBA));
        }
        for (color, (path, bounds)) in styled {
            if let Some(mut path) = path {
                set_path_bounds(&mut path, bounds);
                window.paint_path(path, rgb(color));
            }
        }
        // The preview way's vertices (only this one way's, so hovering costs
        // a handful of quads): the ones no other rule shows.
        if let Some(wi) = self
            .view
            .preview_way
            .filter(|_| zoom >= node_markers::PREVIEW_MIN_ZOOM)
            .and_then(|w| self.derived.way_id_to_index.get(&w).copied())
        {
            let pins = self.pins();
            for &(id, mx, my) in self.derived.way_vertices[wi].iter() {
                let Some(&idx) = self.derived.node_cache.index_by_id.get(&id) else {
                    continue;
                };
                if self.node_form_at(&pins, idx, id, zoom) != NodeForm::Preview {
                    continue;
                }
                let mut sp = viewport.mercator_to_screen(Mercator::new(mx, my));
                if !is_point_valid(sp) {
                    continue;
                }
                sp += self.drag_preview_offset(id);
                paint_preview_marker(window, point(sp.x + origin_x, sp.y + origin_y));
            }
        }
        crate::frame_stats::count("count.nodes_in_view", nodes_in_view);
        crate::frame_stats::count("count.markers_drawn", markers_drawn);
        crate::frame_stats::count("count.markers_occluded", occluded);
        drop(cull);

        crate::frame_stats::lap("osm.nodes", fs_phase);
        let fs_phase = crate::frame_stats::start();
        // Turn restrictions: a sign-like marker beside the via position.
        if show_vertices {
            for r in self.derived.mp.restrictions.values() {
                if r.at.x < vmin_x
                    || r.at.x > vmax_x
                    || r.at.y < vmin_y
                    || r.at.y > vmax_y
                    || self.is_restriction_hidden(r)
                {
                    continue;
                }
                let sp = viewport.mercator_to_screen(r.at);
                if !is_point_valid(sp) {
                    continue;
                }
                paint_restriction_marker(
                    window,
                    point(
                        sp.x + origin_x + px(RESTRICTION_OFFSET_PX.0),
                        sp.y + origin_y + px(RESTRICTION_OFFSET_PX.1),
                    ),
                    r.only,
                );
            }
        }
        crate::frame_stats::lap("osm.restrictions", fs_phase);
        crate::frame_stats::lap("osm.total", fs_total);
    }

    fn stats(&self) -> Vec<(String, String)> {
        if let Some(ref osm_data) = self.store.osm_data {
            vec![
                ("Nodes".to_string(), osm_data.nodes.len().to_string()),
                ("Ways".to_string(), osm_data.ways.len().to_string()),
            ]
        } else {
            vec![("Status".to_string(), "No data loaded".to_string())]
        }
    }
}

#[cfg(test)]
#[path = "../osm_layer_tests/mod.rs"]
mod tests;
