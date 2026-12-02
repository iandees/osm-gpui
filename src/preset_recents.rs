//! What the preset picker offers before the user types a search: the presets
//! they applied recently, then a short list of common presets per geometry.
//! Presets the user applies often ("frequent" ones, see [`frequent_ids`])
//! are boosted in the picker's suggestions, recents and search results.
//!
//! The logic here is pure; where the recents are kept is injected through
//! [`RecentsStore`] (the app uses [`SettingsRecents`], tests an in-memory
//! store), so tests never touch the real settings file.

use serde::{Deserialize, Serialize};

use crate::presets::{Geometry, Preset, PresetIndex};

/// How many recently applied presets are remembered.
pub const MAX_RECENTS: usize = 8;

/// How many presets' usage counts are kept (the highest counts win).
pub const MAX_USAGE: usize = 64;

/// A use counts half as much after this many seconds (30 days), so a burst
/// of mapping one kind of feature fades once the mapper moves on.
pub const USAGE_HALF_LIFE_SECS: f64 = 30.0 * 24.0 * 3600.0;

/// The decayed use count from which a preset is "frequent" and outranks the
/// schema's order. A couple of recent uses leave the schema's order alone.
pub const FREQUENT_MIN_COUNT: f64 = 5.0;

/// Decayed counts below this are forgotten (one use, after about 100 days).
const FORGET_BELOW: f64 = 0.1;

/// How often a preset has been applied: `count` uses, decayed to
/// `last_used` (Unix seconds) with [`USAGE_HALF_LIFE_SECS`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PresetUsage {
    pub id: String,
    pub count: f64,
    pub last_used: u64,
}

impl PresetUsage {
    /// The use count decayed to `now` (Unix seconds).
    pub fn count_at(&self, now: u64) -> f64 {
        let age = now.saturating_sub(self.last_used) as f64;
        self.count * 0.5f64.powf(age / USAGE_HALF_LIFE_SECS)
    }
}

/// Everything remembered about which presets the user applies.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Recents {
    /// Recently applied preset ids, most recent first.
    pub ids: Vec<String>,
    /// Per-preset use counts, in no particular order.
    pub usage: Vec<PresetUsage>,
}

/// Where the recently applied presets and their use counts are persisted.
pub trait RecentsStore {
    fn load(&self) -> Recents;
    fn save(&mut self, recents: &Recents);
}

/// Recents kept in the app's `settings.json` (`recent_presets` and
/// `preset_usage`).
pub struct SettingsRecents;

impl RecentsStore for SettingsRecents {
    fn load(&self) -> Recents {
        let s = crate::settings_store::snapshot();
        Recents {
            ids: s.recent_presets,
            usage: s.preset_usage,
        }
    }

    fn save(&mut self, recents: &Recents) {
        crate::settings_store::update(true, |s| {
            s.recent_presets = recents.ids.clone();
            s.preset_usage = recents.usage.clone();
        });
    }
}

/// The current time in Unix seconds, for [`record`] and [`frequent_ids`].
pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Move `id` to the front of `recents`, dropping any earlier occurrence and
/// anything past [`MAX_RECENTS`].
pub fn push_recent(recents: &mut Vec<String>, id: &str) {
    recents.retain(|r| r != id);
    recents.insert(0, id.to_string());
    recents.truncate(MAX_RECENTS);
}

/// Count one use of `id` at `now`: decay every count to `now`, add one to
/// `id`'s, forget negligible counts and keep the [`MAX_USAGE`] highest.
pub fn count_use(usage: &mut Vec<PresetUsage>, id: &str, now: u64) {
    for u in usage.iter_mut() {
        u.count = u.count_at(now);
        u.last_used = u.last_used.max(now);
    }
    match usage.iter_mut().find(|u| u.id == id) {
        Some(u) => u.count += 1.0,
        // In front, so it wins a tie with an older entry when the list is
        // full (the sort below is stable).
        None => usage.insert(
            0,
            PresetUsage {
                id: id.to_string(),
                count: 1.0,
                last_used: now,
            },
        ),
    }
    usage.retain(|u| u.count >= FORGET_BELOW);
    usage.sort_by(|a, b| b.count.total_cmp(&a.count));
    usage.truncate(MAX_USAGE);
}

