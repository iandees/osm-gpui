//! Select Connected and Select Similar: grow the selection to the objects
//! that are "the same thing" as what is selected.
//!
//! OSM splits one real-world thing into many ways: a street is cut wherever
//! its lanes, surface or bridge status change, a water slide into a piece
//! per section. Both actions start from the selected objects' *identity*: the
//! tag that says what a feature is (`highway=residential`,
//! `attraction=water_slide`) and whatever the matching [`ThingRule`] says the
//! pieces of one such thing also share.
//!
//! - **Select Connected** walks outwards from the selected ways through
//!   shared nodes, keeping each way that matches, so one click on a slide
//!   section selects the whole slide and stops at the stairs.
//! - **Select Similar** takes every object of the same kind in the layer
//!   that matches, connected or not (both carriageways of a dual road).
//!
//! The rules are data ([`ThingRules`]), modelled on the curated features of
//! watmildon's XofY viewer (a tag plus an optional "group by" key), so more
//! kinds of thing can be described without new code.

use std::collections::{HashSet, VecDeque};
use std::sync::LazyLock;

use crate::tags::Tags;

/// What the pieces of one thing share besides their type tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupBy {
    /// These keys must not conflict: a piece may lack one, but two pieces
    /// with different values are different things. Suits things whose
    /// sections are only sometimes named (water slides, raceways).
    Loose(Vec<String>),
    /// These keys must be equal, absence included.
    Strict(Vec<String>),
    /// Networks (roads, rails, rivers): the name, strictly, so an unnamed
    /// side street is not part of a named road; for an unnamed seed, its
    /// `ref` instead. A named feature's ref is ignored, as it changes
    /// wherever a route joins the street.
    NameOrRef,
}

/// One kind of thing: features tagged `key=value` (any value when `value`
/// is `None`) are grouped by `group_by`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThingRule {
    pub key: String,
    pub value: Option<String>,
    pub group_by: GroupBy,
}

impl ThingRule {
    fn new(key: &str, value: Option<&str>, group_by: GroupBy) -> Self {
        Self {
            key: key.to_string(),
            value: value.map(str::to_string),
            group_by,
        }
    }
}

/// The rules Select Connected / Similar use. A feature's rule is the one for
/// its type tag's exact value if there is one, else the one for the key,
/// else `default`.
#[derive(Debug, Clone)]
pub struct ThingRules {
    pub rules: Vec<ThingRule>,
    pub default: GroupBy,
}

static BUILTIN: LazyLock<ThingRules> = LazyLock::new(ThingRules::builtin);

impl ThingRules {
    /// The rules the app ships with.
    pub fn builtin() -> Self {
        let name = || GroupBy::Loose(vec!["name".to_string()]);
        let rules = vec![
            ThingRule::new("highway", None, GroupBy::NameOrRef),
            // A circuit's pieces are rarely all named.
            ThingRule::new("highway", Some("raceway"), name()),
            ThingRule::new("railway", None, GroupBy::NameOrRef),
            ThingRule::new("waterway", None, GroupBy::NameOrRef),
            ThingRule::new("aerialway", None, GroupBy::NameOrRef),
            ThingRule::new("power", Some("line"), GroupBy::NameOrRef),
            ThingRule::new("power", Some("minor_line"), GroupBy::NameOrRef),
            ThingRule::new("power", Some("cable"), GroupBy::NameOrRef),
            ThingRule::new(
                "piste:type",
                None,
                GroupBy::Loose(vec!["piste:name".to_string(), "name".to_string()]),
            ),
        ];
        Self {
            rules,
            default: name(),
        }
    }

    fn group_by(&self, key: &str, value: &str) -> &GroupBy {
        let exact = self
            .rules
            .iter()
            .find(|r| r.key == key && r.value.as_deref() == Some(value));
        let any = || {
            self.rules
                .iter()
                .find(|r| r.key == key && r.value.is_none())
        };
        exact
            .or_else(any)
            .map(|r| &r.group_by)
            .unwrap_or(&self.default)
    }

