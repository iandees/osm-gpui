//! Selection types and pure hit-testing math.

use gpui::{point, px, Pixels, Point};

use crate::layers::LayerId;
use crate::tags::Tags;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FeatureKind {
    Node,
    Way,
    /// Hit-tested on the map only through the interior of a drawn
    /// multipolygon (a double-click, like a closed way's); otherwise a
    /// relation is selected from the side panel (a member's Relations row,
    /// or the relation editor).
    Relation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FeatureRef {
    pub layer_id: LayerId,
    pub kind: FeatureKind,
    pub id: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HitCandidate {
    pub feature: FeatureRef,
    pub kind: FeatureKind,
    pub dist_px: f32,
}

/// Enough information to fully restore a deleted node or way, produced by
/// `EditableLayer::delete_feature` and consumed by `restore_feature` (the undo
/// path for a delete).
#[derive(Debug, Clone, PartialEq)]
pub struct DeletedFeatureSnapshot {
    pub kind: FeatureKind,
    pub id: i64,
    /// The feature's tags at the time of deletion.
    pub tags: Tags,
    /// For a way: its ordered member node ids. Empty/unused for a node.
    pub way_nodes: Vec<crate::ids::NodeId>,
    /// For a node: its position at the time of deletion. `None` for a way.
    pub node_lat_lon: Option<crate::coordinates::LatLon>,
    /// The server version the feature had when it was deleted (0 for one
    /// created locally). Restoring must put it back: an upload sends the
    /// current version in `<modify>`, and the API rejects a wrong one.
    pub version: i32,
}

/// A removed relation plus where it sat in the layer's relation list, so
/// undo can put it back exactly (id, version, tags, members and position).
/// A relation has no tags-plus-geometry shape like a node or way, so it has its
/// own snapshot type; see `EditableLayer::delete_relation`.
#[derive(Debug, Clone, PartialEq)]
pub struct DeletedRelationSnapshot {
    pub relation: crate::osm::OsmRelation,
    pub index: usize,
}

/// Objects removed from a layer's downloaded data by Purge, exactly as they
/// were in both the current data and the server baseline (a purged object is
/// never modified, so the two copies are equal), with the position each
/// relation held in each list so undo puts everything back in place.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PurgedFeatures {
    pub nodes: Vec<crate::osm::OsmNode>,
    pub ways: Vec<crate::osm::OsmWay>,
    /// `(relation, index in the current data, index in the baseline)`.
    pub relations: Vec<(crate::osm::OsmRelation, usize, usize)>,
}

impl PurgedFeatures {
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty() && self.ways.is_empty() && self.relations.is_empty()
    }

    /// The purged objects as feature references in `layer_id`.
    pub fn features(&self, layer_id: LayerId) -> Vec<FeatureRef> {
        let mut out = Vec::new();
        out.extend(self.nodes.iter().map(|n| FeatureRef {
            layer_id,
            kind: FeatureKind::Node,
            id: n.id.get(),
        }));
        out.extend(self.ways.iter().map(|w| FeatureRef {
            layer_id,
            kind: FeatureKind::Way,
            id: w.id.get(),
        }));
        out.extend(self.relations.iter().map(|(r, ..)| FeatureRef {
            layer_id,
            kind: FeatureKind::Relation,
            id: r.id.get(),
        }));
        out
    }
}

/// Shortest distance (in screen pixels) from point `p` to line segment `a`-`b`.
/// Handles zero-length segments by returning the distance to the single point.
pub fn point_to_segment_distance(p: Point<Pixels>, a: Point<Pixels>, b: Point<Pixels>) -> f32 {
    let px = p.x.as_f32();
    let py = p.y.as_f32();
    let ax = a.x.as_f32();
    let ay = a.y.as_f32();
    let bx = b.x.as_f32();
    let by = b.y.as_f32();

    let dx = bx - ax;
    let dy = by - ay;
    let len_sq = dx * dx + dy * dy;
    if len_sq <= f32::EPSILON {
        let ex = px - ax;
        let ey = py - ay;
        return (ex * ex + ey * ey).sqrt();
    }
    let t = (((px - ax) * dx + (py - ay) * dy) / len_sq).clamp(0.0, 1.0);
    let qx = ax + t * dx;
    let qy = ay + t * dy;
    let ex = px - qx;
    let ey = py - qy;
    (ex * ex + ey * ey).sqrt()
}