/// Remember that the preset `id` was just applied, at `now` (Unix seconds).
pub fn record(store: &mut dyn RecentsStore, id: &str, now: u64) {
    let mut recents = store.load();
    push_recent(&mut recents.ids, id);
    count_use(&mut recents.usage, id, now);
    store.save(&recents);
}

/// The presets used often enough to outrank the schema's order (a decayed
/// count of at least [`FREQUENT_MIN_COUNT`] at `now`), most used first.
pub fn frequent_ids(usage: &[PresetUsage], now: u64) -> Vec<String> {
    let mut frequent: Vec<(f64, &str)> = usage
        .iter()
        .map(|u| (u.count_at(now), u.id.as_str()))
        .filter(|(count, _)| *count >= FREQUENT_MIN_COUNT)
        .collect();
    frequent.sort_by(|a, b| b.0.total_cmp(&a.0));
    frequent.into_iter().map(|(_, id)| id.to_string()).collect()
}

/// `suggested` (in the schema's order) with its frequent presets moved to
/// the front, most used first; the rest keep their order.
pub fn boost_suggested(suggested: &[String], frequent: &[String]) -> Vec<String> {
    let mut out: Vec<String> = frequent
        .iter()
        .filter(|id| suggested.contains(id))
        .cloned()
        .collect();
    out.extend(
        suggested
            .iter()
            .filter(|id| !frequent.contains(id))
            .cloned(),
    );
    out
}

/// Common presets for a geometry, in display order. The iD tagging schema
/// has its own `preset_defaults`, but it is not part of the vendored data, so
/// this is a short hand-picked list; every id must exist in `presets.json`
/// and support the geometry (checked by a test).
pub fn common_preset_ids(geometry: Geometry) -> &'static [&'static str] {
    match geometry {
        Geometry::Point => &[
            "natural/tree",
            "amenity/bench",
            "amenity/waste_basket",
            "amenity/restaurant",
            "amenity/cafe",
            "amenity/fast_food",
            "shop",
            "shop/convenience",
            "amenity/parking",
            "amenity/place_of_worship",
            "amenity/post_box",
            "amenity/drinking_water",
        ],
        Geometry::Vertex => &[
            "highway/crossing",
            "highway/traffic_signals",
            "highway/stop",
            "highway/give_way",
            "barrier/gate",
            "barrier/bollard",
            "entrance",
            "highway/turning_circle",
            "highway/street_lamp",
            "natural/tree",
        ],
        Geometry::Line => &[
            "highway/residential",
            "highway/service",
            "highway/footway",
            "highway/path",
            "highway/cycleway",
            "highway/track",
            "highway/unclassified",
            "highway/tertiary",
            "barrier/fence",
            "barrier/wall",
            "waterway/stream",
            "waterway/river",
            "railway/rail",
        ],
        Geometry::Area => &[
            "building",
            "building/house",
            "building/garage",
            "building/shed",
            "building/apartments",
            "leisure/park",
            "amenity/parking",
            "landuse/residential",
            "landuse/grass",
            "landuse/forest",
            "natural/water",
            "leisure/playground",
            "leisure/pitch",
            "amenity/restaurant",
            "shop",
        ],
        Geometry::Relation => &["type/multipolygon", "type/route", "type/boundary"],
    }
}

/// Which group of the default list a preset belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    /// Presets the schema expects as vertices of the feature's parent ways.
    Suggested,
    Recent,
    Common,
}

