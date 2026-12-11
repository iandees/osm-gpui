//! Tests use rule snippets written for this project.

use super::*;
use crate::osm::{OsmMember, OsmNode};
use std::sync::Arc;

mod more;

fn node(id: i64, lon: f64, lat: f64, pairs: &[(&str, &str)]) -> OsmNode {
    OsmNode {
        id: NodeId(id),
        lat,
        lon,
        version: 1,
        tags: Tags::from(pairs),
    }
}

fn way(id: i64, nodes: &[i64], pairs: &[(&str, &str)]) -> OsmWay {
    OsmWay {
        id: WayId(id),
        nodes: NodeId::from_raw_vec(nodes),
        version: 1,
        tags: Tags::from(pairs),
    }
}

fn relation(id: i64, members: &[(MemberType, i64, &str)], pairs: &[(&str, &str)]) -> OsmRelation {
    OsmRelation {
        id: RelationId(id),
        members: members
            .iter()
            .map(|&(t, r, role)| OsmMember {
                member_type: t,
                reference: r,
                role: role.to_string(),
            })
            .collect(),
        version: 1,
        tags: Tags::from(pairs),
    }
}

fn data(nodes: Vec<OsmNode>, ways: Vec<OsmWay>, relations: Vec<OsmRelation>) -> OsmData {
    OsmData {
        nodes: nodes.into_iter().map(|n| (n.id, n)).collect(),
        ways: ways.into_iter().map(|w| (w.id, w)).collect(),
        relations,
        bounds: Vec::new(),
    }
}

fn changed(nodes: &[i64], ways: &[i64], relations: &[i64]) -> Changes {
    Changes {
        nodes: NodeId::from_raw_vec(nodes).into_iter().collect(),
        ways: WayId::from_raw_vec(ways).into_iter().collect(),
        relations: RelationId::from_raw_vec(relations).into_iter().collect(),
    }
}

fn run(src: &str, d: &OsmData, c: &Changes) -> Vec<Finding> {
    let set = Arc::new(parse("t.mapcss", src));
    validate_sets(d, c, &[set])
}

fn one_node(pairs: &[(&str, &str)]) -> OsmData {
    data(vec![node(1, 0.0, 0.0, pairs)], vec![], vec![])
}

fn messages(f: &[Finding]) -> Vec<&str> {
    f.iter().map(|f| f.message.as_str()).collect()
}

#[test]
fn a_matching_rule_raises_its_message_with_the_severity_it_names() {
    let src = r#"
        node[amenity=cafe][!name] { throwWarning: "cafe has no name"; }
        node[amenity=cafe][!opening_hours] { throwError: "cafe has no hours"; }
        node[amenity=cafe][name] { throwOther: "named"; }
    "#;
    let f = run(
        src,
        &one_node(&[("amenity", "cafe")]),
        &changed(&[1], &[], &[]),
    );
    assert_eq!(messages(&f), vec!["cafe has no name", "cafe has no hours"]);
    assert_eq!(f[0].severity, Severity::Warning);
    assert_eq!(f[1].severity, Severity::Error);
    assert_eq!(f[0].check, super::super::Check::Imported);
    assert_eq!(f[0].features, vec![(FeatureKind::Node, 1)]);
}

#[test]
fn only_changed_objects_are_checked() {
    let src = r#"node[a=b] { throwWarning: "x"; }"#;
    let d = data(
        vec![
            node(1, 0.0, 0.0, &[("a", "b")]),
            node(2, 0.0, 0.0, &[("a", "b")]),
        ],
        vec![],
        vec![],
    );
    let f = run(src, &d, &changed(&[2], &[], &[]));
    assert_eq!(f[0].features, vec![(FeatureKind::Node, 2)]);
    assert_eq!(f.len(), 1);
    assert!(run(src, &d, &changed(&[], &[], &[])).is_empty());
}

