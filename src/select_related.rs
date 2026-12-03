//! Select Connected and Select Similar: grow the selection to the objects
//! that are "the same thing" as what is selected.
//!
//! OSM splits one real-world thing into many ways: a street is cut wherever
//! its lanes, surface or bridge status change, a water slide into a piece
//! per section. Both actions start from the selected objects' *identity*: the
//! tags that say what a feature is (`highway=residential`,
//! `attraction=water_slide`) plus its name — or, for an unnamed feature, its
//! ref. Another object matches when it has the same value for every one of
//! those keys (and lacks the name when the seed does: an unnamed side street
//! is not part of a named road), whatever else it is tagged with. A named
//! road's ref is ignored, as it changes wherever a route joins the street.
//!
//! - **Select Connected** walks outwards from the selected ways through
//!   shared nodes, keeping each way that matches, so one click on a slide
//!   section selects the whole slide and stops at the stairs.
//! - **Select Similar** takes every object of the same kind in the layer
//!   that matches, connected or not (both carriageways of a dual road).

use std::collections::{HashSet, VecDeque};

use crate::tags::Tags;

/// Keys whose value says what a feature is. A seed's identity holds the ones
/// it has.
pub const TYPE_KEYS: &[&str] = &[
    "highway",
    "railway",
    "waterway",
    "aerialway",
    "aeroway",
    "attraction",
    "power",
    "barrier",
    "building",
    "building:part",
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
    "indoor",
];

/// What another object must match to count as the same thing as a seed:
/// `(key, value)` pairs, where `None` means "must not have this key".
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Identity(Vec<(String, Option<String>)>);

impl Identity {
    /// The identity of an object tagged `tags`, or `None` when it has no
    /// type tag (an untagged way, a bare vertex): there is nothing to say it
    /// is the same as anything else.
    pub fn of(tags: &Tags) -> Option<Self> {
        let mut pairs: Vec<(String, Option<String>)> = TYPE_KEYS
            .iter()
            .filter_map(|k| tags.get(k).map(|v| (k.to_string(), Some(v.to_string()))))
            .collect();
        if pairs.is_empty() {
            return None;
        }
        // The name says which feature it is; `ref` only when there is no
        // name, since a named road's ref changes where routes join it.
        let key = match tags.get("name") {
            Some(_) => "name",
            None if tags.get("ref").is_some() => "ref",
            None => "name",
        };
        pairs.push((key.to_string(), tags.get(key).map(str::to_string)));
        if key == "ref" {
            pairs.push(("name".to_string(), None));
        }
        Some(Self(pairs))
    }

    /// Whether an object tagged `tags` is the same thing.
    pub fn matches(&self, tags: &Tags) -> bool {
        self.0.iter().all(|(k, v)| tags.get(k) == v.as_deref())
    }

    /// A short human description, e.g. `highway=residential, name=Main St`,
    /// for the status bar.
    pub fn describe(&self) -> String {
        self.0
            .iter()
            .filter_map(|(k, v)| v.as_ref().map(|v| format!("{k}={v}")))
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
    fn describe_lists_the_present_identity_tags() {
        let id = Identity::of(&tags(&[("highway", "residential"), ("name", "Main St")])).unwrap();
        assert_eq!(id.describe(), "highway=residential, name=Main St");
    }
}
