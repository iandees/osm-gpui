//! Feature filters: named groups of OSM features (roads, buildings,
//! landuse...) the user can hide from the map to make editing easier. A
//! hidden feature stays in the data, untouched and uploadable; it is only
//! left out of drawing, labels and hit testing.
//!
//! Each feature belongs to the first filter that matches it, custom filters
//! (the user's own, written as MapCSS selectors) before the built-in ones,
//! and to "Others" when none does. A feature is hidden when its filter is.
//! A way's vertex is hidden only when every way it is on is hidden, and an
//! untagged member way of a multipolygon goes with the relation.
//!
//! Every OSM layer owns its set (see `OsmLayer::set_feature_filters`) and
//! works out its features' hidden flags whenever it changes, so layers are
//! filtered independently. `LayerManager` only holds the set a new layer
//! starts with.

use crate::edtf::DateRange;
use crate::style::mapcss::{FeatureMatcher, ParseError};
use crate::tags::Tags;
use serde::{Deserialize, Serialize};

/// A built-in filter: a stable key (settings and message ids) and its
/// MapCSS selector list. Listed in matching order.
const BUILT_IN: &[(&str, &str)] = &[
    ("points", "node:tagged"),
    (
        "traffic_roads",
        "way[highway=motorway], way[highway=motorway_link], \
         way[highway=trunk], way[highway=trunk_link], \
         way[highway=primary], way[highway=primary_link], \
         way[highway=secondary], way[highway=secondary_link], \
         way[highway=tertiary], way[highway=tertiary_link], \
         way[highway=residential], way[highway=unclassified], \
         way[highway=living_street], way[highway=road], way[highway=busway]",
    ),
    (
        "service_roads",
        "way[highway=service], way[highway=track], way[highway=raceway]",
    ),
    (
        "paths",
        "way[highway=footway], way[highway=path], way[highway=cycleway], \
         way[highway=bridleway], way[highway=steps], way[highway=pedestrian], \
         way[highway=corridor]",
    ),
    ("buildings", "way[building][building!=no]"),
    ("building_parts", "way[building:part][building:part!=no]"),
    ("indoor", "way[indoor][indoor!=no]"),
    (
        "water",
        "way[waterway], way[natural=coastline], area[natural=water], \
         area[natural=bay], area[water], area[landuse=reservoir], area[landuse=basin]",
    ),
    (
        "landuse",
        "area[landuse], area[leisure], area[natural], area[amenity], \
         area[man_made], area[aeroway], area[place]",
    ),
    ("boundaries", "way[boundary]"),
    (
        "past_future",
        "way[highway=construction], way[highway=proposed], way[construction], \
         way[proposed], way[railway=abandoned], way[railway=disused], \
         way[railway=construction], way[railway=proposed]",
    ),
    ("rail", "way[railway]"),
    ("power", "way[power], node[power]"),
];

/// Key of the catch-all filter, always last.
pub const OTHERS: &str = "others";

/// A filter the user made, as settings keep it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomFilterDef {
    pub name: String,
    /// MapCSS selectors, comma separated (see [`FeatureMatcher`]).
    pub selector: String,
}

/// Everything the user chose about feature filters, as settings keep it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FilterSettings {
    /// Keys of the hidden filters.
    pub hidden: Vec<String>,
    /// The user's own filters, in matching order.
    pub custom: Vec<CustomFilterDef>,
    /// Keys of the built-in filters taken off the list.
    pub removed: Vec<String>,
    /// Built-in filters whose selectors the user changed: key -> selectors.
    pub overrides: std::collections::BTreeMap<String, String>,
    /// Whether the date filter is on offer (Settings > Editing): the Map
    /// Features panel shows its row and the range below applies only then.
    /// Off by default; it is for dated data such as OpenHistoricalMap's.
    pub dates_enabled: bool,
    /// The date range to show dated features from, as typed (see
    /// [`crate::edtf::DateRange::parse`]); both empty for no date filter.
    /// Kept while the date filter is turned off, so turning it back on
    /// restores it.
    pub date_from: String,
    pub date_to: String,
}

/// The shipped selectors of the built-in filter `key`.
pub fn built_in_selector(key: &str) -> Option<&'static str> {
    BUILT_IN.iter().find(|(k, _)| *k == key).map(|(_, s)| *s)
}