#[test]
fn tag_tests_cover_regex_prefix_lists_and_numbers() {
    let src = r#"
        node[name=~/^[A-Z]{2}\d+$/] { throwWarning: "re"; }
        node[name!~/\d/] { throwWarning: "no digit"; }
        node[ref^="X"] { throwWarning: "prefix"; }
        node[ref$="9"] { throwWarning: "suffix"; }
        node[ref*="-"] { throwWarning: "contains"; }
        node[tags~=b] { throwWarning: "list"; }
        node[ele>100][ele<=200] { throwWarning: "range"; }
        node[?oneway] { throwWarning: "bool"; }
        node[/^addr:/] { throwWarning: "keyre"; }
        node[ele=~/(?i)^ABC$/i] { throwWarning: "never"; }
    "#;
    let d = one_node(&[
        ("name", "AB12"),
        ("ref", "X-9"),
        ("tags", "a; b;c"),
        ("ele", "150"),
        ("oneway", "yes"),
        ("addr:street", "S"),
    ]);
    let f = run(src, &d, &changed(&[1], &[], &[]));
    let mut got = messages(&f);
    got.sort();
    let mut want = vec![
        "re", "prefix", "suffix", "contains", "list", "range", "bool", "keyre",
    ];
    want.sort();
    assert_eq!(got, want);
}

#[test]
fn classes_set_by_one_rule_are_seen_by_the_next() {
    let src = r#"
        way[highway] { set .road; }
        way.road[surface=gravel] { set .rough; }
        way.road.rough!.checked[maxspeed>80] { throwWarning: "fast on rough road"; }
        way!.road { throwWarning: "not a road"; }
    "#;
    let d = data(
        vec![node(1, 0.0, 0.0, &[]), node(2, 0.1, 0.0, &[])],
        vec![
            way(
                10,
                &[1, 2],
                &[
                    ("highway", "track"),
                    ("surface", "gravel"),
                    ("maxspeed", "100"),
                ],
            ),
            way(11, &[1, 2], &[("waterway", "ditch")]),
        ],
        vec![],
    );
    let f = run(src, &d, &changed(&[], &[10, 11], &[]));
    assert_eq!(
        f.iter()
            .map(|f| (f.message.as_str(), f.features[0].1))
            .collect::<Vec<_>>(),
        vec![("fast on rough road", 10), ("not a road", 11)]
    );
}

#[test]
fn other_bracket_spellings() {
    let src = r#"
        node[a][b][a=*b] { throwWarning: "same value"; }
        node[a][c][a != *c] { throwWarning: "different value"; }
        node[oneway?] { throwWarning: "yes-ish"; }
        node[!bridge?] { throwWarning: "no bridge"; }
        node[!/^addr:/] { throwWarning: "no address"; }
        node[mod(tag("n"), 2) = 1] { throwWarning: "odd"; }
        node[a] { set flagged; }
        node.flagged[b] { throwWarning: "flagged"; }
    "#;
    let d = one_node(&[
        ("a", "1"),
        ("b", "1"),
        ("c", "2"),
        ("oneway", "yes"),
        ("n", "3"),
    ]);
    let f = run(src, &d, &changed(&[1], &[], &[]));
    let mut got = messages(&f);
    got.sort();
    assert_eq!(
        got,
        vec![
            "different value",
            "flagged",
            "no address",
            "no bridge",
            "odd",
            "same value",
            "yes-ish"
        ]
    );
}

#[test]
fn set_tag_is_visible_to_later_rules_only() {
    let src = r#"
        node[a] { set b=c; }
        node[b=c] { throwWarning: "b was set"; }
    "#;
    let f = run(src, &one_node(&[("a", "1")]), &changed(&[1], &[], &[]));
    assert_eq!(messages(&f), vec!["b was set"]);
}