    /// The identity of an object tagged `tags`, or `None` when it has no
    /// type tag (an untagged way, a bare vertex): there is nothing to say it
    /// is the same as anything else.
    pub fn identity(&self, tags: &Tags) -> Option<Identity> {
        let (key, value) = TYPE_KEYS
            .iter()
            .find_map(|k| tags.get(k).map(|v| (*k, v)))?;
        let mut conds = vec![Cond::strict(key, Some(value))];
        match self.group_by(key, value) {
            GroupBy::Loose(keys) => {
                conds.extend(keys.iter().map(|k| Cond::loose(k, tags.get(k))));
            }
            GroupBy::Strict(keys) => {
                conds.extend(keys.iter().map(|k| Cond::strict(k, tags.get(k))));
            }
            GroupBy::NameOrRef => match (tags.get("name"), tags.get("ref")) {
                (None, Some(r)) => {
                    conds.push(Cond::strict("ref", Some(r)));
                    conds.push(Cond::strict("name", None));
                }
                (name, _) => conds.push(Cond::strict("name", name)),
            },
        }
        Some(Identity(conds))
    }
}

/// Keys whose value says what a feature is, most telling first. A seed's
/// type tag is the first of these it has.
pub const TYPE_KEYS: &[&str] = &[
    // Rides are often also tagged highway= or railway=.
    "attraction",
    "highway",
    "railway",
    "waterway",
    "aerialway",
    "aeroway",
    "power",
    "barrier",
    "man_made",
    "natural",
    "landuse",
    "leisure",
    "amenity",
    "shop",
    "tourism",
    "historic",
    "office",
    "craft",
    "emergency",
    "healthcare",
    "public_transport",
    "place",
    "boundary",
    "route",
    "piste:type",
    "playground",
    "area:highway",
    // Weakest: a building's use is usually in another key.
    "building",
    "building:part",
    "indoor",
];

/// One condition of an identity on key `key`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Cond {
    key: String,
    /// The seed's value; `None` when it lacks the key.
    value: Option<String>,
    /// Strict: the other object's value must equal `value` (absence
    /// included). Loose: it only must not be a different value.
    strict: bool,
}

impl Cond {
    fn strict(key: &str, value: Option<&str>) -> Self {
        Self {
            key: key.to_string(),
            value: value.map(str::to_string),
            strict: true,
        }
    }

    fn loose(key: &str, value: Option<&str>) -> Self {
        Self {
            strict: false,
            ..Self::strict(key, value)
        }
    }

    fn holds(&self, tags: &Tags) -> bool {
        let other = tags.get(&self.key);
        if self.strict {
            return other == self.value.as_deref();
        }
        match (self.value.as_deref(), other) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        }
    }
}

/// What another object must match to count as the same thing as a seed.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Identity(Vec<Cond>);

impl Identity {
    /// The identity of an object tagged `tags` under the built-in rules.
    pub fn of(tags: &Tags) -> Option<Self> {
        BUILTIN.identity(tags)
    }

    /// Whether an object tagged `tags` is the same thing.
    pub fn matches(&self, tags: &Tags) -> bool {
        self.0.iter().all(|c| c.holds(tags))
    }