impl FilterSettings {
    /// Hide or show the filter `key`.
    pub fn set_hidden(&mut self, key: &str, hidden: bool) {
        self.hidden.retain(|k| k != key);
        if hidden {
            self.hidden.push(key.to_string());
        }
    }

    /// Show every filter.
    pub fn show_all(&mut self) {
        self.hidden.clear();
    }

    /// Show only the filter `keep`: hide every other one of `all` (the keys
    /// of the filters in use).
    pub fn hide_all_but(&mut self, all: &[String], keep: &str) {
        self.hidden = all.iter().filter(|k| *k != keep).cloned().collect();
    }

    /// Add a custom filter (after the others of its kind).
    pub fn add_custom(&mut self, def: CustomFilterDef) {
        self.custom.push(def);
    }

    /// Replace the custom filter at `index` with `def`, keeping its place and
    /// whether it is hidden under its new name.
    pub fn edit_custom(&mut self, index: usize, def: CustomFilterDef) {
        let Some(slot) = self.custom.get_mut(index) else {
            return;
        };
        let (old, new) = (custom_key(&slot.name), custom_key(&def.name));
        *slot = def;
        for k in &mut self.hidden {
            if *k == old {
                *k = new.clone();
            }
        }
    }

    /// Use `selector` for the built-in filter `key`; the shipped selectors
    /// clear the change.
    pub fn edit_built_in(&mut self, key: &str, selector: &str) {
        let selector = selector.trim();
        match built_in_selector(key) {
            Some(shipped) if normalise(shipped) == normalise(selector) => {
                self.overrides.remove(key);
            }
            Some(_) => {
                self.overrides.insert(key.to_string(), selector.to_string());
            }
            None => {}
        }
    }

    /// Give the built-in filter `key` its shipped selectors back.
    pub fn reset_built_in(&mut self, key: &str) {
        self.overrides.remove(key);
    }

    /// Take the filter `key` off the list: a custom one is forgotten, a
    /// built-in one is left out until restored. Its features go to the next
    /// filter that matches them. "Others" cannot be removed.
    pub fn remove(&mut self, key: &str) {
        if key == OTHERS {
            return;
        }
        self.hidden.retain(|k| k != key);
        if let Some(name) = key.strip_prefix("custom:") {
            self.custom.retain(|d| d.name != name);
        } else if built_in_selector(key).is_some() {
            self.overrides.remove(key);
            if !self.removed.iter().any(|k| k == key) {
                self.removed.push(key.to_string());
            }
        }
    }

    /// What a new layer starts from: the filters' definitions (custom ones,
    /// removed and edited built-ins) and whether the date filter is on offer,
    /// but no hidden filter and no date range, which belong to one layer.
    pub fn definitions(&self) -> FilterSettings {
        FilterSettings {
            hidden: Vec::new(),
            date_from: String::new(),
            date_to: String::new(),
            ..self.clone()
        }
    }

    /// Whether any built-in filter was removed or changed.
    pub fn built_ins_changed(&self) -> bool {
        !self.removed.is_empty() || !self.overrides.is_empty()
    }

    /// Bring back every removed built-in filter and undo every change to one.
    pub fn restore_built_ins(&mut self) {
        self.removed.clear();
        self.overrides.clear();
    }

    /// Show dated features only from the range `from`..`to` (either may be
    /// empty); both empty turns the date filter off.
    pub fn set_date_range(&mut self, from: &str, to: &str) {
        self.date_from = from.trim().to_string();
        self.date_to = to.trim().to_string();
    }

    /// The date range that applies: none while the date filter is turned
    /// off, or when the saved range is empty or no longer reads (settings
    /// edited by hand), which filters nothing rather than everything.
    pub fn active_date_range(&self) -> Option<DateRange> {
        if !self.dates_enabled {
            return None;
        }
        DateRange::parse(&self.date_from, &self.date_to)
            .ok()
            .flatten()
    }
}