#[test]
fn child_selector_uses_the_right_hand_side_as_subject() {
    // The way is the subject: it is a member of a route relation.
    let src = r#"
        relation[type=route] > way[!name] { throwWarning: "unnamed route way"; }
        relation[type=route] >[role=stop] node { throwWarning: "stop node"; }
        way > node[crossing] { throwWarning: "crossing in way"; }
    "#;
    let d = data(
        vec![
            node(1, 0.0, 0.0, &[("crossing", "zebra")]),
            node(2, 0.1, 0.0, &[]),
            node(3, 0.2, 0.0, &[]),
        ],
        vec![way(10, &[1, 2], &[("highway", "path")])],
        vec![relation(
            50,
            &[
                (MemberType::Way, 10, ""),
                (MemberType::Node, 3, "stop"),
                (MemberType::Node, 2, "other"),
            ],
            &[("type", "route")],
        )],
    );
    let f = run(src, &d, &changed(&[1, 2, 3], &[10], &[]));
    let mut got: Vec<(String, i64)> = f
        .iter()
        .map(|f| (f.message.clone(), f.features[0].1))
        .collect();
    got.sort();
    assert_eq!(
        got,
        vec![
            ("crossing in way".into(), 1),
            ("stop node".into(), 3),
            ("unnamed route way".into(), 10),
        ]
    );
}

#[test]
fn parent_selector_and_link_index() {
    let src = r#"
        node[barrier] < way[highway] { throwWarning: "way has a barrier"; }
        way >[index=1] node[entrance] { throwWarning: "first node is an entrance"; }
        way >[index=-1] node[entrance] { throwWarning: "last node is an entrance"; }
    "#;
    let d = data(
        vec![
            node(1, 0.0, 0.0, &[("entrance", "yes")]),
            node(2, 0.1, 0.0, &[("barrier", "gate")]),
            node(3, 0.2, 0.0, &[]),
        ],
        vec![way(10, &[1, 2, 3], &[("highway", "service")])],
        vec![],
    );
    let f = run(src, &d, &changed(&[], &[10], &[]));
    let got: Vec<&str> = messages(&f);
    assert!(got.contains(&"way has a barrier"));
    assert!(!got.contains(&"last node is an entrance"));
    // The node is not a subject of a changed way's check: only the way is.
    assert!(!got.contains(&"first node is an entrance"));
    let f = run(src, &d, &changed(&[1], &[], &[]));
    assert!(messages(&f).contains(&"first node is an entrance"));
}

#[test]
fn pseudo_classes() {
    let src = r#"
        way:closed[building] { throwWarning: "closed building"; }
        way!:closed[building] { throwWarning: "open building"; }
        node:connection { throwWarning: "junction"; }
        node:unconnected[amenity] { throwWarning: "lonely poi"; }
        way:new { throwWarning: "new way"; }
        area[landuse] { throwWarning: "area landuse"; }
    "#;
    let d = data(
        vec![
            node(1, 0.0, 0.0, &[]),
            node(2, 0.1, 0.0, &[]),
            node(3, 0.1, 0.1, &[]),
            node(4, 0.5, 0.5, &[("amenity", "bench")]),
        ],
        vec![
            way(-1, &[1, 2, 3, 1], &[("building", "yes"), ("landuse", "x")]),
            way(11, &[1, 2], &[("building", "yes")]),
        ],
        vec![],
    );
    let f = run(src, &d, &changed(&[1, 4], &[-1, 11], &[]));
    let mut got = messages(&f);
    got.sort();
    assert_eq!(
        got,
        vec![
            "area landuse",
            "closed building",
            "junction",
            "lonely poi",
            "new way",
            "open building"
        ]
    );
}