/// The picker's list for an empty search: `suggested` (the presets the
/// parent ways expect, already ranked; see
/// [`PresetIndex::expected_vertices`] and [`boost_suggested`]) that suit any
/// of `geometries`, then the `frequent` presets (see [`frequent_ids`]) and
/// recents valid for any of them, then each geometry's common presets (best
/// geometry first), without repeats.
pub fn default_list<'a>(
    index: &'a PresetIndex,
    suggested: &[String],
    frequent: &[String],
    recents: &[String],
    geometries: &[Geometry],
) -> Vec<(Section, &'a Preset)> {
    let mut out: Vec<(Section, &Preset)> = Vec::new();
    let sections = [
        (Section::Suggested, suggested),
        (
            Section::Recent,
            &frequent[..frequent.len().min(MAX_RECENTS)],
        ),
        (Section::Recent, recents),
    ];
    for (section, ids) in sections {
        for id in ids {
            let Some(preset) = index.get(id) else {
                continue;
            };
            if preset.geometry.iter().any(|g| geometries.contains(g))
                && !out.iter().any(|(_, p)| p.id == preset.id)
            {
                out.push((section, preset));
            }
        }
    }
    for geometry in geometries {
        for id in common_preset_ids(*geometry) {
            let Some(preset) = index.get(id) else {
                continue;
            };
            if preset.geometry.contains(geometry) && !out.iter().any(|(_, p)| p.id == preset.id) {
                out.push((Section::Common, preset));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MemStore(Recents);

    impl RecentsStore for MemStore {
        fn load(&self) -> Recents {
            self.0.clone()
        }
        fn save(&mut self, recents: &Recents) {
            self.0 = recents.clone();
        }
    }

    const NOW: u64 = 1_800_000_000;
    const DAY: u64 = 24 * 3600;

    fn used(id: &str, times: usize, at: u64) -> Vec<PresetUsage> {
        let mut usage = Vec::new();
        for _ in 0..times {
            count_use(&mut usage, id, at);
        }
        usage
    }

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn most_recent_first_and_deduped() {
        let mut r = Vec::new();
        push_recent(&mut r, "a");
        push_recent(&mut r, "b");
        push_recent(&mut r, "a");
        assert_eq!(r, ids(&["a", "b"]));
    }

    #[test]
    fn capped() {
        let mut r = Vec::new();
        for i in 0..20 {
            push_recent(&mut r, &format!("p{i}"));
        }
        assert_eq!(r.len(), MAX_RECENTS);
        assert_eq!(r[0], "p19");
    }

    #[test]
    fn round_trip_through_injected_store() {
        let mut store = MemStore(Recents::default());
        record(&mut store, "building", NOW);
        record(&mut store, "natural/tree", NOW);
        record(&mut store, "building", NOW);
        let loaded = store.load();
        assert_eq!(loaded.ids, ids(&["building", "natural/tree"]));
        let count = |id: &str| loaded.usage.iter().find(|u| u.id == id).unwrap().count;
        assert_eq!(count("building"), 2.0);
        assert_eq!(count("natural/tree"), 1.0);
    }

    #[test]
    fn counts_halve_each_half_life() {
        let usage = used("building", 8, NOW);
        let later = NOW + (USAGE_HALF_LIFE_SECS as u64);
        assert!((usage[0].count_at(later) - 4.0).abs() < 1e-9);
        // A use later decays the old count before adding to it.
        let mut usage = usage;
        count_use(&mut usage, "building", later);
        assert!((usage[0].count - 5.0).abs() < 1e-9);
        assert_eq!(usage[0].last_used, later);
    }

    #[test]
    fn a_clock_going_backwards_does_not_inflate_counts() {
        let mut usage = used("building", 2, NOW);
        count_use(&mut usage, "building", NOW - DAY);
        assert_eq!(usage[0].count, 3.0);
        assert_eq!(usage[0].last_used, NOW);
    }

    #[test]
    fn old_and_excess_usage_is_forgotten() {
        let mut usage = used("old", 1, NOW - 200 * DAY);
        count_use(&mut usage, "new", NOW);
        assert_eq!(usage.len(), 1);
        assert_eq!(usage[0].id, "new");

        let mut usage = Vec::new();
        for i in 0..MAX_USAGE + 10 {
            count_use(&mut usage, &format!("p{i}"), NOW);
        }
        count_use(&mut usage, "p0", NOW);
        assert_eq!(usage.len(), MAX_USAGE);
        assert_eq!(usage[0].id, "p0");
    }

    #[test]
    fn frequent_needs_enough_recent_uses_and_ranks_by_count() {
        assert!(frequent_ids(&used("a", 2, NOW), NOW).is_empty());
        let mut usage = used("a", 6, NOW);
        for _ in 0..20 {
            count_use(&mut usage, "b", NOW);
        }
        assert_eq!(frequent_ids(&usage, NOW), ids(&["b", "a"]));
        // Two half-lives on, "a" (1.5) has faded out and "b" (5) has not.
        let later = NOW + 2 * (USAGE_HALF_LIFE_SECS as u64);
        assert_eq!(frequent_ids(&usage, later), ids(&["b"]));
    }

    #[test]
    fn boosting_moves_only_frequent_suggestions_ahead() {
        let suggested = ids(&["tower", "portal", "pole", "wind"]);
        assert_eq!(boost_suggested(&suggested, &[]), suggested);
        assert_eq!(
            boost_suggested(&suggested, &ids(&["other", "wind", "pole"])),
            ids(&["wind", "pole", "tower", "portal"])
        );
    }

    #[test]
    fn frequent_presets_lead_the_recent_section() {
        let index = crate::presets::preset_index();
        let list = default_list(
            index,
            &ids(&["power/tower"]),
            &ids(&["power/tower", "barrier/gate", "building"]),
            &ids(&["highway/crossing", "barrier/gate"]),
            &[Geometry::Vertex],
        );
        let head: Vec<(Section, &str)> = list
            .iter()
            .take(4)
            .map(|(s, p)| (*s, p.id.as_str()))
            .collect();
        // The frequent tower stays a suggestion and `building` can't be a
        // vertex; the frequent gate comes before the more recent crossing.
        assert_eq!(
            head,
            vec![
                (Section::Suggested, "power/tower"),
                (Section::Recent, "barrier/gate"),
                (Section::Recent, "highway/crossing"),
                (Section::Common, "highway/traffic_signals"),
            ]
        );
    }

    #[test]
    fn recents_filtered_by_geometry_and_unknown_ids_dropped() {
        let index = crate::presets::preset_index();
        let recents = ids(&[
            "highway/residential",
            "gone/away",
            "building",
            "natural/tree",
        ]);
        let list = default_list(index, &[], &[], &recents, &[Geometry::Area]);
        let recent: Vec<&str> = list
            .iter()
            .filter(|(s, _)| *s == Section::Recent)
            .map(|(_, p)| p.id.as_str())
            .collect();
        assert_eq!(recent, vec!["building"]);
        let list = default_list(index, &[], &[], &recents, &[Geometry::Point]);
        let recent: Vec<&str> = list
            .iter()
            .filter(|(s, _)| *s == Section::Recent)
            .map(|(_, p)| p.id.as_str())
            .collect();
        assert_eq!(recent, vec!["natural/tree"]);
    }

    #[test]
    fn recents_come_first_and_are_not_repeated_in_common() {
        let index = crate::presets::preset_index();
        let list = default_list(index, &[], &[], &ids(&["leisure/park"]), &[Geometry::Area]);
        assert_eq!(list[0].0, Section::Recent);
        assert_eq!(list[0].1.id, "leisure/park");
        assert_eq!(
            list.iter().filter(|(_, p)| p.id == "leisure/park").count(),
            1
        );
        assert!(list.iter().skip(1).all(|(s, _)| *s == Section::Common));
    }

    #[test]
    fn suggested_come_before_recents_and_are_not_repeated() {
        let index = crate::presets::preset_index();
        let suggested = ids(&["power/tower", "power/pole", "building"]);
        let recents = ids(&["power/pole", "highway/crossing"]);
        let list = default_list(index, &suggested, &[], &recents, &[Geometry::Vertex]);
        let head: Vec<(Section, &str)> = list
            .iter()
            .take(3)
            .map(|(s, p)| (*s, p.id.as_str()))
            .collect();
        // `building` can't be a vertex; the recent pole is listed once, as
        // a suggestion.
        assert_eq!(
            head,
            vec![
                (Section::Suggested, "power/tower"),
                (Section::Suggested, "power/pole"),
                (Section::Recent, "highway/crossing"),
            ]
        );
        assert_eq!(list.iter().filter(|(_, p)| p.id == "power/pole").count(), 1);
    }

    #[test]
    fn closed_way_gets_area_then_line_defaults() {
        let index = crate::presets::preset_index();
        let list = default_list(index, &[], &[], &[], &[Geometry::Area, Geometry::Line]);
        let first_line = list
            .iter()
            .position(|(_, p)| p.id == "highway/residential")
            .unwrap();
        let building = list.iter().position(|(_, p)| p.id == "building").unwrap();
        assert!(building < first_line);
    }

    #[test]
    fn every_common_id_resolves_for_its_geometry() {
        let index = crate::presets::preset_index();
        for g in [
            Geometry::Point,
            Geometry::Vertex,
            Geometry::Line,
            Geometry::Area,
            Geometry::Relation,
        ] {
            for id in common_preset_ids(g) {
                let p = index
                    .get(id)
                    .unwrap_or_else(|| panic!("unknown preset id {id}"));
                assert!(p.geometry.contains(&g), "{id} does not support {g:?}");
            }
        }
    }
}