/// Selector text with its whitespace collapsed, for comparing.
fn normalise(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Where a filter came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilterOrigin {
    /// One of [`BUILT_IN`] (or "others"); the key names its message.
    BuiltIn,
    /// The user's; its index in their list of custom filters.
    Custom(usize),
}

/// One filter of a [`FeatureFilterSet`].
#[derive(Debug, Clone, PartialEq)]
pub struct FeatureFilter {
    /// Built-in: its key. Custom: `custom:<name>`.
    pub key: String,
    /// Built-in: empty (the UI looks the name up by key). Custom: the name.
    pub name: String,
    pub origin: FilterOrigin,
    pub selector: String,
    /// `None` only for "others", which takes whatever nothing else does.
    matcher: Option<FeatureMatcher>,
    pub hidden: bool,
    /// A built-in filter whose selectors the user changed.
    pub edited: bool,
}

impl FeatureFilter {
    /// Whether it is the catch-all, which cannot be edited or removed.
    pub fn is_others(&self) -> bool {
        self.key == OTHERS
    }
}

/// The filters in matching order, and which are hidden.
#[derive(Debug, Clone, PartialEq)]
pub struct FeatureFilterSet {
    filters: Vec<FeatureFilter>,
    /// Indices into `filters` in the order they claim features: custom ones,
    /// then built-in ones the user edited (an edit is a deliberate choice,
    /// so it wins over the shipped filters), then the rest.
    match_order: Vec<usize>,
    /// Dated features outside this range are hidden too, whatever their
    /// filter (see [`crate::edtf`]).
    date_range: Option<DateRange>,
    /// What the set was made from, kept so a layer's choices can be changed
    /// (see [`Self::settings`]) and carried to a replacement layer.
    settings: FilterSettings,
}

impl Default for FeatureFilterSet {
    fn default() -> Self {
        Self::from_settings(&FilterSettings::default())
    }
}

/// What a custom filter's selector failed on.
pub fn validate_selector(selector: &str) -> Result<(), ParseError> {
    FeatureMatcher::parse(selector).map(|_| ())
}

/// What a feature is to the filters besides its tags: which of the rules of
/// `OsmLayer::refresh_hidden_with` decides its filter. Made by
/// `OsmLayer::filter_role`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilterRole {
    /// A node on no way: its own tags decide.
    LoneNode,
    /// A way. `area_relation` holds the tags of the first assembled
    /// multipolygon or boundary relation listing it, whose filter the way
    /// takes when no filter claims its own tags.
    Way {
        closed: bool,
        area_relation: Option<Tags>,
    },
    /// A multipolygon or boundary relation that assembled into an area.
    AreaRelation,
    /// A vertex of a way, or any other relation: its own tags never decide.
    Unfiltered,
}

impl FeatureFilterSet {
    /// The user's `custom` filters, then the built-in ones; the filters whose
    /// key is in `hidden` start hidden. A custom filter whose selector does
    /// not parse is kept (so the UI can show and remove it) but matches
    /// nothing.
    pub fn new(custom: &[CustomFilterDef], hidden: &[String]) -> Self {
        Self::from_settings(&FilterSettings {
            hidden: hidden.to_vec(),
            custom: custom.to_vec(),
            ..Default::default()
        })
    }

    /// The filters `settings` describe: the user's custom ones, then the
    /// built-in ones not removed (with the user's selectors where changed),
    /// then "others". A selector that does not parse matches nothing.
    pub fn from_settings(settings: &FilterSettings) -> Self {
        let is_hidden = |key: &str| settings.hidden.iter().any(|h| h == key);
        let mut filters = Vec::with_capacity(settings.custom.len() + BUILT_IN.len() + 1);
        for (i, def) in settings.custom.iter().enumerate() {
            let key = custom_key(&def.name);
            filters.push(FeatureFilter {
                hidden: is_hidden(&key),
                key,
                name: def.name.clone(),
                origin: FilterOrigin::Custom(i),
                selector: def.selector.clone(),
                matcher: FeatureMatcher::parse(&def.selector).ok(),
                edited: false,
            });
        }
        for &(key, shipped) in BUILT_IN {
            if settings.removed.iter().any(|k| k == key) {
                continue;
            }
            let custom = settings.overrides.get(key);
            let selector = custom.map_or(shipped, String::as_str);
            filters.push(FeatureFilter {
                key: key.to_string(),
                name: String::new(),
                origin: FilterOrigin::BuiltIn,
                selector: selector.to_string(),
                matcher: FeatureMatcher::parse(selector).ok(),
                hidden: is_hidden(key),
                edited: custom.is_some(),
            });
        }
        filters.push(FeatureFilter {
            key: OTHERS.to_string(),
            name: String::new(),
            origin: FilterOrigin::BuiltIn,
            selector: String::new(),
            matcher: None,
            hidden: is_hidden(OTHERS),
            edited: false,
        });
        let mut match_order: Vec<usize> = (0..filters.len()).collect();
        // Stable: custom (0), edited built-in (1), other built-in (2).
        match_order.sort_by_key(|&i| match (&filters[i].origin, filters[i].edited) {
            (FilterOrigin::Custom(_), _) => 0,
            (FilterOrigin::BuiltIn, true) => 1,
            (FilterOrigin::BuiltIn, false) => 2,
        });
        let date_range = settings.active_date_range();
        Self {
            filters,
            match_order,
            date_range,
            settings: settings.clone(),
        }
    }