#[test]
fn eval_and_message_building() {
    let src = r#"
        node[maxspeed][maxspeed!~/^\d+$/] {
            throwWarning: tr("maxspeed {0} has no unit-free form (key {1})", tag("maxspeed"), "{0.key}");
            group: "Speed";
        }
        node[eval("number_of_tags() > 2")] { throwWarning: concat("many tags: ", number_of_tags()); }
        node[(tag("a") = tag("b"))] { throwWarning: "a equals b"; }
        node[ele] {
            throwWarning: eval(tag("ele") > 8000 ? "too high" : "ok");
        }
        node[note] { throwWarning: "len " + length(tag("note")); }
    "#;
    let d = one_node(&[
        ("maxspeed", "50 mph"),
        ("a", "1"),
        ("b", "1.0"),
        ("ele", "9000"),
        ("note", "abcd"),
    ]);
    let f = run(src, &d, &changed(&[1], &[], &[]));
    let got = messages(&f);
    assert!(
        got.contains(&"maxspeed 50 mph has no unit-free form (key maxspeed)"),
        "{got:?}"
    );
    assert!(got.contains(&"many tags: 5"), "{got:?}");
    assert!(got.contains(&"a equals b"), "{got:?}");
    assert!(got.contains(&"too high"), "{got:?}");
    assert!(got.contains(&"len 4"), "{got:?}");
}

#[test]
fn fixes_become_one_fix_with_ordered_ops() {
    let src = r#"
        node[highway=ford] {
            throwWarning: "use ford=yes";
            fixRemove: "highway";
            fixAdd: "ford=yes";
            fixChangeKey: "old=>new";
        }
    "#;
    let d = one_node(&[("highway", "ford"), ("old", "v")]);
    let f = run(src, &d, &changed(&[1], &[], &[]));
    let fix = f[0].fix.as_ref().expect("fix");
    let k = FeatureKind::Node;
    assert_eq!(
        fix.ops,
        vec![
            FixOp::RemoveTag {
                kind: k,
                id: 1,
                key: "highway".into()
            },
            FixOp::SetTag {
                kind: k,
                id: 1,
                key: "ford".into(),
                value: "yes".into()
            },
            FixOp::RemoveTag {
                kind: k,
                id: 1,
                key: "old".into()
            },
            FixOp::SetTag {
                kind: k,
                id: 1,
                key: "new".into(),
                value: "v".into()
            },
        ]
    );
}

#[test]
fn a_fix_applies_through_a_recording_as_one_undoable_step() {
    use crate::edit_ops::Recording;
    use crate::layers::osm_layer::OsmLayer;
    use crate::layers::LayerId;
    let src = r#"
        node[highway=ford] { throwWarning: "x"; fixRemove: "highway"; fixAdd: "ford=yes"; }
    "#;
    let d = one_node(&[("highway", "ford")]);
    let f = run(src, &d, &changed(&[1], &[], &[]));
    let mut layer = OsmLayer::new_with_data(LayerId(1), "L", Arc::new(d));
    let mut rec = Recording::new(LayerId(1), &mut layer);
    super::super::apply_fix(&mut rec, f[0].fix.as_ref().unwrap()).unwrap();
    let ops = rec.into_ops();
    assert!(!ops.is_empty());
    let out = layer.get_osm_data().unwrap();
    let tags = &out.nodes[&NodeId(1)].tags;
    assert_eq!(tags.get("ford"), Some("yes"));
    assert!(!tags.contains_key("highway"));
}

#[test]
fn two_rules_on_one_object_have_different_keys_and_fixes_stay_apart() {
    use crate::ui::validation_list::finding_key;
    let src = r#"
        node[a] { throwWarning: "first"; fixAdd: "x=1"; }
        node[a] { throwWarning: "second"; fixAdd: "y=2"; }
        node[a] { throwWarning: "same text"; }
        node[a] { throwWarning: "same text"; }
    "#;
    let make = |pairs: &[(&str, &str)]| {
        let f = run(src, &one_node(pairs), &changed(&[1], &[], &[]));
        f.into_iter()
            .map(|finding| crate::validator::Entry {
                layer: crate::layers::LayerId(1),
                finding,
                label: String::new(),
            })
            .collect::<Vec<_>>()
    };
    let before = make(&[("a", "1")]);
    assert_eq!(before.len(), 4);
    let keys: Vec<_> = before.iter().map(finding_key).collect();
    for i in 0..keys.len() {
        for j in i + 1..keys.len() {
            assert_ne!(keys[i], keys[j]);
        }
    }
    // Selecting one key picks exactly one finding, with only its own fix.
    let pick = keys[0].clone();
    let chosen: Vec<_> = before.iter().filter(|e| finding_key(e) == pick).collect();
    assert_eq!(chosen.len(), 1);
    let ops = &chosen[0].finding.fix.as_ref().unwrap().ops;
    assert_eq!(ops.len(), 1);
    assert!(matches!(&ops[0], FixOp::SetTag { key, .. } if key == "x"));
    // After an edit changes the quoted tag value, the same rules keep their keys.
    let after = make(&[("a", "2")]);
    assert_eq!(keys, after.iter().map(finding_key).collect::<Vec<_>>());
}