    /// A short human description, e.g. `highway=residential, name=Main St`,
    /// for the status bar.
    pub fn describe(&self) -> String {
        self.0
            .iter()
            .filter_map(|c| c.value.as_ref().map(|v| format!("{}={v}", c.key)))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// The ways connected to `seeds` through shared nodes, by way of ways that
/// match the identity of the seed they were reached from. Includes the seeds
/// themselves (those with an identity), each way once, in discovery order.
///
/// `tags_of(way)`, `nodes_of(way)` and `ways_at(node)` read the layer.
pub fn connected_ways(
    seeds: &[i64],
    tags_of: impl Fn(i64) -> Option<Tags>,
    nodes_of: impl Fn(i64) -> Vec<i64>,
    ways_at: impl Fn(i64) -> Vec<i64>,
) -> Vec<i64> {
    let mut out = Vec::new();
    let mut taken: HashSet<i64> = HashSet::new();
    for &seed in seeds {
        if taken.contains(&seed) {
            continue;
        }
        let Some(identity) = tags_of(seed).as_ref().and_then(Identity::of) else {
            continue;
        };
        // Per seed, so a seed already absorbed by another identity's walk
        // still grows its own group.
        let mut seen: HashSet<i64> = HashSet::from([seed]);
        let mut seen_nodes: HashSet<i64> = HashSet::new();
        let mut queue = VecDeque::from([seed]);
        while let Some(way) = queue.pop_front() {
            if taken.insert(way) {
                out.push(way);
            }
            for node in nodes_of(way) {
                if !seen_nodes.insert(node) {
                    continue;
                }
                for next in ways_at(node) {
                    if seen.insert(next) && tags_of(next).is_some_and(|t| identity.matches(&t)) {
                        queue.push_back(next);
                    }
                }
            }
        }
    }
    out
}

/// Of `candidates` (`(id, tags)`), those matching the identity of any of
/// `seed_tags`, in candidate order.
pub fn similar<'a>(
    seed_tags: &[Tags],
    candidates: impl IntoIterator<Item = (i64, &'a Tags)>,
) -> Vec<i64> {
    let identities: Vec<Identity> = {
        let mut seen = HashSet::new();
        seed_tags
            .iter()
            .filter_map(Identity::of)
            .filter(|i| seen.insert(i.clone()))
            .collect()
    };
    if identities.is_empty() {
        return Vec::new();
    }
    candidates
        .into_iter()
        .filter(|(_, tags)| identities.iter().any(|i| i.matches(tags)))
        .map(|(id, _)| id)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn tags(pairs: &[(&str, &str)]) -> Tags {
        Tags::from_pairs(pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())))
    }

    /// A tiny way graph: way id -> (nodes, tags).
    struct Graph(HashMap<i64, (Vec<i64>, Tags)>);

    impl Graph {
        fn connected(&self, seeds: &[i64]) -> Vec<i64> {
            let mut got = connected_ways(
                seeds,
                |w| self.0.get(&w).map(|(_, t)| t.clone()),
                |w| self.0.get(&w).map(|(n, _)| n.clone()).unwrap_or_default(),
                |n| {
                    let mut ws: Vec<i64> = self
                        .0
                        .iter()
                        .filter(|(_, (ns, _))| ns.contains(&n))
                        .map(|(&id, _)| id)
                        .collect();
                    ws.sort();
                    ws
                },
            );
            got.sort();
            got
        }
    }

    fn slide_park() -> Graph {
        let slide = tags(&[("attraction", "water_slide"), ("name", "Twister")]);
        let other = tags(&[("attraction", "water_slide"), ("name", "Plunge")]);
        let steps = tags(&[("highway", "steps")]);
        Graph(HashMap::from([
            // Twister in three sections, 1-2-3-4.
            (1, (vec![1, 2], slide.clone())),
            (
                2,
                (vec![2, 3], {
                    let mut t = slide.clone();
                    t.insert("tunnel", "yes");
                    t
                }),
            ),
            (3, (vec![3, 4], slide)),
            // Stairs up to Twister's top, and Plunge starting there too.
            (4, (vec![10, 1], steps)),
            (5, (vec![1, 20], other)),
        ]))
    }

    #[test]
    fn connected_follows_the_slide_and_stops_at_other_things() {
        assert_eq!(slide_park().connected(&[2]), vec![1, 2, 3]);
    }

    #[test]
    fn connected_ignores_a_seed_with_no_type_tag() {
        let mut g = slide_park();
        g.0.insert(9, (vec![4, 5], tags(&[("note", "x")])));
        assert_eq!(g.connected(&[9]), Vec::<i64>::new());
    }

    #[test]
    fn connected_unions_groups_of_several_seeds() {
        assert_eq!(slide_park().connected(&[1, 5]), vec![1, 2, 3, 5]);
    }

    #[test]
    fn a_named_road_does_not_absorb_an_unnamed_one() {
        let main = tags(&[("highway", "residential"), ("name", "Main St")]);
        let id = Identity::of(&main).unwrap();
        assert!(id.matches(&tags(&[
            ("highway", "residential"),
            ("name", "Main St"),
            ("bridge", "yes"),
        ])));
        assert!(!id.matches(&tags(&[("highway", "residential")])));
        assert!(!id.matches(&tags(&[("highway", "tertiary"), ("name", "Main St")])));
    }