    /// The choices this set was made from, kept in step with
    /// [`Self::set_hidden`] and [`Self::show_all`].
    pub fn settings(&self) -> &FilterSettings {
        &self.settings
    }

    /// The date range dated features are shown from, if any.
    pub fn date_range(&self) -> Option<&DateRange> {
        self.date_range.as_ref()
    }

    /// Whether the date range hides a feature tagged `tags`.
    pub fn outside_dates(&self, tags: &Tags) -> bool {
        self.date_range.as_ref().is_some_and(|r| !r.admits(tags))
    }

    /// Whether anything at all may be hidden: a hidden filter or a date
    /// range.
    pub fn hides_anything(&self) -> bool {
        self.any_hidden() || self.date_range.is_some()
    }

    pub fn filters(&self) -> &[FeatureFilter] {
        &self.filters
    }

    pub fn len(&self) -> usize {
        self.filters.len()
    }

    pub fn is_empty(&self) -> bool {
        self.filters.is_empty()
    }

    /// Index of "others", the catch-all.
    pub fn others(&self) -> usize {
        self.filters.len() - 1
    }

    /// Whether any filter is hidden (when none is, nothing need be checked).
    pub fn any_hidden(&self) -> bool {
        self.filters.iter().any(|f| f.hidden)
    }

    pub fn is_hidden(&self, idx: usize) -> bool {
        self.filters.get(idx).is_some_and(|f| f.hidden)
    }

    /// Keys of the hidden filters, as settings keep them.
    pub fn hidden_keys(&self) -> Vec<String> {
        self.filters
            .iter()
            .filter(|f| f.hidden)
            .map(|f| f.key.clone())
            .collect()
    }

    /// Hide or show the filter `key`. Returns whether anything changed.
    pub fn set_hidden(&mut self, key: &str, hidden: bool) -> bool {
        match self.filters.iter_mut().find(|f| f.key == key) {
            Some(f) if f.hidden != hidden => {
                f.hidden = hidden;
                self.settings.set_hidden(key, hidden);
                true
            }
            _ => false,
        }
    }

    /// Show every filter. Returns whether anything changed.
    pub fn show_all(&mut self) -> bool {
        let changed = self.any_hidden();
        for f in &mut self.filters {
            f.hidden = false;
        }
        self.settings.show_all();
        changed
    }

    fn first(&self, test: impl Fn(&FeatureMatcher) -> bool) -> usize {
        self.match_order
            .iter()
            .copied()
            .find(|&i| self.filters[i].matcher.as_ref().is_some_and(&test))
            .unwrap_or(self.others())
    }

    /// The filter a way belongs to. An untagged way is "others" (the caller
    /// lets a multipolygon's member way go with its relation).
    pub fn classify_way(&self, tags: &Tags, closed: bool) -> usize {
        if tags.is_empty() {
            return self.others();
        }
        self.first(|m| m.matches_way(tags, closed))
    }

    /// The filter a way belongs to when `relation_class` is the filter of the
    /// area relation that lists it, if one does: a way no filter claims by its
    /// own tags goes with that relation. The one rule behind both the layer's
    /// hidden flags and [`Self::classify`].
    pub fn classify_way_in(
        &self,
        tags: &Tags,
        closed: bool,
        relation_class: Option<usize>,
    ) -> usize {
        let own = self.classify_way(tags, closed);
        match relation_class {
            Some(class) if own == self.others() => class,
            _ => own,
        }
    }

    /// The filter a node on no way belongs to.
    pub fn classify_node(&self, tags: &Tags) -> usize {
        self.first(|m| m.matches_node(tags))
    }

    /// The filter an area relation (a multipolygon) belongs to.
    pub fn classify_area(&self, tags: &Tags) -> usize {
        self.first(|m| m.matches_area(tags))
    }