#[test]
fn a_fix_that_changes_nothing_is_not_offered() {
    let src = r#"node[a] { throwWarning: "x"; fixAdd: "a=1"; }"#;
    let f = run(src, &one_node(&[("a", "1")]), &changed(&[1], &[], &[]));
    assert!(f[0].fix.is_none());
}

#[test]
fn unsupported_rules_are_skipped_and_reported_without_losing_the_rest() {
    let src = r#"
        @import url("other.mapcss");
        node[a] { throwWarning: "kept"; }
        way:area-style { throwWarning: "pseudo"; }
        way[a]:sameTags { throwWarning: "same"; }
        node[a=~/(?=x)/] { throwWarning: "lookahead"; }
        node[a] { throwWarning: inside("DE"); }
        node[b] { throwWarning: "also kept"; }
    "#;
    let set = parse("t", src);
    assert_eq!(set.rule_count(), 2);
    let reasons: Vec<&str> = set.skipped.iter().map(|s| s.reason.as_str()).collect();
    assert_eq!(reasons.len(), 5, "{reasons:?}");
    assert!(reasons.iter().any(|r| r.contains("@-rules")));
    assert!(reasons.iter().any(|r| r.contains("area-style")));
    assert!(reasons.iter().any(|r| r.contains("sameTags")));
    assert!(reasons.iter().any(|r| r.contains("regular expression")));
    assert!(reasons.iter().any(|r| r.contains("inside")));
    let lines: Vec<usize> = set.skipped.iter().map(|s| s.line).collect();
    assert_eq!(lines, vec![2, 4, 5, 6, 7]);
}

#[test]
fn a_selector_list_keeps_the_selectors_it_can() {
    let set = parse("t", r#"node[a], way:open_end { throwWarning: "m"; }"#);
    assert_eq!(set.rule_count(), 1);
    assert_eq!(set.skipped.len(), 1);
}

#[test]
fn comments_and_meta_are_ignored() {
    let src = r#"
        // line comment
        meta { title: "Mine"; version: "1"; }
        /* block
           comment */
        node[url=~/https?:\/\/x/] { throwWarning: "url // not a comment"; } // trailing
    "#;
    let set = parse("t", src);
    assert_eq!(set.rule_count(), 1);
    assert!(set.skipped.is_empty(), "{:?}", set.skipped);
    let f = run(
        src,
        &one_node(&[("url", "http://x")]),
        &changed(&[1], &[], &[]),
    );
    assert_eq!(messages(&f), vec!["url // not a comment"]);
}

#[test]
fn self_tests_run_and_report_failures() {
    let src = r#"
        node[amenity=cafe][!name] {
            throwWarning: "unnamed";
            assertMatch: "node amenity=cafe";
            assertNoMatch: "node amenity=cafe name=Joe";
            assertNoMatch: "node amenity=cafe";
        }
        way:closed[building] {
            throwWarning: "b";
            assertMatch: "way building=yes closed";
            assertNoMatch: "way building=yes";
        }
    "#;
    let set = parse("t", src);
    assert_eq!(set.assert_count(), 5);
    let results = set.self_test();
    assert_eq!(results.len(), 5);
    let failed: Vec<&TestResult> = results.iter().filter(|r| !r.passed).collect();
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].description, "node amenity=cafe");
    assert!(!failed[0].expect_match);
}

