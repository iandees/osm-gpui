//! Tests for the functions and operators added for issues #468 and #469.
//! The rule snippets are written for this project.

use super::*;

fn fire(src: &str, d: &OsmData, c: &Changes) -> Vec<String> {
    let mut v: Vec<String> = run(src, d, c).into_iter().map(|f| f.message).collect();
    v.sort();
    v
}

#[test]
fn regex_key_works_with_a_negated_or_comparing_operator() {
    let src = r#"
        node[/^name/!=x] { throwWarning: "no name is x"; }
        node[/^name/=~/^q/] { throwWarning: "q"; }
        node[/^name/<5] { throwWarning: "small"; }
        node[/^name/^=ab] { throwWarning: "prefix"; }
    "#;
    let d = one_node(&[("name", "x"), ("name:en", "abc")]);
    assert_eq!(fire(src, &d, &changed(&[1], &[], &[])), vec!["prefix"]);
    let d = one_node(&[("name", "y"), ("name:de", "3")]);
    assert_eq!(
        fire(src, &d, &changed(&[1], &[], &[])),
        vec!["no name is x", "small"]
    );
}

#[test]
fn string_and_number_functions() {
    let src = r#"
        node[a] {
            throwWarning: concat(
                split(",", tag("a")), "|", get(split(",", tag("a")), 1), "|",
                URL_decode("a%20b+c%2"), "|", round(2.5), "|", round(-2.5), "|",
                siunit_length("2 km"), "|", siunit_length("6'3\""), "|",
                siunit_length("junk"), "|", println("p"));
        }
    "#;
    let d = one_node(&[("a", "x,y,z")]);
    assert_eq!(
        fire(src, &d, &changed(&[1], &[], &[])),
        vec!["x;y;z|y|a b c%2|3|-2|2000|1.905||p"]
    );
}

#[test]
fn parent_tag_reads_the_tags_of_the_matched_parent() {
    let src = r#"
        way[highway] > node[barrier] {
            throwWarning: concat(parent_tag("highway"), "/", parent_tags("surface"));
        }
    "#;
    let d = data(
        vec![
            node(1, 0.0, 0.0, &[("barrier", "gate")]),
            node(2, 0.1, 0.0, &[]),
        ],
        vec![
            way(10, &[1, 2], &[("highway", "path"), ("surface", "dirt")]),
            way(11, &[1, 2], &[("highway", "track"), ("surface", "gravel")]),
        ],
        vec![],
    );
    let m = fire(src, &d, &changed(&[1], &[], &[]));
    assert_eq!(m.len(), 1);
    assert!(
        m[0] == "path/dirt;gravel" || m[0] == "track/dirt;gravel",
        "{m:?}"
    );
    // With no parent part, `parent_tag` is empty.
    let src = r#"node[barrier] { throwWarning: concat("[", parent_tag("highway"), "]"); }"#;
    assert_eq!(fire(src, &d, &changed(&[1], &[], &[])), vec!["[]"]);
}

#[test]
fn areasize_and_waylength_measure_in_metres() {
    // A square 0.001 degrees on a side at the equator is about 111 m wide.
    let d = data(
        vec![
            node(1, 0.0, 0.0, &[]),
            node(2, 0.001, 0.0, &[]),
            node(3, 0.001, 0.001, &[]),
            node(4, 0.0, 0.001, &[]),
        ],
        vec![
            way(10, &[1, 2, 3, 4, 1], &[("building", "yes")]),
            way(11, &[1, 2], &[("highway", "path")]),
        ],
        vec![],
    );
    let src = r#"
        way[building][areasize()>12000][areasize()<13000] { throwWarning: "area ok"; }
        way[highway][waylength()>110][waylength()<113] { throwWarning: "len ok"; }
    "#;
    assert_eq!(
        fire(src, &d, &changed(&[], &[10, 11], &[])),
        vec!["area ok", "len ok"]
    );
}

// ---------------------------------------------------- set operators

/// A named square way: ids `first..first+4` for nodes, `first` for the way.
fn square(first: i64, name: &str, x: f64, y: f64, size: f64) -> (Vec<OsmNode>, OsmWay) {
    let nodes = vec![
        node(first, x, y, &[]),
        node(first + 1, x + size, y, &[]),
        node(first + 2, x + size, y + size, &[]),
        node(first + 3, x, y + size, &[]),
    ];
    let w = way(
        first,
        &[first, first + 1, first + 2, first + 3, first],
        &[("name", name)],
    );
    (nodes, w)
}

fn squares() -> OsmData {
    let mut nodes = Vec::new();
    let mut ways = Vec::new();
    for (id, name, x, y, size) in [
        (100, "big", 0.0, 0.0, 0.01),
        (200, "small", 0.002, 0.002, 0.002),
        (300, "overlap", 0.008, 0.008, 0.01),
        (400, "far", 1.0, 1.0, 0.01),
    ] {
        let (n, w) = square(id, name, x, y, size);
        nodes.extend(n);
        ways.push(w);
    }
    // A lone node inside `big`, one outside everything.
    nodes.push(node(1, 0.005, 0.005, &[("name", "pin")]));
    nodes.push(node(2, 0.5, 0.5, &[("name", "stray")]));
    data(nodes, ways, vec![])
}