    /// The filter a feature in `role` tagged `tags` belongs to, worked out as
    /// the layer does for its hidden flags; `None` when its own tags do not
    /// decide.
    pub fn classify(&self, role: &FilterRole, tags: &Tags) -> Option<usize> {
        match role {
            FilterRole::LoneNode => Some(self.classify_node(tags)),
            FilterRole::Way {
                closed,
                area_relation,
            } => Some(self.classify_way_in(
                tags,
                *closed,
                area_relation.as_ref().map(|r| self.classify_area(r)),
            )),
            FilterRole::AreaRelation => {
                crate::multipolygon::is_area_relation(tags).then(|| self.classify_area(tags))
            }
            FilterRole::Unfiltered => None,
        }
    }

    /// The hidden filter that retagging a feature from `before` to `after`
    /// would move it into; `None` when the result is shown or the feature is
    /// in that filter already. An untagged feature that only "others" holds
    /// counts as in no filter yet, unless it is a way that goes with its
    /// area relation. The date range is not consulted.
    pub fn hidden_by_retag(&self, role: &FilterRole, before: &Tags, after: &Tags) -> Option<usize> {
        if before == after {
            return None;
        }
        let to = self.classify(role, after).filter(|&i| self.is_hidden(i))?;
        let from = self.classify(role, before);
        let with_relation = matches!(
            role,
            FilterRole::Way {
                area_relation: Some(_),
                ..
            }
        );
        let untyped = before.is_empty() && !with_relation && from == Some(self.others());
        (untyped || from != Some(to)).then_some(to)
    }
}