/// Differences from JOSM found by running its own rule files' self-tests
/// (issue #471).
#[test]
fn josm_semantics_area_matches_open_ways_too() {
    let set = parse(
        "t",
        r#"area[landuse] { throwWarning: "a"; assertMatch: "way landuse=x"; }"#,
    );
    assert!(set.self_test().iter().all(|r| r.passed));
}

#[test]
fn josm_semantics_regex_key_with_negated_value_regex() {
    // True when no tag has a matching key and a matching value.
    let set = parse(
        "t",
        r#"
        way[/^oneway:(bicycle|bus)$/!~/^no$/] {
            throwWarning: "x";
            assertMatch: "way highway=primary";
            assertMatch: "way oneway:bus=yes";
            assertNoMatch: "way oneway:bus=no";
            assertNoMatch: "way oneway:bus=no oneway:bicycle=yes";
        }
        "#,
    );
    assert!(set.skipped.is_empty(), "{:?}", set.skipped);
    let results = set.self_test();
    assert_eq!(results.len(), 4);
    assert!(results.iter().all(|r| r.passed));
}

#[test]
fn josm_semantics_tag_regex_uniq_list_join_list() {
    let set = parse(
        "t",
        r#"
        way[join_list("", uniq_list(tag_regex("^placement:.*$")))==transition] {
            throwWarning: "x";
            assertMatch: "way placement:forward=transition placement:both_ways=transition";
            assertNoMatch: "way placement:forward=transition placement:backward=left";
            assertNoMatch: "way highway=primary";
        }
        "#,
    );
    assert!(set.skipped.is_empty(), "{:?}", set.skipped);
    assert!(set.self_test().iter().all(|r| r.passed));
}

#[test]
fn builtin_findings_and_imported_ones_share_one_report_order() {
    let src = r#"node[amenity] { throwError: "imported error"; }"#;
    let d = data(
        vec![
            node(1, 0.0, 0.0, &[("amenity", "x")]),
            node(2, 0.1, 0.0, &[]),
        ],
        vec![],
        vec![],
    );
    let sets = vec![Arc::new(parse("t", src))];
    let f = super::super::validate_with(&d, &changed(&[1, 2], &[], &[]), &sets);
    assert!(f
        .iter()
        .any(|f| f.check == super::super::Check::UntaggedNode));
    assert!(f.iter().any(|f| f.check == super::super::Check::Imported));
    // Errors sort first.
    assert_eq!(f[0].check, super::super::Check::Imported);
}

#[test]
fn imported_errors_block_only_when_asked() {
    let f = Finding {
        severity: Severity::Error,
        check: super::super::Check::Imported,
        message: String::new(),
        features: vec![(FeatureKind::Node, 1)],
        fix: None,
        origin: 0,
    };
    let builtin = Finding {
        check: super::super::Check::TagEmptyKey,
        ..f.clone()
    };
    super::super::rule_store::set_imported_errors_block(false);
    assert!(!f.blocks_upload());
    assert!(builtin.blocks_upload());
    super::super::rule_store::set_imported_errors_block(true);
    assert!(f.blocks_upload());
    super::super::rule_store::set_imported_errors_block(false);
}