fn all_changed() -> Changes {
    changed(&[1, 2], &[100, 200, 300, 400], &[])
}

/// The ids of the objects the rule fires on.
fn fired_on(src: &str) -> Vec<i64> {
    let mut v: Vec<i64> = run(src, &squares(), &all_changed())
        .iter()
        .flat_map(|f| f.features.iter().map(|x| x.1))
        .collect();
    v.sort();
    v
}

#[test]
fn within_fires_on_the_container() {
    // `a ∈ b`: the right-hand part is the subject, so it is the one that
    // has something inside it.
    assert_eq!(
        fired_on(r#"way[name=small] ∈ way { throwWarning: "x"; }"#),
        vec![100]
    );
    assert_eq!(
        fired_on(r#"way[name=small] ⊆ way { throwWarning: "x"; }"#),
        vec![100]
    );
    assert_eq!(
        fired_on(r#"node[name=pin] ∈ way { throwWarning: "x"; }"#),
        vec![100]
    );
    assert_eq!(
        fired_on(r#"node[name=stray] ∈ way { throwWarning: "x"; }"#),
        Vec::<i64>::new()
    );
}

#[test]
fn contains_fires_on_the_contained() {
    assert_eq!(
        fired_on(r#"way[name=big] ⊇ way { throwWarning: "x"; }"#),
        vec![200]
    );
    assert_eq!(
        fired_on(r#"way[name=big] ⊇ node { throwWarning: "x"; }"#),
        vec![1]
    );
}

#[test]
fn intersects_needs_an_overlap_not_a_touch_or_a_gap() {
    // `big` and `overlap` cross; `small` is wholly inside `big` (so they
    // overlap too); `far` meets nothing.
    assert_eq!(
        fired_on(r#"way ⧉ way { throwWarning: "x"; }"#),
        vec![100, 200, 300]
    );
}

#[test]
fn a_shared_edge_is_not_an_overlap() {
    let (mut nodes, a) = square(100, "a", 0.0, 0.0, 0.01);
    let (n2, b) = square(200, "b", 0.01, 0.0, 0.01);
    nodes.extend(n2);
    let d = data(nodes, vec![a, b], vec![]);
    let f = run(
        r#"way ⧉ way { throwWarning: "x"; }"#,
        &d,
        &changed(&[], &[100, 200], &[]),
    );
    assert!(f.is_empty(), "{f:?}");
}

#[test]
fn not_within_looks_only_at_nearby_objects() {
    // `overlap` is near `big` but not inside it; `far` is not near it.
    assert_eq!(
        fired_on(r#"way[name=overlap] ⊈ way[name=big] { throwWarning: "x"; }"#),
        vec![100]
    );
    assert_eq!(
        fired_on(r#"way[name=far] ⊈ way[name=big] { throwWarning: "x"; }"#),
        Vec::<i64>::new()
    );
}

#[test]
fn a_multipolygon_hole_is_not_inside() {
    let (mut nodes, outer) = square(100, "outer", 0.0, 0.0, 0.01);
    let (n2, hole) = square(200, "hole", 0.003, 0.003, 0.004);
    let (n3, pin_area) = square(300, "pin", 0.004, 0.004, 0.001);
    let (n4, solid) = square(400, "solid", 0.0005, 0.0005, 0.001);
    nodes.extend(n2);
    nodes.extend(n3);
    nodes.extend(n4);
    let rel = relation(
        1,
        &[
            (MemberType::Way, 100, "outer"),
            (MemberType::Way, 200, "inner"),
        ],
        &[("type", "multipolygon"), ("name", "donut")],
    );
    let d = data(nodes, vec![outer, hole, pin_area, solid], vec![rel]);
    let c = changed(&[], &[], &[1]);
    // Inside the hole: not within the relation. In the ring: within.
    let f = run(
        r#"way[name=pin] ∈ relation { throwWarning: "hole"; }"#,
        &d,
        &c,
    );
    assert!(f.is_empty(), "{f:?}");
    let f = run(
        r#"way[name=solid] ∈ relation { throwWarning: "ring"; }"#,
        &d,
        &c,
    );
    assert_eq!(f.len(), 1, "{f:?}");
}

#[test]
fn set_operators_do_not_run_away_on_many_candidates() {
    // Many squares stacked on one spot: still answers, within the cap.
    let mut nodes = Vec::new();
    let mut ways = Vec::new();
    for i in 0..3000 {
        let (n, w) = square(
            10 + i * 10,
            "s",
            i as f64 * 0.000001,
            i as f64 * 0.0000007,
            0.001,
        );
        nodes.extend(n);
        ways.push(w);
    }
    let d = data(nodes, ways, vec![]);
    let t = Instant::now();
    let f = run(
        r#"way ⧉ way { throwWarning: "x"; }"#,
        &d,
        &changed(&[], &[10], &[]),
    );
    assert!(t.elapsed() < Duration::from_secs(5));
    assert!(!f.is_empty());
}

#[test]
fn inside_outside_and_at_stay_unsupported() {
    let set = parse(
        "t",
        r#"node[a] { throwWarning: inside("DE"); }
           node[b] { throwWarning: outside("DE"); }
           node[c] { throwWarning: at("DE"); }"#,
    );
    assert_eq!(set.rule_count(), 0);
    assert_eq!(set.skipped.len(), 3);
}