/// Ray-casting point-in-polygon test in screen space. `verts` may be a closed
/// or open ring; the closing edge is always included.
pub fn point_in_polygon(p: Point<Pixels>, verts: &[Point<Pixels>]) -> bool {
    if verts.len() < 3 {
        return false;
    }
    let px = p.x.as_f32();
    let py = p.y.as_f32();
    let mut inside = false;
    let mut j = verts.len() - 1;
    for i in 0..verts.len() {
        let xi = verts[i].x.as_f32();
        let yi = verts[i].y.as_f32();
        let xj = verts[j].x.as_f32();
        let yj = verts[j].y.as_f32();
        if (yi > py) != (yj > py) {
            let x_intersect = xi + (py - yi) * (xj - xi) / (yj - yi);
            if px < x_intersect {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

/// Shoelace-formula area of a closed ring in screen space (px^2). Interior
/// hit-testing ranks smaller areas as closer, so the innermost way wins.
pub fn polygon_area(verts: &[Point<Pixels>]) -> f32 {
    if verts.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0f32;
    for i in 0..verts.len() - 1 {
        let (xi, yi) = (verts[i].x.as_f32(), verts[i].y.as_f32());
        let (xj, yj) = (verts[i + 1].x.as_f32(), verts[i + 1].y.as_f32());
        sum += xi * yj - xj * yi;
    }
    (sum / 2.0).abs()
}

/// The point on segment `a`-`b` nearest to `p`, using the same clamped
/// projection as `point_to_segment_distance`. Handles zero-length segments
/// by returning `a` itself.
pub fn nearest_point_on_segment(
    p: Point<Pixels>,
    a: Point<Pixels>,
    b: Point<Pixels>,
) -> Point<Pixels> {
    let qx = p.x.as_f32();
    let qy = p.y.as_f32();
    let ax = a.x.as_f32();
    let ay = a.y.as_f32();
    let bx = b.x.as_f32();
    let by = b.y.as_f32();

    let dx = bx - ax;
    let dy = by - ay;
    let len_sq = dx * dx + dy * dy;
    if len_sq <= f32::EPSILON {
        return a;
    }
    let t = (((qx - ax) * dx + (qy - ay) * dy) / len_sq).clamp(0.0, 1.0);
    point(px(ax + t * dx), px(ay + t * dy))
}

/// The far corners `(far_a, far_b)` of the rectangle with edge `a`-`b` whose
/// opposite edge passes through `offset_point` (typically the cursor), so
/// `a, b, far_b, far_a` traces it. A zero-length edge returns `(a, b)`.
pub fn rectangle_from_edge(
    a: (f64, f64),
    b: (f64, f64),
    offset_point: (f64, f64),
) -> ((f64, f64), (f64, f64)) {
    let dx = b.0 - a.0;
    let dy = b.1 - a.1;
    let len = (dx * dx + dy * dy).sqrt();
    if len < f64::EPSILON {
        return (a, b);
    }
    let nx = -dy / len;
    let ny = dx / len;

    // Signed distance of offset_point from the infinite line through a-b,
    // projected onto the perpendicular direction.
    let vx = offset_point.0 - a.0;
    let vy = offset_point.1 - a.1;
    let dist = vx * nx + vy * ny;

    let far_a = (a.0 + nx * dist, a.1 + ny * dist);
    let far_b = (b.0 + nx * dist, b.1 + ny * dist);
    (far_a, far_b)
}

/// Pick the winning feature across all visible OSM layers.
///
/// `per_layer` is expected in draw order (earliest-drawn first, topmost last).
/// Nearest candidate wins; on exact distance ties, later-drawn (topmost) wins.
pub fn resolve_hits(per_layer: Vec<Vec<HitCandidate>>) -> Option<FeatureRef> {
    let mut best: Option<(f32, usize, FeatureRef)> = None;
    for (layer_idx, candidates) in per_layer.into_iter().enumerate() {
        for c in candidates {
            match &best {
                None => best = Some((c.dist_px, layer_idx, c.feature)),
                Some((d, li, _)) => {
                    if c.dist_px < *d || (c.dist_px == *d && layer_idx >= *li) {
                        best = Some((c.dist_px, layer_idx, c.feature));
                    }
                }
            }
        }
    }
    best.map(|(_, _, f)| f)
}

/// Resolve a plain click into a new selection, given the feature (if any)
/// `resolve_hits` picked and whether shift was held.
///
/// Without shift, `hit` replaces the selection outright (0 or 1 features).
/// With shift, a hit toggles: removed if already selected, appended
/// otherwise; a shift-click that hits nothing leaves `current` unchanged.
pub fn apply_click_selection(
    current: &[FeatureRef],
    hit: Option<FeatureRef>,
    shift_held: bool,
) -> Vec<FeatureRef> {
    if !shift_held {
        return hit.into_iter().collect();
    }
    let Some(feature) = hit else {
        return current.to_vec();
    };
    let mut selected = current.to_vec();
    if let Some(pos) = selected.iter().position(|f| *f == feature) {
        selected.remove(pos);
    } else {
        selected.push(feature);
    }
    selected
}

/// A key's aggregated value across a set of features: either every feature
/// agrees (has the key with the same value), or they don't.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TagValue {
    Single(String),
    Multiple {
        /// The distinct values present, sorted.
        values: Vec<String>,
        /// How many of the features lack the key.
        missing: usize,
        /// How many features were aggregated.
        total: usize,
    },
}

impl TagValue {
    /// The number of distinct states, counting "key absent" as one.
    pub fn distinct_states(&self) -> usize {
        match self {
            TagValue::Single(_) => 1,
            TagValue::Multiple {
                values, missing, ..
            } => values.len() + usize::from(*missing > 0),
        }
    }
}

/// Aggregate tags across features, sorted by key over the union of keys. A
/// key is `Single(value)` only if every feature has it with that value;
/// otherwise `Multiple`, listing the distinct values and how many features
/// lack the key (so "set on 1 of 2" is distinguishable from "2 values").
pub fn aggregate_tags(per_feature: &[Tags]) -> Vec<(String, TagValue)> {
    use std::collections::BTreeSet;

    let mut keys: BTreeSet<String> = BTreeSet::new();
    for tags in per_feature {
        for (k, _) in tags {
            keys.insert(k.clone());
        }
    }

    keys.into_iter()
        .map(|k| {
            let states: BTreeSet<Option<String>> = per_feature
                .iter()
                .map(|tags| tags.get(&k).map(str::to_string))
                .collect();

            let value = if states.len() == 1 {
                match states.into_iter().next().unwrap() {
                    Some(v) => TagValue::Single(v),
                    None => unreachable!("key came from the union of features' present tags"),
                }
            } else {
                let missing = per_feature.iter().filter(|t| t.get(&k).is_none()).count();
                TagValue::Multiple {
                    values: states.into_iter().flatten().collect(),
                    missing,
                    total: per_feature.len(),
                }
            };
            (k, value)
        })
        .collect()
}

/// The tag changes a tag-edit dialog submission makes across `features`, as
/// `(feature, key, before, after)` (`None` = absent/removed), omitting no-ops.
///
/// `is_add` (the "Add tag" flow): set `new_key` to `new_value` on every feature,
/// except that a blank value leaves an existing `new_key` alone.
///
/// Otherwise this edits an existing row:
/// - Rename (`new_key != original_key`): each feature that has `original_key`
///   moves it to `new_key`, keeping its own value if `new_value ==
///   original_value` (value box untouched), else taking `new_value`.
/// - Same key: set it to `new_value` on every feature, unless the value box
///   was left untouched.
pub fn compute_tag_edit_entries(
    features: &[(FeatureRef, Tags)],
    original_key: &str,
    original_value: &str,
    new_key: &str,
    new_value: &str,
    is_add: bool,
) -> Vec<(FeatureRef, String, Option<String>, Option<String>)> {
    let value_touched = new_value != original_value;
    let mut out = Vec::new();

    for (feature, tags) in features {
        let current = |key: &str| tags.get(key).map(str::to_string);

        if is_add {
            let before = current(new_key);
            // A value left blank must not wipe the one already there.
            let keeps_existing = before.is_some() && new_value.trim().is_empty();
            if !keeps_existing && before.as_deref() != Some(new_value) {
                out.push((
                    *feature,
                    new_key.to_string(),
                    before,
                    Some(new_value.to_string()),
                ));
            }
            continue;
        }

        if new_key != original_key {
            let Some(old_before) = current(original_key) else {
                continue; // never had the key being renamed — nothing to do
            };
            out.push((
                *feature,
                original_key.to_string(),
                Some(old_before.clone()),
                None,
            ));

            let new_before = current(new_key);
            let after_value = if value_touched {
                new_value.to_string()
            } else {
                old_before
            };
            if new_before.as_deref() != Some(after_value.as_str()) {
                out.push((*feature, new_key.to_string(), new_before, Some(after_value)));
            }
        } else {
            let before = current(original_key);
            let after = if value_touched {
                Some(new_value.to_string())
            } else {
                before.clone()
            };
            if before != after {
                out.push((*feature, original_key.to_string(), before, after));
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px};

    fn pt(x: f32, y: f32) -> Point<Pixels> {
        point(px(x), px(y))
    }

    fn fref(layer: u64, kind: FeatureKind, id: i64) -> FeatureRef {
        FeatureRef {
            layer_id: LayerId(layer),
            kind,
            id,
        }
    }

    #[test]
    fn orthogonal_midpoint_distance() {
        let d = point_to_segment_distance(pt(5.0, 3.0), pt(0.0, 0.0), pt(10.0, 0.0));
        assert!((d - 3.0).abs() < 1e-4, "got {}", d);
    }

    #[test]
    fn past_endpoint_falls_back_to_endpoint() {
        let d = point_to_segment_distance(pt(13.0, 4.0), pt(0.0, 0.0), pt(10.0, 0.0));
        assert!((d - 5.0).abs() < 1e-4, "got {}", d);
    }

    #[test]
    fn zero_length_segment_returns_point_distance() {
        let d = point_to_segment_distance(pt(3.0, 4.0), pt(0.0, 0.0), pt(0.0, 0.0));
        assert!((d - 5.0).abs() < 1e-4, "got {}", d);
    }

    #[test]
    fn point_in_polygon_interior_hits() {
        let square = vec![
            pt(0.0, 0.0),
            pt(10.0, 0.0),
            pt(10.0, 10.0),
            pt(0.0, 10.0),
            pt(0.0, 0.0),
        ];
        assert!(point_in_polygon(pt(5.0, 5.0), &square));
    }

    #[test]
    fn point_in_polygon_exterior_misses() {
        let square = vec![
            pt(0.0, 0.0),
            pt(10.0, 0.0),
            pt(10.0, 10.0),
            pt(0.0, 10.0),
            pt(0.0, 0.0),
        ];
        assert!(!point_in_polygon(pt(15.0, 5.0), &square));
    }

    #[test]
    fn point_in_polygon_degenerate_ring_returns_false() {
        assert!(!point_in_polygon(
            pt(1.0, 1.0),
            &[pt(0.0, 0.0), pt(1.0, 1.0)]
        ));
    }

    #[test]
    fn nearest_point_on_segment_orthogonal_projection() {
        let q = nearest_point_on_segment(pt(5.0, 3.0), pt(0.0, 0.0), pt(10.0, 0.0));
        assert!((q.x.as_f32() - 5.0).abs() < 1e-4, "got {:?}", q);
        assert!((q.y.as_f32() - 0.0).abs() < 1e-4, "got {:?}", q);
    }

    #[test]
    fn nearest_point_on_segment_past_endpoint_clamps() {
        let q = nearest_point_on_segment(pt(13.0, 4.0), pt(0.0, 0.0), pt(10.0, 0.0));
        assert!((q.x.as_f32() - 10.0).abs() < 1e-4, "got {:?}", q);
        assert!((q.y.as_f32() - 0.0).abs() < 1e-4, "got {:?}", q);
    }

    #[test]
    fn nearest_point_on_segment_zero_length_returns_endpoint() {
        let q = nearest_point_on_segment(pt(3.0, 4.0), pt(1.0, 1.0), pt(1.0, 1.0));
        assert!((q.x.as_f32() - 1.0).abs() < 1e-4, "got {:?}", q);
        assert!((q.y.as_f32() - 1.0).abs() < 1e-4, "got {:?}", q);
    }

    #[test]
    fn resolve_returns_none_on_empty() {
        assert!(resolve_hits(vec![]).is_none());
        assert!(resolve_hits(vec![vec![], vec![]]).is_none());
    }

    #[test]
    fn resolve_picks_nearest() {
        let a = HitCandidate {
            feature: fref(10, FeatureKind::Node, 1),
            kind: FeatureKind::Node,
            dist_px: 5.0,
        };
        let b = HitCandidate {
            feature: fref(10, FeatureKind::Way, 2),
            kind: FeatureKind::Way,
            dist_px: 3.0,
        };
        let winner = resolve_hits(vec![vec![a, b]]).unwrap();
        assert_eq!(winner.id, 2);
    }

    #[test]
    fn resolve_tie_prefers_later_layer() {
        let a = HitCandidate {
            feature: fref(1, FeatureKind::Node, 1),
            kind: FeatureKind::Node,
            dist_px: 2.0,
        };
        let b = HitCandidate {
            feature: fref(2, FeatureKind::Node, 99),
            kind: FeatureKind::Node,
            dist_px: 2.0,
        };
        let winner = resolve_hits(vec![vec![a], vec![b]]).unwrap();
        assert_eq!(winner.layer_id, LayerId(2));
        assert_eq!(winner.id, 99);
    }

    #[test]
    fn click_no_shift_replaces_selection_with_hit() {
        let current = vec![fref(1, FeatureKind::Node, 1)];
        let hit = fref(1, FeatureKind::Node, 2);
        let result = apply_click_selection(&current, Some(hit), false);
        assert_eq!(result, vec![hit]);
    }

    #[test]
    fn click_no_shift_on_empty_space_clears_selection() {
        let current = vec![fref(1, FeatureKind::Node, 1)];
        let result = apply_click_selection(&current, None, false);
        assert!(result.is_empty());
    }

    #[test]
    fn shift_click_adds_unselected_feature() {
        let a = fref(1, FeatureKind::Node, 1);
        let b = fref(1, FeatureKind::Node, 2);
        let current = vec![a];
        let result = apply_click_selection(&current, Some(b), true);
        assert_eq!(result, vec![a, b]);
    }

    #[test]
    fn shift_click_removes_already_selected_feature() {
        let a = fref(1, FeatureKind::Node, 1);
        let b = fref(1, FeatureKind::Node, 2);
        let current = vec![a, b];
        let result = apply_click_selection(&current, Some(a), true);
        assert_eq!(result, vec![b]);
    }

    #[test]
    fn shift_click_on_empty_space_leaves_selection_unchanged() {
        let current = vec![fref(1, FeatureKind::Node, 1), fref(1, FeatureKind::Node, 2)];
        let result = apply_click_selection(&current, None, true);
        assert_eq!(result, current);
    }

    #[test]
    fn shift_click_only_selected_feature_empties_selection() {
        let a = fref(1, FeatureKind::Node, 1);
        let current = vec![a];
        let result = apply_click_selection(&current, Some(a), true);
        assert!(result.is_empty());
    }

    #[test]
    fn aggregate_single_feature_single_value() {
        let per_feature = vec![Tags::from([("highway", "residential")])];
        let result = aggregate_tags(&per_feature);
        assert_eq!(
            result,
            vec![(
                "highway".to_string(),
                TagValue::Single("residential".to_string())
            )]
        );
    }

    #[test]
    fn aggregate_multiple_distinct_values_counts_distinct_only() {
        let per_feature = vec![
            Tags::from([("name", "Main St")]),
            Tags::from([("name", "Elm St")]),
            Tags::from([("name", "Main St")]), // duplicate value
        ];
        let result = aggregate_tags(&per_feature);
        assert_eq!(
            result,
            vec![(
                "name".to_string(),
                TagValue::Multiple {
                    values: vec!["Elm St".into(), "Main St".into()],
                    missing: 0,
                    total: 3
                }
            )]
        );
    }

    #[test]
    fn aggregate_missing_key_on_some_features_counts_as_distinct_value() {
        let per_feature = vec![
            Tags::from([("name", "Main St")]),
            Tags::new(), // no tags at all on this feature
        ];
        let result = aggregate_tags(&per_feature);
        assert_eq!(
            result,
            vec![(
                "name".to_string(),
                TagValue::Multiple {
                    values: vec!["Main St".into()],
                    missing: 1,
                    total: 2
                }
            )]
        );
    }

    #[test]
    fn aggregate_untagged_feature_makes_key_multiple_even_with_one_shared_value() {
        // A node with no tags plus a node with building=yes must not show as
        // "yes" — the untagged node's absence of the key counts as its own
        // distinct state, so this is Multiple(2), never Single.
        let per_feature = vec![
            Tags::new(), // untagged node
            Tags::from([("building", "yes")]),
        ];
        let result = aggregate_tags(&per_feature);
        assert_eq!(
            result,
            vec![(
                "building".to_string(),
                TagValue::Multiple {
                    values: vec!["yes".into()],
                    missing: 1,
                    total: 2
                }
            )]
        );
    }

    #[test]
    fn aggregate_union_of_keys_across_features() {
        let per_feature = vec![
            Tags::from([("highway", "residential"), ("surface", "paved")]),
            Tags::from([("highway", "residential")]),
        ];
        let result = aggregate_tags(&per_feature);
        assert_eq!(
            result,
            vec![
                (
                    "highway".to_string(),
                    TagValue::Single("residential".to_string())
                ),
                // Present on the first feature but absent on the second.
                (
                    "surface".to_string(),
                    TagValue::Multiple {
                        values: vec!["paved".into()],
                        missing: 1,
                        total: 2
                    }
                ),
            ]
        );
    }

    #[test]
    fn aggregate_empty_input_returns_empty() {
        assert!(aggregate_tags(&[]).is_empty());
    }

    fn tags(pairs: &[(&str, &str)]) -> Tags {
        Tags::from(pairs)
    }

    #[test]
    fn edit_same_key_uniform_value_when_touched() {
        let a = fref(1, FeatureKind::Node, 1);
        let b = fref(1, FeatureKind::Node, 2);
        let features = vec![
            (a, tags(&[("highway", "residential")])),
            (b, tags(&[("highway", "trunk")])),
        ];
        let entries = compute_tag_edit_entries(
            &features,
            "highway",
            "<2 values>",
            "highway",
            "service",
            false,
        );
        assert_eq!(
            entries,
            vec![
                (
                    a,
                    "highway".to_string(),
                    Some("residential".to_string()),
                    Some("service".to_string())
                ),
                (
                    b,
                    "highway".to_string(),
                    Some("trunk".to_string()),
                    Some("service".to_string())
                ),
            ]
        );
    }

    #[test]
    fn edit_same_key_untouched_value_preserves_per_feature() {
        let a = fref(1, FeatureKind::Node, 1);
        let b = fref(1, FeatureKind::Node, 2);
        let features = vec![
            (a, tags(&[("highway", "residential")])),
            (b, tags(&[("highway", "trunk")])),
        ];
        // Value box left showing the original "<2 values>" placeholder text.
        let entries = compute_tag_edit_entries(
            &features,
            "highway",
            "<2 values>",
            "highway",
            "<2 values>",
            false,
        );
        assert!(
            entries.is_empty(),
            "no feature's value actually changes: {:?}",
            entries
        );
    }

    #[test]
    fn edit_same_key_noop_produces_no_entries() {
        let a = fref(1, FeatureKind::Node, 1);
        let features = vec![(a, tags(&[("highway", "residential")]))];
        let entries = compute_tag_edit_entries(
            &features,
            "highway",
            "residential",
            "highway",
            "residential",
            false,
        );
        assert!(entries.is_empty());
    }

    #[test]
    fn rename_moves_value_and_skips_features_without_key() {
        let a = fref(1, FeatureKind::Node, 1);
        let b = fref(1, FeatureKind::Node, 2);
        let features = vec![
            (a, tags(&[("highway", "residential")])),
            (b, tags(&[])), // b never had "highway"
        ];
        let entries = compute_tag_edit_entries(
            &features,
            "highway",
            "residential",
            "highway_type",
            "residential",
            false,
        );
        assert_eq!(
            entries,
            vec![
                (
                    a,
                    "highway".to_string(),
                    Some("residential".to_string()),
                    None
                ),
                (
                    a,
                    "highway_type".to_string(),
                    None,
                    Some("residential".to_string())
                ),
            ]
        );
        // b is untouched entirely — it never had "highway" to rename.
    }

    #[test]
    fn rename_with_touched_value_uses_new_value() {
        let a = fref(1, FeatureKind::Node, 1);
        let features = vec![(a, tags(&[("highway", "residential")]))];
        let entries = compute_tag_edit_entries(
            &features,
            "highway",
            "residential",
            "highway_type",
            "trunk",
            false,
        );
        assert_eq!(
            entries,
            vec![
                (
                    a,
                    "highway".to_string(),
                    Some("residential".to_string()),
                    None
                ),
                (
                    a,
                    "highway_type".to_string(),
                    None,
                    Some("trunk".to_string())
                ),
            ]
        );
    }

    #[test]
    fn add_sets_new_key_on_all_features_overwriting_existing() {
        let a = fref(1, FeatureKind::Node, 1);
        let b = fref(1, FeatureKind::Node, 2);
        let features = vec![(a, tags(&[])), (b, tags(&[("surface", "gravel")]))];
        let entries = compute_tag_edit_entries(&features, "", "", "surface", "paved", true);
        assert_eq!(
            entries,
            vec![
                (a, "surface".to_string(), None, Some("paved".to_string())),
                (
                    b,
                    "surface".to_string(),
                    Some("gravel".to_string()),
                    Some("paved".to_string())
                ),
            ]
        );
    }

    #[test]
    fn add_with_blank_value_keeps_the_existing_value() {
        let a = fref(1, FeatureKind::Way, 1);
        let features = vec![(a, tags(&[("power", "line")]))];
        for blank in ["", "  "] {
            let entries = compute_tag_edit_entries(&features, "", "", "power", blank, true);
            assert!(entries.is_empty(), "{blank:?} overwrote: {entries:?}");
        }
    }

    #[test]
    fn add_noop_when_value_already_matches() {
        let a = fref(1, FeatureKind::Node, 1);
        let features = vec![(a, tags(&[("surface", "paved")]))];
        let entries = compute_tag_edit_entries(&features, "", "", "surface", "paved", true);
        assert!(entries.is_empty());
    }

    #[test]
    fn rectangle_from_edge_computes_perpendicular_offset() {
        // Edge along the x-axis from (0,0) to (10,0). Offset point at
        // (5, 4) is 4 units above the line -> far corners 4 units above
        // each original corner.
        let (far_a, far_b) = rectangle_from_edge((0.0, 0.0), (10.0, 0.0), (5.0, 4.0));
        assert!(
            (far_a.0 - 0.0).abs() < 1e-9 && (far_a.1 - 4.0).abs() < 1e-9,
            "got {:?}",
            far_a
        );
        assert!(
            (far_b.0 - 10.0).abs() < 1e-9 && (far_b.1 - 4.0).abs() < 1e-9,
            "got {:?}",
            far_b
        );
    }

    #[test]
    fn rectangle_from_edge_offset_below_line_goes_negative() {
        let (far_a, far_b) = rectangle_from_edge((0.0, 0.0), (10.0, 0.0), (5.0, -3.0));
        assert!((far_a.1 + 3.0).abs() < 1e-9, "got {:?}", far_a);
        assert!((far_b.1 + 3.0).abs() < 1e-9, "got {:?}", far_b);
    }

    #[test]
    fn rectangle_from_edge_handles_diagonal_edge() {
        // Edge from (0,0) to (0,10) (vertical); offset point at (3, 5) is 3
        // units to the right of the line -> far corners shift +3 in x.
        let (far_a, far_b) = rectangle_from_edge((0.0, 0.0), (0.0, 10.0), (3.0, 5.0));
        assert!(
            (far_a.0 - 3.0).abs() < 1e-9 && (far_a.1 - 0.0).abs() < 1e-9,
            "got {:?}",
            far_a
        );
        assert!(
            (far_b.0 - 3.0).abs() < 1e-9 && (far_b.1 - 10.0).abs() < 1e-9,
            "got {:?}",
            far_b
        );
    }
}