/// Release-mode timing on a large synthetic extract:
/// `cargo test --release perf_ -- --ignored --nocapture`.
#[test]
#[ignore]
fn perf_only_changed_objects_are_evaluated() {
    use std::time::Instant;
    let side = 600i64; // 360k nodes, ~120k ways
    let mut nodes = Vec::new();
    let mut ways = Vec::new();
    for y in 0..side {
        for x in 0..side {
            let tags: &[(&str, &str)] = if (x + y) % 50 == 0 {
                &[("amenity", "bench")]
            } else {
                &[]
            };
            nodes.push(node(
                y * side + x + 1,
                x as f64 * 1e-4,
                y as f64 * 1e-4,
                tags,
            ));
        }
    }
    for y in 0..side {
        for x in (0..side - 3).step_by(3) {
            let a = y * side + x + 1;
            ways.push(way(
                y * side + x + 1,
                &[a, a + 1, a + 2, a + 3],
                &[
                    ("highway", "residential"),
                    ("maxspeed", "50 mph"),
                    ("name", "Foo Street"),
                ],
            ));
        }
    }
    let n_ways = ways.len();
    let d = data(nodes, ways, vec![]);
    let src = r#"
        way[highway][maxspeed!~/^\d+$/] { throwWarning: tr("speed {0}", tag("maxspeed")); fixChangeKey: "maxspeed=>maxspeed:old"; }
        way[highway][name=~/(?i)street$/] { set .named; }
        way.named > node[amenity] { throwWarning: "bench on a named street"; }
        node:connection[!highway] { throwWarning: "junction"; }
        relation[type=route] > way { throwWarning: "route way"; }
    "#;
    let sets = vec![Arc::new(parse("perf", src))];
    let ids: Vec<i64> = (0..500).map(|i| 1 + i * 7).collect();
    let ch = changed(&[], &ids, &[]);
    let t = Instant::now();
    let f = validate_sets(&d, &ch, &sets);
    let small = t.elapsed();
    let nodes_changed: Vec<i64> = (0..2000).map(|i| 1 + i * 13).collect();
    let ch2 = changed(&nodes_changed, &[], &[]);
    let t = Instant::now();
    let f2 = validate_sets(&d, &ch2, &sets);
    let with_nodes = t.elapsed();
    eprintln!(
        "{} ways in data; 500 changed ways: {} findings in {small:?}; 2000 changed nodes: {} findings in {with_nodes:?}",
        n_ways,
        f.len(),
        f2.len()
    );
    assert!(!f.is_empty());
}

// ------------------------------------------------------------------ guards
//
// Every test here is bounded by the guards themselves; a hostile input is
// parsed on a thread that is given a few seconds, so a regression fails the
// test instead of hanging it. Real rule files are checked with the bounded
// harness in `tests/rules_bounded.rs` (heap and time watchdog), never here.

use crate::style::syntax;

fn within(secs: u64, f: impl FnOnce() -> RuleSet + Send + 'static) -> RuleSet {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(Duration::from_secs(secs))
        .expect("parsing did not finish in time")
}

#[test]
fn a_stray_character_in_a_selector_is_an_error_not_an_endless_loop() {
    // This used to loop forever, adding an empty part each time round.
    let e = syntax::parse_selector("way /x").unwrap_err();
    assert!(e.message.contains("unexpected '/'"), "{}", e.message);
    assert!(syntax::parse_selector("way >").is_err());
    assert!(syntax::parse_selector("").is_err());
}