/// The settings key of a custom filter named `name`.
pub fn custom_key(name: &str) -> String {
    format!("custom:{name}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(pairs: &[(&str, &str)]) -> Tags {
        let mut t = Tags::new();
        for (k, v) in pairs {
            t.insert(k.to_string(), v.to_string());
        }
        t
    }

    fn key_of(set: &FeatureFilterSet, idx: usize) -> &str {
        &set.filters()[idx].key
    }

    #[test]
    fn the_date_range_applies_only_while_the_date_filter_is_on() {
        let mut s = FilterSettings::default();
        s.set_date_range("1880", "1890");
        let old = tags(&[("end_date", "1700")]);
        assert!(FeatureFilterSet::from_settings(&s).date_range().is_none());
        assert!(!FeatureFilterSet::from_settings(&s).outside_dates(&old));

        s.dates_enabled = true;
        let set = FeatureFilterSet::from_settings(&s);
        assert!(set.date_range().is_some());
        assert!(set.outside_dates(&old));
        assert!(set.hides_anything());

        // Turned off again, the range is kept for next time.
        s.dates_enabled = false;
        assert!(s.active_date_range().is_none());
        assert_eq!((s.date_from.as_str(), s.date_to.as_str()), ("1880", "1890"));
    }

    #[test]
    fn every_built_in_selector_parses() {
        for (key, sel) in BUILT_IN {
            assert!(FeatureMatcher::parse(sel).is_ok(), "{key}: {sel}");
        }
    }

    #[test]
    fn ways_land_in_the_expected_built_in_filter() {
        let set = FeatureFilterSet::default();
        type Case<'a> = (&'a [(&'a str, &'a str)], bool, &'a str);
        let cases: &[Case] = &[
            (&[("highway", "residential")], false, "traffic_roads"),
            (&[("highway", "service")], false, "service_roads"),
            (&[("highway", "footway")], false, "paths"),
            (&[("building", "yes")], true, "buildings"),
            (&[("building", "no"), ("landuse", "grass")], true, "landuse"),
            (&[("building:part", "yes")], true, "building_parts"),
            (&[("natural", "water")], true, "water"),
            (&[("natural", "wood")], true, "landuse"),
            (&[("waterway", "stream")], false, "water"),
            (&[("railway", "rail")], false, "rail"),
            (&[("railway", "abandoned")], false, "past_future"),
            (&[("power", "line")], false, "power"),
            (&[("boundary", "administrative")], false, "boundaries"),
            (&[("barrier", "fence")], false, "others"),
            // An area tag on an unclosed way is no area.
            (&[("landuse", "grass")], false, "others"),
        ];
        for (t, closed, want) in cases {
            let got = set.classify_way(&tags(t), *closed);
            assert_eq!(key_of(&set, got), *want, "{t:?} closed={closed}");
        }
    }

    #[test]
    fn tagged_nodes_are_points_and_untagged_ones_others() {
        let set = FeatureFilterSet::default();
        let poi = set.classify_node(&tags(&[("amenity", "cafe")]));
        assert_eq!(key_of(&set, poi), "points");
        assert_eq!(set.classify_node(&Tags::new()), set.others());
    }

    #[test]
    fn untagged_ways_are_others() {
        let set = FeatureFilterSet::default();
        assert_eq!(set.classify_way(&Tags::new(), true), set.others());
    }

    #[test]
    fn multipolygons_classify_as_areas() {
        let set = FeatureFilterSet::default();
        let mp = tags(&[("type", "multipolygon"), ("building", "yes")]);
        assert_eq!(key_of(&set, set.classify_area(&mp)), "buildings");
    }

    #[test]
    fn custom_filters_win_over_built_in_ones() {
        let custom = [CustomFilterDef {
            name: "Parking aisles".into(),
            selector: "way[highway=service][service=parking_aisle]".into(),
        }];
        let set = FeatureFilterSet::new(&custom, &[]);
        let aisle = tags(&[("highway", "service"), ("service", "parking_aisle")]);
        assert_eq!(
            key_of(&set, set.classify_way(&aisle, false)),
            "custom:Parking aisles"
        );
        let driveway = tags(&[("highway", "service"), ("service", "driveway")]);
        assert_eq!(
            key_of(&set, set.classify_way(&driveway, false)),
            "service_roads"
        );
    }

    #[test]
    fn a_bad_custom_selector_matches_nothing_but_stays_listed() {
        let custom = [CustomFilterDef {
            name: "Broken".into(),
            selector: "way[highway".into(),
        }];
        let set = FeatureFilterSet::new(&custom, &[]);
        assert_eq!(key_of(&set, 0), "custom:Broken");
        let road = tags(&[("highway", "primary")]);
        assert_eq!(
            key_of(&set, set.classify_way(&road, false)),
            "traffic_roads"
        );
    }

    #[test]
    fn hidden_keys_round_trip_through_new() {
        let mut set = FeatureFilterSet::default();
        assert!(!set.any_hidden());
        assert!(set.set_hidden("buildings", true));
        assert!(!set.set_hidden("buildings", true));
        let again = FeatureFilterSet::new(&[], &set.hidden_keys());
        assert_eq!(again, set);
        assert!(again.any_hidden());
        let mut all = again.clone();
        assert!(all.show_all());
        assert!(!all.any_hidden());
    }

    #[test]
    fn selector_validation_reports_errors() {
        assert!(validate_selector("way[highway=service]").is_ok());
        assert!(validate_selector("").is_err());
        assert!(validate_selector("way[highway=service] { color: red }").is_err());
        assert!(validate_selector("relation[type=route]").is_err());
    }

    fn keys(set: &FeatureFilterSet) -> Vec<&str> {
        set.filters().iter().map(|f| f.key.as_str()).collect()
    }

    #[test]
    fn a_removed_built_in_hands_its_features_on() {
        let mut s = FilterSettings::default();
        s.set_hidden("buildings", true);
        s.remove("buildings");
        assert!(s.hidden.is_empty());
        let set = FeatureFilterSet::from_settings(&s);
        assert!(!keys(&set).contains(&"buildings"));
        let house = tags(&[("building", "house")]);
        assert_eq!(set.classify_way(&house, true), set.others());
        s.restore_built_ins();
        assert!(keys(&FeatureFilterSet::from_settings(&s)).contains(&"buildings"));
    }

    #[test]
    fn hide_all_but_leaves_only_that_filter_shown() {
        let mut s = FilterSettings::default();
        s.set_hidden("buildings", true);
        let set = FeatureFilterSet::from_settings(&s);
        let all: Vec<String> = set.filters().iter().map(|f| f.key.clone()).collect();
        s.hide_all_but(&all, "buildings");
        let set = FeatureFilterSet::from_settings(&s);
        for f in set.filters() {
            assert_eq!(f.hidden, f.key != "buildings", "{}", f.key);
        }
    }

    #[test]
    fn others_cannot_be_removed() {
        let mut s = FilterSettings::default();
        s.remove(OTHERS);
        let set = FeatureFilterSet::from_settings(&s);
        assert_eq!(keys(&set).last(), Some(&OTHERS));
    }

    #[test]
    fn an_edited_built_in_uses_the_new_selectors_until_reset() {
        let mut s = FilterSettings::default();
        s.edit_built_in("paths", "way[highway=footway], way[highway=track]");
        let set = FeatureFilterSet::from_settings(&s);
        let track = tags(&[("highway", "track")]);
        // Service roads come first in the list, but an edited filter claims
        // features ahead of the unedited ones, so Paths takes the tracks.
        assert_eq!(key_of(&set, set.classify_way(&track, false)), "paths");
        let paths = set.filters().iter().find(|f| f.key == "paths").unwrap();
        assert!(paths.edited);
        s.reset_built_in("paths");
        let set = FeatureFilterSet::from_settings(&s);
        assert_eq!(
            key_of(&set, set.classify_way(&track, false)),
            "service_roads"
        );
        assert!(!s.built_ins_changed());
    }

    #[test]
    fn editing_a_built_in_back_to_its_shipped_selectors_clears_the_change() {
        let mut s = FilterSettings::default();
        s.edit_built_in("rail", "way[highway=x]");
        assert!(s.built_ins_changed());
        s.edit_built_in("rail", "  way[railway]  ");
        assert!(!s.built_ins_changed());
    }

    #[test]
    fn renaming_a_custom_filter_keeps_it_hidden_and_in_place() {
        let mut s = FilterSettings::default();
        let def = |name: &str| CustomFilterDef {
            name: name.into(),
            selector: "way[building=retail]".into(),
        };
        s.add_custom(def("A"));
        s.add_custom(def("B"));
        s.set_hidden("custom:A", true);
        s.edit_custom(0, def("Shops"));
        assert_eq!(s.custom[0].name, "Shops");
        assert_eq!(s.hidden, vec!["custom:Shops".to_string()]);
        s.remove("custom:Shops");
        assert_eq!(s.custom.len(), 1);
        assert!(s.hidden.is_empty());
    }

    /// The default filters with those keyed `hidden` hidden.
    fn hiding(hidden: &[&str]) -> FeatureFilterSet {
        let hidden: Vec<String> = hidden.iter().map(|k| k.to_string()).collect();
        FeatureFilterSet::new(&[], &hidden)
    }

    /// Index of the filter keyed `key`.
    fn at(set: &FeatureFilterSet, key: &str) -> usize {
        set.filters().iter().position(|f| f.key == key).unwrap()
    }

    fn way(closed: bool) -> FilterRole {
        FilterRole::Way {
            closed,
            area_relation: None,
        }
    }

    /// A closed way listed by a forest multipolygon.
    fn forest_member() -> FilterRole {
        FilterRole::Way {
            closed: true,
            area_relation: Some(tags(&[("type", "multipolygon"), ("landuse", "forest")])),
        }
    }

    #[test]
    fn a_feature_is_classified_as_its_role_says() {
        let set = FeatureFilterSet::default();
        type Case<'a> = (FilterRole, &'a [(&'a str, &'a str)], Option<&'a str>);
        let cases: &[Case] = &[
            (FilterRole::LoneNode, &[("amenity", "cafe")], Some("points")),
            (FilterRole::LoneNode, &[], Some("others")),
            (FilterRole::Unfiltered, &[("amenity", "cafe")], None),
            (way(true), &[("building", "yes")], Some("buildings")),
            (way(false), &[("landuse", "grass")], Some("others")),
            (way(true), &[("landuse", "grass")], Some("landuse")),
            // No filter claims the member's own tags: it goes with the
            // relation.
            (forest_member(), &[], Some("landuse")),
            (forest_member(), &[("barrier", "fence")], Some("landuse")),
            (forest_member(), &[("building", "yes")], Some("buildings")),
            (
                FilterRole::AreaRelation,
                &[("type", "multipolygon"), ("building", "yes")],
                Some("buildings"),
            ),
            // No longer an area relation: nothing classifies it.
            (FilterRole::AreaRelation, &[("type", "route")], None),
        ];
        for (role, t, want) in cases {
            let got = set.classify(role, &tags(t)).map(|i| key_of(&set, i));
            assert_eq!(got, *want, "{role:?} {t:?}");
        }
    }

    #[test]
    fn a_retag_into_a_hidden_filter_names_it() {
        let set = hiding(&["buildings"]);
        let none = Tags::new();
        assert_eq!(
            set.hidden_by_retag(&way(true), &none, &tags(&[("building", "yes")])),
            Some(at(&set, "buildings"))
        );
        assert_eq!(
            set.hidden_by_retag(&way(true), &none, &tags(&[("leisure", "park")])),
            None
        );
    }

    #[test]
    fn a_retag_that_stays_in_its_hidden_filter_is_allowed() {
        let building = tags(&[("building", "yes")]);
        let set = hiding(&["buildings"]);
        assert_eq!(
            set.hidden_by_retag(&way(true), &building, &tags(&[("building", "house")])),
            None
        );
        assert_eq!(set.hidden_by_retag(&way(true), &building, &building), None);

        // A move into another hidden filter names that one.
        let set = hiding(&["buildings", "landuse"]);
        assert_eq!(
            set.hidden_by_retag(&way(true), &building, &tags(&[("leisure", "park")])),
            Some(at(&set, "landuse"))
        );
    }

    #[test]
    fn an_untagged_feature_is_in_no_filter_yet() {
        let set = hiding(&[OTHERS]);
        let none = Tags::new();
        let fence = tags(&[("barrier", "fence")]);
        assert_eq!(
            set.hidden_by_retag(&way(false), &none, &fence),
            Some(set.others())
        );
        assert_eq!(
            set.hidden_by_retag(&way(false), &fence, &tags(&[("barrier", "wall")])),
            None
        );
        assert_eq!(set.hidden_by_retag(&way(false), &none, &none), None);
        assert_eq!(
            set.hidden_by_retag(&way(false), &none, &tags(&[("highway", "residential")])),
            None
        );
    }

    #[test]
    fn only_a_feature_its_own_tags_classify_is_reported() {
        let none = Tags::new();
        let bench = tags(&[("amenity", "bench")]);
        let set = hiding(&["points"]);
        assert_eq!(
            set.hidden_by_retag(&FilterRole::LoneNode, &none, &bench),
            Some(at(&set, "points"))
        );
        assert_eq!(
            set.hidden_by_retag(&FilterRole::Unfiltered, &none, &bench),
            None
        );

        // A multipolygon's member goes with the relation before and after,
        // whichever of the two filters is hidden.
        let fence = tags(&[("barrier", "fence")]);
        for hidden in ["landuse", OTHERS] {
            let set = hiding(&[hidden]);
            assert_eq!(
                set.hidden_by_retag(&forest_member(), &none, &fence),
                None,
                "{hidden} hidden"
            );
        }

        // So does the member of a relation that only "others" holds: with
        // "others" hidden it is among them already, tagged or not.
        let bare_member = FilterRole::Way {
            closed: true,
            area_relation: Some(tags(&[("type", "multipolygon")])),
        };
        assert_eq!(
            hiding(&[OTHERS]).hidden_by_retag(&bare_member, &none, &fence),
            None
        );
    }

    #[test]
    fn a_custom_filter_claims_before_the_built_in_one() {
        let custom = [CustomFilterDef {
            name: "Plain".into(),
            selector: "way[building=yes]".into(),
        }];
        let set = FeatureFilterSet::new(&custom, &["custom:Plain".to_string()]);
        let none = Tags::new();
        assert_eq!(
            set.hidden_by_retag(&way(true), &none, &tags(&[("building", "yes")])),
            Some(at(&set, "custom:Plain"))
        );
        assert_eq!(
            set.hidden_by_retag(&way(true), &none, &tags(&[("building", "house")])),
            None
        );
    }

    #[test]
    fn the_date_range_is_not_consulted() {
        let mut s = FilterSettings {
            dates_enabled: true,
            hidden: vec!["buildings".to_string()],
            ..Default::default()
        };
        s.set_date_range("1880", "1890");
        let set = FeatureFilterSet::from_settings(&s);
        let none = Tags::new();
        // Out of the range, which hides it, but in a filter that is shown.
        let park = tags(&[("leisure", "park"), ("end_date", "1700")]);
        assert!(set.outside_dates(&park));
        assert_eq!(set.hidden_by_retag(&way(true), &none, &park), None);
        // Out of the range and in a hidden filter: the filter is named.
        let building = tags(&[("building", "yes"), ("end_date", "1700")]);
        assert!(set.outside_dates(&building));
        assert_eq!(
            set.hidden_by_retag(&way(true), &none, &building),
            Some(at(&set, "buildings"))
        );
    }
}
