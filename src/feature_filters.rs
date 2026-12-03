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
//! The set is shared by every OSM layer (see `LayerManager`), which works
//! out its features' hidden flags whenever the set changes.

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
}

/// The filters in matching order, and which are hidden.
#[derive(Debug, Clone, PartialEq)]
pub struct FeatureFilterSet {
    filters: Vec<FeatureFilter>,
}

impl Default for FeatureFilterSet {
    fn default() -> Self {
        Self::new(&[], &[])
    }
}

/// What a custom filter's selector failed on.
pub fn validate_selector(selector: &str) -> Result<(), ParseError> {
    FeatureMatcher::parse(selector).map(|_| ())
}

impl FeatureFilterSet {
    /// The user's `custom` filters, then the built-in ones; the filters whose
    /// key is in `hidden` start hidden. A custom filter whose selector does
    /// not parse is kept (so the UI can show and remove it) but matches
    /// nothing.
    pub fn new(custom: &[CustomFilterDef], hidden: &[String]) -> Self {
        let is_hidden = |key: &str| hidden.iter().any(|h| h == key);
        let mut filters = Vec::with_capacity(custom.len() + BUILT_IN.len() + 1);
        for (i, def) in custom.iter().enumerate() {
            let key = custom_key(&def.name);
            filters.push(FeatureFilter {
                hidden: is_hidden(&key),
                key,
                name: def.name.clone(),
                origin: FilterOrigin::Custom(i),
                selector: def.selector.clone(),
                matcher: FeatureMatcher::parse(&def.selector).ok(),
            });
        }
        for &(key, selector) in BUILT_IN {
            filters.push(FeatureFilter {
                key: key.to_string(),
                name: String::new(),
                origin: FilterOrigin::BuiltIn,
                selector: selector.to_string(),
                matcher: Some(FeatureMatcher::parse(selector).expect("built-in filters parse")),
                hidden: is_hidden(key),
            });
        }
        filters.push(FeatureFilter {
            key: OTHERS.to_string(),
            name: String::new(),
            origin: FilterOrigin::BuiltIn,
            selector: String::new(),
            matcher: None,
            hidden: is_hidden(OTHERS),
        });
        Self { filters }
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
        changed
    }

    fn first(&self, test: impl Fn(&FeatureMatcher) -> bool) -> usize {
        self.filters
            .iter()
            .position(|f| f.matcher.as_ref().is_some_and(&test))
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

    /// The filter a node on no way belongs to.
    pub fn classify_node(&self, tags: &Tags) -> usize {
        self.first(|m| m.matches_node(tags))
    }

    /// The filter an area relation (a multipolygon) belongs to.
    pub fn classify_area(&self, tags: &Tags) -> usize {
        self.first(|m| m.matches_area(tags))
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
}