#[test]
fn an_escaped_quote_in_a_regular_expression_does_not_swallow_the_file() {
    // Modelled on a real file: `\'` in a regex, then comments and strings.
    let src = r#"
        *[a][a =~ /^x( *(ft)| +\')$/] {
          throwWarning: tr("use '' for foot and \" for inches");
          assertMatch: "node a=2 '";
        }
        /*********************
         * Unit checks *
         *********************/
        /* See https://example.org/x */
        *[b][b =~ /^y$/]!.flag, *[c] {
          throwWarning: "second";
        }
    "#
    .to_string();
    let set = within(5, move || parse("t", &src));
    assert_eq!(set.rule_count(), 2, "{:?}", set.skipped);
    assert!(set.skipped.is_empty());
}

#[test]
fn an_oversize_file_is_refused_with_a_reason() {
    let big = "a".repeat(MAX_FILE_BYTES + 1);
    let set = within(5, move || parse("t", &big));
    assert_eq!(set.rule_count(), 0);
    assert!(
        set.skipped[0].reason.contains("refused"),
        "{:?}",
        set.skipped
    );
}

#[test]
fn more_than_the_rule_limit_stops_reading_with_a_reason() {
    let src = "node[a] { throwWarning: \"m\"; }\n".repeat(MAX_RULES + 10);
    let set = within(10, move || parse("t", &src));
    assert_eq!(set.rule_count(), MAX_RULES);
    assert!(set
        .skipped
        .last()
        .unwrap()
        .reason
        .contains("stopped reading"));
}

#[test]
fn a_rule_with_too_many_selectors_or_declarations_is_skipped() {
    let selectors = vec!["node[a]"; MAX_PER_RULE + 1].join(",");
    let set = parse("t", &format!("{selectors} {{ throwWarning: \"m\"; }}"));
    assert_eq!(set.rule_count(), 0);
    assert!(set.skipped[0].reason.contains("selectors in one rule"));
    let decls = "set a;".repeat(MAX_PER_RULE + 1);
    let set = parse("t", &format!("node {{ {decls} }}"));
    assert_eq!(set.rule_count(), 0);
    assert!(set.skipped[0].reason.contains("declarations"));
}

#[test]
fn over_long_chains_and_over_deep_expressions_are_refused() {
    let chain = vec!["way"; syntax::MAX_SELECTOR_PARTS + 1].join(" > ");
    let e = syntax::parse_selector(&chain).unwrap_err();
    assert!(e.message.contains("chains more than"), "{}", e.message);

    let n = syntax::MAX_EXPR_DEPTH + 10;
    let nested = format!("{}1{}", "(".repeat(n), ")".repeat(n));
    let e = syntax::parse_expr(&nested).unwrap_err();
    assert!(e.message.contains("nested deeper"), "{}", e.message);
    let e = syntax::parse_expr(&format!("{}1", "!".repeat(n))).unwrap_err();
    assert!(e.message.contains("nested deeper"), "{}", e.message);

    let many = vec!["1"; syntax::MAX_EXPR_TOKENS].join("+");
    assert!(syntax::parse_expr(&many)
        .unwrap_err()
        .message
        .contains("tokens"));
    let long = format!("way[{}]", "a".repeat(syntax::MAX_SELECTOR_CHARS));
    assert!(syntax::parse_selector(&long)
        .unwrap_err()
        .message
        .contains("longer than"));
}

#[test]
fn a_pathological_regular_expression_is_refused_quickly() {
    let e = syntax::parse_selector("node[a =~ /(((a{100}){100}){100}){100}/]").unwrap_err();
    assert!(e.unsupported, "{}", e.message);
    // Through a rule file the rule is skipped and the next one is kept.
    let src = "node[a =~ /(((a{100}){100}){100}){100}/] { throwWarning: \"x\"; }\n\
               node[b] { throwWarning: \"y\"; }";
    let set = within(5, move || parse("t", src));
    assert_eq!(set.rule_count(), 1);
    assert!(set.skipped[0].reason.contains("regular expression"));
}

#[test]
fn string_building_is_clipped() {
    let s = clip("x".repeat(MAX_STRING * 2));
    assert_eq!(s.chars().count(), MAX_STRING);
}

#[test]
fn self_tests_stop_when_their_budget_is_spent() {
    let set = parse(
        "t",
        r#"node[a] { throwWarning: "m"; assertMatch: "node a=1"; assertNoMatch: "node b=1"; }"#,
    );
    let (results, stopped) = set.self_test_within(Duration::from_secs(5));
    assert_eq!((results.len(), stopped), (2, false));
    let (results, stopped) = set.self_test_within(Duration::ZERO);
    assert!(stopped);
    assert!(results.is_empty());
}

#[test]
fn a_rule_that_goes_over_budget_is_switched_off_with_a_message() {
    let set = parse(
        "t",
        "node[a] { throwWarning: \"one\"; }\nnode[a] { throwWarning: \"two\"; }",
    );
    set.disable(0, "too slow".into());
    assert_eq!(set.disabled(), vec![(1, "too slow".to_string())]);
    let sets = vec![Arc::new(set)];
    let f = validate_sets(&one_node(&[("a", "1")]), &changed(&[1], &[], &[]), &sets);
    assert_eq!(messages(&f), vec!["two"]);
}