    #[test]
    fn a_named_road_keeps_going_where_its_ref_changes() {
        // Washington Ave S, Minneapolis: MN 65 joins CR 152 part way along.
        let id = Identity::of(&tags(&[
            ("highway", "primary"),
            ("name", "Washington Avenue South"),
            ("ref", "CR 152"),
        ]))
        .unwrap();
        assert!(id.matches(&tags(&[
            ("highway", "primary"),
            ("name", "Washington Avenue South"),
            ("ref", "MN 65;CR 152"),
        ])));
    }

    #[test]
    fn an_unnamed_road_is_matched_by_ref() {
        let id = Identity::of(&tags(&[("highway", "motorway"), ("ref", "I 35W")])).unwrap();
        assert!(id.matches(&tags(&[("highway", "motorway"), ("ref", "I 35W")])));
        assert!(!id.matches(&tags(&[("highway", "motorway"), ("ref", "I 94")])));
        assert!(!id.matches(&tags(&[
            ("highway", "motorway"),
            ("ref", "I 35W"),
            ("name", "Some Bridge"),
        ])));
    }

    #[test]
    fn an_unnamed_seed_matches_only_unnamed_objects() {
        let id = Identity::of(&tags(&[("highway", "service")])).unwrap();
        assert!(id.matches(&tags(&[("highway", "service"), ("service", "alley")])));
        assert!(!id.matches(&tags(&[("highway", "service"), ("name", "Back Ln")])));
    }

    #[test]
    fn similar_finds_disconnected_matches() {
        let a = tags(&[
            ("highway", "primary"),
            ("name", "Route 9"),
            ("oneway", "yes"),
        ]);
        let b = tags(&[
            ("highway", "primary"),
            ("name", "Route 9"),
            ("oneway", "-1"),
        ]);
        let c = tags(&[("highway", "primary"), ("name", "Elm")]);
        let got = similar(std::slice::from_ref(&a), [(1, &a), (2, &b), (3, &c)]);
        assert_eq!(got, vec![1, 2]);
    }

    #[test]
    fn an_unnamed_slide_section_joins_the_named_slide() {
        let mut g = slide_park();
        g.0.insert(6, (vec![4, 5], tags(&[("attraction", "water_slide")])));
        assert_eq!(g.connected(&[1]), vec![1, 2, 3, 6]);
        // From the unnamed section the identity is the seed's, which has no
        // name to conflict with, so Plunge (sharing Twister's top) comes too.
        assert_eq!(g.connected(&[6]), vec![1, 2, 3, 5, 6]);
    }

    #[test]
    fn an_exact_value_rule_beats_the_key_rule() {
        // highway=* groups by name strictly; highway=raceway loosely.
        let road = Identity::of(&tags(&[("highway", "primary"), ("name", "A")])).unwrap();
        assert!(!road.matches(&tags(&[("highway", "primary")])));
        let track = Identity::of(&tags(&[("highway", "raceway"), ("name", "Circuit")])).unwrap();
        assert!(track.matches(&tags(&[("highway", "raceway")])));
        assert!(!track.matches(&tags(&[("highway", "raceway"), ("name", "Pit Lane")])));
    }

    #[test]
    fn a_ride_is_typed_by_attraction_before_highway() {
        let id = Identity::of(&tags(&[
            ("attraction", "summer_toboggan"),
            ("highway", "path"),
        ]))
        .unwrap();
        assert_eq!(id.describe(), "attraction=summer_toboggan");
    }

    #[test]
    fn rules_are_data_that_can_be_extended() {
        let mut rules = ThingRules::builtin();
        rules.rules.push(ThingRule {
            key: "barrier".into(),
            value: Some("fence".into()),
            group_by: GroupBy::Strict(vec!["fence_type".into()]),
        });
        let id = rules
            .identity(&tags(&[("barrier", "fence"), ("fence_type", "chain_link")]))
            .unwrap();
        assert!(id.matches(&tags(&[("barrier", "fence"), ("fence_type", "chain_link")])));
        assert!(!id.matches(&tags(&[("barrier", "fence"), ("fence_type", "wood")])));
        assert!(!id.matches(&tags(&[("barrier", "fence")])));
    }

    #[test]
    fn describe_lists_the_present_identity_tags() {
        let id = Identity::of(&tags(&[("highway", "residential"), ("name", "Main St")])).unwrap();
        assert_eq!(id.describe(), "highway=residential, name=Main St");
    }
}
