//! User-supplied validator rules in the MapCSS dialect JOSM uses for its
//! validator (`*.mapcss` files with `throwError` / `throwWarning` rules).
//!
//! The syntax and meaning follow the public MapCSS documentation on the JOSM
//! wiki. No rule files ship with this program: they are loaded from disk or
//! fetched on request (see [`super::rule_store`]).
//!
//! Selectors, tag tests and expressions are parsed by [`crate::style::syntax`], shared with the
//! drawing stylesheet ([`crate::style::mapcss`]); this module evaluates the full tree (classes,
//! parent/child links, `eval`) and parses the alert declarations.
//!
//! # Supported
//!
//! - Subjects `node`, `way`, `relation`, `area` (closed ways and
//!   multipolygon/boundary relations) and `*`; selector lists with `,`.
//! - Tag tests `[k]`, `[!k]`, `[k=v]`, `[k!=v]`, `[k=~/re/]`, `[k!~/re/]`,
//!   `[k^=v]`, `[k$=v]`, `[k*=v]`, `[k~=v]` (value in a `;` list),
//!   `[k<n]` `[k>n]` `[k<=n]` `[k>=n]`, `[?k]`, `[?!k]`, a regular
//!   expression as the key (`[/re/]`), and `[eval("...")]` / `[(...)]`.
//! - Pseudo-classes `:closed`, `:closed2`, `:new`, `:modified`, `:tagged`,
//!   `:connection`, `:unconnected`, `:righthandtraffic`, `:clockwise`,
//!   `:anticlockwise`, `:in-downloaded-area`, `:completely_downloaded`
//!   (all of them negatable as `:!name`), and classes `.name` / `!.name`.
//! - Child `>`, parent `<` and descendant (space) selectors, with link
//!   tests `>[role=outer]` and `>[index=1]`. As in JOSM, the right-hand
//!   side is the subject.
//! - Declarations `set .class`, `set key`, `set key=value`, `throwError`,
//!   `throwWarning`, `throwOther`, `group`, `fixAdd`, `fixRemove`,
//!   `fixChangeKey`, `suggestAlternative`, `assertMatch`, `assertNoMatch`.
//!   Drawing properties are ignored.
//! - Expressions (also in `tr(..)`, `eval(..)` and the declaration values)
//!   with `+ - * / = != < > <= >= && || ! ?:` and the functions listed in
//!   [`FUNCTIONS`].
//!
//! # Not supported (the rule is skipped and reported)
//!
//! `@import`, `@media`, pseudo-classes such as `:areaStyle`, `:sameTags`,
//! `:open_end` and `:unclosed_multipolygon`, functions that need boundary data
//! or preferences (`inside`, `outside`, `at`, `JOSM_pref`, ...: there is no
//! redistributable country-boundary data to resolve them against), and
//! regular expressions the Rust engine cannot compile (look-around,
//! back-references).
//!
//! The geometry operators `⧉` (overlaps: boundaries cross or one lies inside
//! the other; touching does not count), `∈` / `⊆` (the left object lies
//! within the right), `⊇` (the right lies within the left), `⊈` and `⊉` are
//! supported between nodes, ways and multipolygon relations. As with `>`, the
//! right-hand part is the subject. At most 2000 objects whose box overlaps the
//! subject are looked at; `⊈` and `⊉` only consider those nearby objects.
//!
//! Because of that, two self-tests in JOSM's own files fail on purpose
//! (issue #471): `combinations.mapcss` `way cycleway:buffer=no` needs a
//! look-ahead regex (`/^cycleway(?!:right|...):/`), and `unnecessary.mapcss`
//! `way name=kiosk building=yes shop=kiosk` needs `outside("NL")`. In both
//! the selector is left out, so the rule cannot fire.
//!
//! A skipped rule never fails the file: the rest keeps working and
//! [`RuleSet::skipped`] says what was left out and why.

use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use regex::Regex;

use super::{Changes, Feature, Finding, Fix, FixOp, Severity};
use crate::ids::{NodeId, RelationId, WayId};
use crate::osm::{MemberType, OsmData, OsmMember, OsmNode, OsmRelation, OsmWay};
use crate::selection::FeatureKind;
pub use crate::style::syntax::FUNCTIONS;
use crate::style::syntax::MAX_EXPR_DEPTH;
use crate::style::syntax::{
    compile_regex, find_top, op_matches, parse_expr, parse_selector, read_quoted, tag_test,
    truthy_text, BinOp, Expr, KeyMatch, LinkKind, Op, Pseudo, Selector, Simple, SubjectKind, Test,
};
use crate::tags::Tags;

mod spatial;
use spatial::{BBox, Shape};

type Obj = (FeatureKind, i64);

/// A selector match: the `{N.key}` placeholders and the parent object.
type Matched = (Vec<(String, String, String)>, Option<Obj>);

// Limits, so that no rule file (however odd) can use unbounded time or
// memory. The syntax limits (selector length and parts, expression tokens
// and depth, regular-expression size) are in [`crate::style::syntax`].

/// Rule files over this many bytes are refused.
pub const MAX_FILE_BYTES: usize = 4 << 20;
/// Rules read from one file; the rest of the file is left out.
pub const MAX_RULES: usize = 5000;
/// Skipped rules listed for one file; reading stops past this many.
pub const MAX_SKIPPED: usize = 1000;
/// Selectors in one rule's list, and statements in one rule's block.
pub const MAX_PER_RULE: usize = 512;
/// Longest string an expression builds (characters).
pub const MAX_STRING: usize = 64 * 1024;
/// How long [`RuleSet::self_test`] may run.
pub const SELF_TEST_BUDGET: Duration = Duration::from_secs(2);
/// How long one rule file may spend on one object, and on one validation
/// run. A rule that goes over is disabled (see [`RuleSet::disabled`]).
pub const OBJECT_BUDGET: Duration = Duration::from_millis(250);
pub const RUN_BUDGET: Duration = Duration::from_secs(5);
/// Most objects one `⧉` / `∈` / `⊆` / `⊇` part looks at around a subject.
const MAX_SPATIAL_CANDIDATES: usize = 2000;

/// A rule or selector that was left out and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    /// 1-based line of the rule in the file.
    pub line: usize,
    pub reason: String,
    /// The start of the rule's selector, for the user to find it.
    pub snippet: String,
}

/// Outcome of one `assertMatch` / `assertNoMatch`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestResult {
    pub line: usize,
    pub expect_match: bool,
    pub description: String,
    pub passed: bool,
}

/// A parsed rule file.
#[derive(Debug)]
pub struct RuleSet {
    pub name: String,
    rules: Vec<Rule>,
    /// Rules (or selectors of a list) that were left out.
    pub skipped: Vec<Skipped>,
    asserts: Vec<Assert>,
    /// Indices into `rules` of those whose subject can be a node, way or
    /// relation.
    by_kind: [Vec<usize>; 3],
    /// Rules switched off because they went over a time budget:
    /// `(rule index, line, reason)`. Kept across validation runs.
    slow: Mutex<Vec<(usize, usize, String)>>,
    any_slow: AtomicBool,
}

impl RuleSet {
    /// Rules that were kept.
    pub fn rule_count(&self) -> usize {
        self.rules.len()
    }

    /// How many rules raise an error, warning or note (the others only
    /// set classes).
    pub fn alert_rule_count(&self) -> usize {
        self.rules.iter().filter(|r| !r.throws.is_empty()).count()
    }

    /// Number of `assertMatch` / `assertNoMatch` in the file.
    pub fn assert_count(&self) -> usize {
        self.asserts.len()
    }

    /// Run the `assertMatch` / `assertNoMatch` self-tests.
    ///
    /// The test object is described as in JOSM: `way highway=primary`, tags
    /// as `key=value` words (values with spaces in quotes), and `closed` to
    /// make a way a ring. A test that cannot be built is left out.
    pub fn self_test(&self) -> Vec<TestResult> {
        self.self_test_within(SELF_TEST_BUDGET).0
    }

    /// Switch rule `ri` off (once) with a reason, for the rest of the
    /// session.
    fn disable(&self, ri: usize, why: String) {
        let mut slow = self.slow.lock().unwrap_or_else(|e| e.into_inner());
        if !slow.iter().any(|(r, _, _)| *r == ri) {
            let line = self.rules.get(ri).map_or(0, |r| r.line);
            eprintln!("validator rules: {}: line {line}: {why}", self.name);
            slow.push((ri, line, why));
            self.any_slow.store(true, Ordering::Relaxed);
        }
    }

    /// Rules switched off for going over a time budget, as `(line, why)`.
    pub fn disabled(&self) -> Vec<(usize, String)> {
        let slow = self.slow.lock().unwrap_or_else(|e| e.into_inner());
        slow.iter()
            .map(|(_, line, why)| (*line, why.clone()))
            .collect()
    }

    /// [`RuleSet::self_test`] with a time budget; the flag says the budget
    /// ran out and the remaining tests were not run.
    pub fn self_test_within(&self, budget: Duration) -> (Vec<TestResult>, bool) {
        let start = Instant::now();
        let mut out = Vec::new();
        for a in &self.asserts {
            if start.elapsed() >= budget {
                return (out, true);
            }
            // A rule about `area` is tested on a ring (`closed` asks for
            // one in any test).
            let ring = self.rules[a.rule]
                .selectors
                .iter()
                .any(|s| s.parts[s.parts.len() - 1].kind == SubjectKind::Area);
            let Some((data, obj)) = build_test_object(&a.description, ring) else {
                continue;
            };
            let changes = Changes::default();
            let shared = Shared::new(&data, &changes);
            let env = Env::new(&shared, self);
            env.ensure(obj);
            let fired = env
                .states
                .borrow()
                .get(&obj)
                .is_some_and(|s| s.fired.contains(&a.rule));
            out.push(TestResult {
                line: a.line,
                expect_match: a.expect_match,
                description: a.description.clone(),
                passed: fired == a.expect_match,
            });
        }
        (out, false)
    }
}

// ---------------------------------------------------------------- model

#[derive(Debug)]
struct Assert {
    rule: usize,
    line: usize,
    expect_match: bool,
    description: String,
}

#[derive(Debug)]
struct Rule {
    /// 1-based line in the file.
    line: usize,
    selectors: Vec<Selector>,
    sets: Vec<SetAction>,
    throws: Vec<(Severity, Expr)>,
    group: Option<Expr>,
    fixes: Vec<FixDecl>,
    suggest: Vec<Expr>,
}

#[derive(Debug)]
enum SetAction {
    Class(String),
    Tag(String, Expr),
}

#[derive(Debug)]
enum FixDecl {
    Add(Expr),
    Remove(Expr),
    ChangeKey(Expr),
}

// ------------------------------------------------------------ expressions

#[derive(Debug, Clone, PartialEq)]
enum Val {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
}

impl Val {
    fn truthy(&self) -> bool {
        match self {
            Val::Null => false,
            Val::Bool(b) => *b,
            Val::Num(n) => *n != 0.0,
            Val::Str(s) => truthy_text(s),
        }
    }

    fn num(&self) -> Option<f64> {
        match self {
            Val::Num(n) => Some(*n),
            Val::Str(s) => s.trim().parse().ok(),
            Val::Bool(b) => Some(*b as u8 as f64),
            Val::Null => None,
        }
    }

    fn text(&self) -> String {
        match self {
            Val::Null => String::new(),
            Val::Bool(b) => b.to_string(),
            Val::Num(n) if n.fract() == 0.0 && n.abs() < 1e15 => format!("{}", *n as i64),
            Val::Num(n) => n.to_string(),
            Val::Str(s) => s.clone(),
        }
    }
}

thread_local! {
    static REGEX_CACHE: RefCell<HashMap<String, Option<Regex>>> = RefCell::new(HashMap::new());
}

fn cached_regex(re: &str, flags: &str) -> Option<Regex> {
    let key = format!("{flags}/{re}");
    REGEX_CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        // Patterns built at run time (from tag values) must not pile up.
        if cache.len() >= 1024 {
            cache.clear();
        }
        cache
            .entry(key)
            .or_insert_with(|| compile_regex(re, flags).ok())
            .clone()
    })
}

// ---------------------------------------------------------------- parsing

/// Blank out `/* */` and `//` comments, keeping newlines so offsets still
/// map to lines. Quoted text and the inside of `[...]` are left alone.
fn strip_comments(src: &str) -> Vec<char> {
    let chars: Vec<char> = src.chars().collect();
    let mut out = chars.clone();
    let mut i = 0;
    let mut quote: Option<char> = None;
    let mut depth = 0i32;
    while i < chars.len() {
        let c = chars[i];
        if let Some(q) = quote {
            if c == '\\' {
                i += 2;
                continue;
            }
            if c == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match c {
            // An escaped character (`\'` in a regular expression) opens
            // nothing.
            '\\' => {
                i += 2;
                continue;
            }
            '"' | '\'' => quote = Some(c),
            '[' => depth += 1,
            ']' => depth = (depth - 1).max(0),
            '/' if depth == 0 && chars.get(i + 1) == Some(&'*') => {
                let mut j = i + 2;
                while j < chars.len() && !(chars[j] == '*' && chars.get(j + 1) == Some(&'/')) {
                    j += 1;
                }
                let end = (j + 2).min(chars.len());
                for c in &mut out[i..end] {
                    if *c != '\n' {
                        *c = ' ';
                    }
                }
                i = end;
                continue;
            }
            '/' if depth == 0 && chars.get(i + 1) == Some(&'/') => {
                let mut j = i;
                while j < chars.len() && chars[j] != '\n' {
                    out[j] = ' ';
                    j += 1;
                }
                i = j;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// Index of the `}` closing a block whose `{` is just before `from`.
fn find_block_end(chars: &[char], from: usize) -> usize {
    let mut i = from;
    let mut depth = 1;
    let mut quote: Option<char> = None;
    while i < chars.len() {
        let c = chars[i];
        if let Some(q) = quote {
            if c == '\\' {
                i += 2;
                continue;
            }
            if c == q {
                quote = None;
            }
        } else if c == '"' || c == '\'' {
            quote = Some(c);
        } else if c == '{' {
            depth += 1;
        } else if c == '}' {
            depth -= 1;
            if depth == 0 {
                return i;
            }
        }
        i += 1;
    }
    chars.len()
}

fn line_of(chars: &[char], pos: usize) -> usize {
    1 + chars[..pos.min(chars.len())]
        .iter()
        .filter(|c| **c == '\n')
        .count()
}

fn snippet(text: &str) -> String {
    let one: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    one.chars().take(80).collect()
}

/// Parse a rule file. Never fails: what cannot be used is listed in
/// [`RuleSet::skipped`].
pub fn parse(name: &str, src: &str) -> RuleSet {
    let mut set = RuleSet {
        name: name.to_string(),
        rules: Vec::new(),
        skipped: Vec::new(),
        asserts: Vec::new(),
        by_kind: Default::default(),
        slow: Mutex::new(Vec::new()),
        any_slow: AtomicBool::new(false),
    };
    if src.len() > MAX_FILE_BYTES {
        set.skipped.push(Skipped {
            line: 1,
            reason: format!(
                "the file is {} KB; rule files over {} KB are refused",
                src.len() >> 10,
                MAX_FILE_BYTES >> 10
            ),
            snippet: String::new(),
        });
        return set;
    }
    let chars = strip_comments(src);
    let mut i = 0;
    while i < chars.len() {
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        if set.rules.len() >= MAX_RULES || set.skipped.len() >= MAX_SKIPPED {
            set.skipped.push(Skipped {
                line: line_of(&chars, i),
                reason: format!(
                    "stopped reading here: more than {MAX_RULES} rules or {MAX_SKIPPED} skipped rules"
                ),
                snippet: String::new(),
            });
            break;
        }
        let line = line_of(&chars, i);
        if chars[i] == '@' {
            let end = find_top(&chars, i, &[';', '{']);
            let head: String = chars[i..end.min(chars.len())].iter().collect();
            let mut next = end + 1;
            if chars.get(end) == Some(&'{') {
                next = find_block_end(&chars, end + 1) + 1;
            }
            set.skipped.push(Skipped {
                line,
                reason: "@-rules (@import, @media, ...) are not supported".into(),
                snippet: snippet(&head),
            });
            i = next;
            continue;
        }
        let brace = find_top(&chars, i, &['{']);
        if brace >= chars.len() {
            break;
        }
        let prelude: String = chars[i..brace].iter().collect();
        let end = find_block_end(&chars, brace + 1);
        let block: String = chars[brace + 1..end.min(chars.len())].iter().collect();
        // Always moves forward: the block ends at or after its `{`.
        i = end.max(brace) + 1;
        match parse_rule(&prelude, &block, line, &mut set) {
            Ok(()) => {}
            Err(reason) => set.skipped.push(Skipped {
                line,
                reason,
                snippet: snippet(&prelude),
            }),
        }
    }
    for (ri, rule) in set.rules.iter().enumerate() {
        for sel in &rule.selectors {
            let subject = &sel.parts[sel.parts.len() - 1];
            let kinds: &[usize] = match subject.kind {
                SubjectKind::Node => &[0],
                SubjectKind::Way => &[1],
                SubjectKind::Relation => &[2],
                SubjectKind::Area => &[1, 2],
                SubjectKind::Any | SubjectKind::Canvas => &[0, 1, 2],
            };
            for &k in kinds {
                if !set.by_kind[k].contains(&ri) {
                    set.by_kind[k].push(ri);
                }
            }
        }
    }
    set
}

fn parse_rule(prelude: &str, block: &str, line: usize, set: &mut RuleSet) -> Result<(), String> {
    let pre: Vec<char> = prelude.chars().collect();
    let mut selectors = Vec::new();
    let mut errors = Vec::new();
    let mut ignored = false;
    let mut start = 0;
    loop {
        if selectors.len() + errors.len() >= MAX_PER_RULE {
            return Err(format!("more than {MAX_PER_RULE} selectors in one rule"));
        }
        let end = find_top(&pre, start, &[',']);
        let text: String = pre[start..end].iter().collect();
        match parse_selector(&text) {
            // `canvas` is a drawing subject.
            Ok(Some(sel)) if sel.parts.iter().any(|p| p.kind == SubjectKind::Canvas) => {
                ignored = true
            }
            Ok(Some(sel)) => selectors.push(sel),
            Ok(None) => ignored = true,
            Err(e) => errors.push((text, e.message)),
        }
        if end >= pre.len() {
            break;
        }
        start = end + 1;
    }
    if selectors.is_empty() {
        if ignored && errors.is_empty() {
            return Ok(());
        }
        return Err(errors
            .into_iter()
            .next()
            .map(|(_, e)| e)
            .unwrap_or_else(|| "empty selector".into()));
    }
    for (text, reason) in errors {
        set.skipped.push(Skipped {
            line,
            reason: format!("selector left out: {reason}"),
            snippet: snippet(&text),
        });
    }
    let rule = parse_declarations(block, selectors, line)?;
    let index = set.rules.len();
    // The tests this rule carries.
    for (expect_match, text) in collect_asserts(block) {
        set.asserts.push(Assert {
            rule: index,
            line,
            expect_match,
            description: text,
        });
    }
    set.rules.push(rule);
    Ok(())
}

fn collect_asserts(block: &str) -> Vec<(bool, String)> {
    let chars: Vec<char> = block.chars().collect();
    let mut out = Vec::new();
    for stmt in split_statements(&chars) {
        if let Some((prop, value)) = split_prop(&stmt) {
            if prop == "assertMatch" || prop == "assertNoMatch" {
                if let Ok(Expr::Str(s)) = parse_expr(&value) {
                    out.push((prop == "assertMatch", s));
                }
            }
        }
    }
    out
}

fn split_statements(chars: &[char]) -> Vec<String> {
    let mut out = Vec::new();
    let mut start = 0;
    loop {
        let end = find_top(chars, start, &[';']);
        let s: String = chars[start..end].iter().collect();
        if !s.trim().is_empty() {
            out.push(s.trim().to_string());
        }
        if end >= chars.len() {
            return out;
        }
        start = end + 1;
    }
}

/// `prop: value` split at the first top-level colon.
fn split_prop(stmt: &str) -> Option<(String, String)> {
    let chars: Vec<char> = stmt.chars().collect();
    let colon = find_top(&chars, 0, &[':']);
    if colon >= chars.len() {
        return None;
    }
    let prop: String = chars[..colon].iter().collect();
    let value: String = chars[colon + 1..].iter().collect();
    Some((prop.trim().to_string(), value.trim().to_string()))
}

fn parse_declarations(block: &str, selectors: Vec<Selector>, line: usize) -> Result<Rule, String> {
    let chars: Vec<char> = block.chars().collect();
    let statements = split_statements(&chars);
    if statements.len() > MAX_PER_RULE {
        return Err(format!(
            "the rule has more than {MAX_PER_RULE} declarations"
        ));
    }
    let mut rule = Rule {
        line,
        selectors,
        sets: Vec::new(),
        throws: Vec::new(),
        group: None,
        fixes: Vec::new(),
        suggest: Vec::new(),
    };
    for stmt in statements {
        if let Some(rest) = stmt
            .strip_prefix("set ")
            .or_else(|| stmt.strip_prefix("set\t"))
        {
            let rch: Vec<char> = rest.chars().collect();
            let mut start = 0;
            loop {
                let end = find_top(&rch, start, &[',']);
                let item: String = rch[start..end].iter().collect();
                let item = item.trim();
                if let Some(class) = item.strip_prefix('.') {
                    rule.sets.push(SetAction::Class(class.trim().to_string()));
                } else if let Some((k, v)) = item.split_once('=') {
                    let k = k.trim().trim_matches('"').to_string();
                    rule.sets
                        .push(SetAction::Tag(k, value_or_literal(v.trim())?));
                } else if !item.is_empty() {
                    // `set name` is a class too, as `set .name`.
                    rule.sets
                        .push(SetAction::Class(item.trim_matches('"').to_string()));
                }
                if end >= rch.len() {
                    break;
                }
                start = end + 1;
            }
            continue;
        }
        let Some((prop, value)) = split_prop(&stmt) else {
            continue; // `unset ...` and the like: nothing to do for validation
        };
        match prop.as_str() {
            "throwError" => rule.throws.push((Severity::Error, parse_expr(&value)?)),
            "throwWarning" | "throwOther" => {
                rule.throws.push((Severity::Warning, parse_expr(&value)?))
            }
            "group" => rule.group = Some(value_or_literal(&value)?),
            "fixAdd" => rule.fixes.push(FixDecl::Add(value_or_literal(&value)?)),
            "fixRemove" => rule.fixes.push(FixDecl::Remove(value_or_literal(&value)?)),
            "fixChangeKey" => rule
                .fixes
                .push(FixDecl::ChangeKey(value_or_literal(&value)?)),
            "suggestAlternative" => rule.suggest.push(value_or_literal(&value)?),
            "assertMatch" | "assertNoMatch" => {}
            // Drawing properties and `-osmose...`-style extras.
            _ => {}
        }
    }
    Ok(rule)
}

/// A declaration value: an expression, or (for `fixAdd: key=value` written
/// without quotes) the text itself.
fn value_or_literal(value: &str) -> Result<Expr, String> {
    let v = value.trim();
    match parse_expr(v) {
        Ok(e) if !matches!(e, Expr::Bin(BinOp::Eq, ..)) => Ok(e),
        Ok(_) => Ok(Expr::Str(v.to_string())),
        Err(e) => {
            if v.contains('(') {
                Err(e.into())
            } else {
                Ok(Expr::Str(v.to_string()))
            }
        }
    }
}

// ------------------------------------------------------------- evaluation

#[derive(Default)]
struct State {
    classes: HashSet<String>,
    /// Tags with the rule file's `set key=value` applied; `None` when none.
    overrides: Option<Tags>,
    alerts: Vec<Alert>,
    fired: HashSet<usize>,
}

#[derive(Debug, Clone)]
struct Alert {
    /// Index of the rule in its file.
    rule: usize,
    severity: Severity,
    message: String,
    fix: Option<Fix>,
}

/// What every rule file of one validation run shares.
struct Shared<'a> {
    data: &'a OsmData,
    changes: &'a Changes,
    rel_idx: HashMap<RelationId, usize>,
    index: OnceCell<Index>,
    way_boxes: OnceCell<Vec<(WayId, BBox)>>,
}

struct Index {
    node_ways: HashMap<NodeId, Vec<WayId>>,
    /// Relations (indices into `data.relations`) containing an object.
    in_relations: HashMap<Obj, Vec<usize>>,
}

impl<'a> Shared<'a> {
    fn new(data: &'a OsmData, changes: &'a Changes) -> Self {
        Shared {
            data,
            changes,
            rel_idx: data
                .relations
                .iter()
                .enumerate()
                .map(|(i, r)| (r.id, i))
                .collect(),
            index: OnceCell::new(),
            way_boxes: OnceCell::new(),
        }
    }

    fn index(&self) -> &Index {
        self.index.get_or_init(|| {
            let mut node_ways: HashMap<NodeId, Vec<WayId>> = HashMap::new();
            for way in self.data.ways.values() {
                for n in &way.nodes {
                    let v = node_ways.entry(*n).or_default();
                    if v.last() != Some(&way.id) {
                        v.push(way.id);
                    }
                }
            }
            let mut in_relations: HashMap<Obj, Vec<usize>> = HashMap::new();
            for (i, r) in self.data.relations.iter().enumerate() {
                for m in &r.members {
                    let v = in_relations.entry(member_obj(m)).or_default();
                    if v.last() != Some(&i) {
                        v.push(i);
                    }
                }
            }
            Index {
                node_ways,
                in_relations,
            }
        })
    }

    /// The box of every way whose nodes are all loaded.
    fn way_boxes(&self) -> &[(WayId, BBox)] {
        self.way_boxes.get_or_init(|| {
            self.data
                .ways
                .values()
                .filter_map(|w| {
                    let b = spatial::way_shape(w, self.data)?.bbox()?;
                    Some((w.id, b))
                })
                .collect()
        })
    }

    fn tags(&self, obj: Obj) -> Option<&Tags> {
        match obj.0 {
            FeatureKind::Node => self.data.nodes.get(&NodeId(obj.1)).map(|n| &n.tags),
            FeatureKind::Way => self.data.ways.get(&WayId(obj.1)).map(|w| &w.tags),
            FeatureKind::Relation => self
                .rel_idx
                .get(&RelationId(obj.1))
                .map(|&i| &self.data.relations[i].tags),
        }
    }

    fn way(&self, id: i64) -> Option<&OsmWay> {
        self.data.ways.get(&WayId(id))
    }

    fn relation(&self, id: i64) -> Option<&OsmRelation> {
        self.rel_idx
            .get(&RelationId(id))
            .map(|&i| &self.data.relations[i])
    }

    fn exists(&self, obj: Obj) -> bool {
        self.tags(obj).is_some()
    }
}

fn member_obj(m: &OsmMember) -> Obj {
    (
        match m.member_type {
            MemberType::Node => FeatureKind::Node,
            MemberType::Way => FeatureKind::Way,
            MemberType::Relation => FeatureKind::Relation,
        },
        m.reference,
    )
}

struct Env<'a> {
    shared: &'a Shared<'a>,
    set: &'a RuleSet,
    states: RefCell<HashMap<Obj, State>>,
    shapes: RefCell<HashMap<Obj, Option<Rc<Shape>>>>,
}

/// What an expression sees: the object and its tags.
struct Cx<'e> {
    tags: &'e Tags,
    obj: Obj,
    /// The object matched by the selector's parent part (`parent_tag`).
    parent: Option<Obj>,
    /// `{0.key}` style values from the selector's tests.
    placeholders: &'e [(String, String, String)],
}

impl<'a> Env<'a> {
    fn new(shared: &'a Shared<'a>, set: &'a RuleSet) -> Self {
        Env {
            shared,
            set,
            states: RefCell::new(HashMap::new()),
            shapes: RefCell::new(HashMap::new()),
        }
    }

    fn effective_tags(&self, obj: Obj) -> Tags {
        if let Some(Some(t)) = self.states.borrow().get(&obj).map(|s| s.overrides.clone()) {
            return t;
        }
        self.shared.tags(obj).cloned().unwrap_or_default()
    }

    fn has_class(&self, obj: Obj, class: &str) -> bool {
        self.ensure(obj);
        self.states
            .borrow()
            .get(&obj)
            .is_some_and(|s| s.classes.contains(class))
    }

    /// Run every rule on `obj` once (a request met while it runs sees what
    /// has been set so far).
    fn ensure(&self, obj: Obj) {
        if self.states.borrow().contains_key(&obj) || !self.shared.exists(obj) {
            return;
        }
        self.states.borrow_mut().insert(obj, State::default());
        let kind_ix = match obj.0 {
            FeatureKind::Node => 0,
            FeatureKind::Way => 1,
            FeatureKind::Relation => 2,
        };
        let started = Instant::now();
        let slow: Vec<usize> = if self.set.any_slow.load(Ordering::Relaxed) {
            let slow = self.set.slow.lock().unwrap_or_else(|e| e.into_inner());
            slow.iter().map(|(ri, _, _)| *ri).collect()
        } else {
            Vec::new()
        };
        for (n, &ri) in self.set.by_kind[kind_ix].iter().enumerate() {
            // The clock is read every few rules, not every rule.
            if n % 16 == 15 && started.elapsed() > OBJECT_BUDGET {
                self.set.disable(
                    ri,
                    format!(
                        "took over {} ms on one object, so the rule is switched off",
                        OBJECT_BUDGET.as_millis()
                    ),
                );
                return;
            }
            if slow.contains(&ri) {
                continue;
            }
            let rule = &self.set.rules[ri];
            let tags = self.effective_tags(obj);
            let mut hit = None;
            for sel in &rule.selectors {
                if let Some(m) = self.selector_matches(sel, obj, &tags) {
                    hit = Some(m);
                    break;
                }
            }
            let Some((ph, parent)) = hit else { continue };
            let mut states = self.states.borrow_mut();
            let st = states.get_mut(&obj).expect("state inserted above");
            st.fired.insert(ri);
            drop(states);
            let mut cur = tags;
            for action in &rule.sets {
                match action {
                    SetAction::Class(c) => {
                        self.states
                            .borrow_mut()
                            .get_mut(&obj)
                            .expect("state")
                            .classes
                            .insert(c.clone());
                    }
                    SetAction::Tag(k, e) => {
                        let v = eval(
                            e,
                            &Cx {
                                tags: &cur,
                                obj,
                                parent,
                                placeholders: &ph,
                            },
                            self,
                        )
                        .text();
                        cur.insert(k.clone(), v);
                        self.states
                            .borrow_mut()
                            .get_mut(&obj)
                            .expect("state")
                            .overrides = Some(cur.clone());
                    }
                }
            }
            if rule.throws.is_empty() {
                continue;
            }
            let cx = Cx {
                tags: &cur,
                obj,
                parent,
                placeholders: &ph,
            };
            let group = rule.group.as_ref().map(|g| eval(g, &cx, self).text());
            let fix = self.build_fix(rule, &cx);
            let suggestion: Vec<String> = rule
                .suggest
                .iter()
                .map(|s| eval(s, &cx, self).text())
                .filter(|s| !s.is_empty())
                .collect();
            for (severity, expr) in &rule.throws {
                let mut message = eval(expr, &cx, self).text();
                if message.is_empty() {
                    message = group.clone().unwrap_or_default();
                }
                if !suggestion.is_empty() {
                    message = format!("{message} ({})", suggestion.join(", "));
                }
                let alert = Alert {
                    rule: ri,
                    severity: *severity,
                    message,
                    fix: fix.clone(),
                };
                let mut states = self.states.borrow_mut();
                let st = states.get_mut(&obj).expect("state");
                if !st
                    .alerts
                    .iter()
                    .any(|a| a.rule == ri && a.message == alert.message)
                {
                    st.alerts.push(alert);
                }
            }
        }
    }

    fn build_fix(&self, rule: &Rule, cx: &Cx) -> Option<Fix> {
        let (kind, id) = cx.obj;
        let mut ops: Vec<FixOp> = Vec::new();
        let mut working = cx.tags.clone();
        for decl in &rule.fixes {
            match decl {
                FixDecl::Add(e) => {
                    let text = eval(e, cx, self).text();
                    if let Some((k, v)) = text.split_once('=') {
                        let (k, v) = (k.trim(), v.trim());
                        if !k.is_empty() && working.get(k) != Some(v) {
                            working.insert(k, v);
                            ops.push(FixOp::SetTag {
                                kind,
                                id,
                                key: k.to_string(),
                                value: v.to_string(),
                            });
                        }
                    }
                }
                FixDecl::Remove(e) => {
                    for k in eval(e, cx, self).text().split(';') {
                        let k = k.trim();
                        if working.contains_key(k) {
                            working.remove(k);
                            ops.push(FixOp::RemoveTag {
                                kind,
                                id,
                                key: k.to_string(),
                            });
                        }
                    }
                }
                FixDecl::ChangeKey(e) => {
                    let text = eval(e, cx, self).text();
                    if let Some((old, new)) = text.split_once("=>") {
                        let (old, new) = (old.trim(), new.trim());
                        if let Some(value) = working.get(old).map(str::to_string) {
                            if !new.is_empty() && !working.contains_key(new) {
                                working.remove(old);
                                working.insert(new, value.clone());
                                ops.push(FixOp::RemoveTag {
                                    kind,
                                    id,
                                    key: old.to_string(),
                                });
                                ops.push(FixOp::SetTag {
                                    kind,
                                    id,
                                    key: new.to_string(),
                                    value,
                                });
                            }
                        }
                    }
                }
            }
        }
        (!ops.is_empty()).then(|| Fix {
            label: crate::tr!("validator.fix.imported_rule").to_string(),
            ops,
        })
    }

    /// Whether `sel` matches `obj`; the values `{N.key}` etc. read when it
    /// does, and the object its parent part matched (for `parent_tag`).
    fn selector_matches(&self, sel: &Selector, obj: Obj, tags: &Tags) -> Option<Matched> {
        let last = sel.parts.len() - 1;
        let mut parent = None;
        if !self.simple_matches(&sel.parts[last], obj, tags)
            || !self.chain_matches(sel, last, obj, &mut parent)
        {
            return None;
        }
        Some((placeholders(&sel.parts[last], tags), parent))
    }

    /// The parts before `idx` can be satisfied around `obj`, which matches
    /// part `idx`. `parent` receives the object matched by the part before
    /// the subject when it is linked as a parent.
    fn chain_matches(
        &self,
        sel: &Selector,
        idx: usize,
        obj: Obj,
        parent: &mut Option<Obj>,
    ) -> bool {
        if idx == 0 {
            return true;
        }
        let link = &sel.links[idx - 1];
        let part = &sel.parts[idx - 1];
        let is_subject_link = idx == sel.parts.len() - 1;
        let candidates = match link.kind {
            LinkKind::Child => self.parents_of(obj),
            LinkKind::Parent => self.children_of(obj),
            _ => {
                let Some(subject) = self.shape(obj) else {
                    return false;
                };
                self.spatial_candidates(obj, &subject, part.kind)
            }
        };
        for cand in candidates {
            let Some(base) = self.shared.tags(cand) else {
                continue;
            };
            let linked = match link.kind {
                LinkKind::Child => self.link_ok(cand, obj, &link.tests),
                LinkKind::Parent => self.link_ok(obj, cand, &link.tests),
                kind => {
                    cand != obj
                        && self.simple_matches(part, cand, base)
                        && self.spatial_relation(kind, cand, obj)
                }
            };
            if linked
                && (link.kind.is_spatial() || self.simple_matches(part, cand, base))
                && self.chain_matches(sel, idx - 1, cand, &mut None)
            {
                if is_subject_link && link.kind == LinkKind::Child {
                    *parent = Some(cand);
                }
                return true;
            }
        }
        false
    }

    /// The shape of `obj`, if it has one (a node, a way, or a multipolygon
    /// that assembles). Kept for the rest of the run.
    fn shape(&self, obj: Obj) -> Option<Rc<Shape>> {
        if let Some(s) = self.shapes.borrow().get(&obj) {
            return s.clone();
        }
        let data = self.shared.data;
        let shape = match obj.0 {
            FeatureKind::Node => data.nodes.get(&NodeId(obj.1)).map(|n| Shape {
                points: vec![(n.lon, n.lat)],
                ..Shape::default()
            }),
            FeatureKind::Way => self
                .shared
                .way(obj.1)
                .and_then(|w| spatial::way_shape(w, data)),
            FeatureKind::Relation => self
                .shared
                .relation(obj.1)
                .and_then(|r| spatial::relation_shape(r, data)),
        }
        .map(Rc::new);
        self.shapes.borrow_mut().insert(obj, shape.clone());
        shape
    }

    /// Objects of the kind `kind` whose box overlaps `subject`'s, other
    /// than `obj` itself, capped at [`MAX_SPATIAL_CANDIDATES`].
    fn spatial_candidates(&self, obj: Obj, subject: &Shape, kind: SubjectKind) -> Vec<Obj> {
        let Some(bb) = subject.bbox() else {
            return Vec::new();
        };
        let data = self.shared.data;
        let mut out: Vec<Obj> = Vec::new();
        let full = |out: &Vec<Obj>| out.len() >= MAX_SPATIAL_CANDIDATES;
        if matches!(kind, SubjectKind::Any | SubjectKind::Node) {
            for n in data.nodes.values() {
                if n.lon >= bb[0] && n.lon <= bb[2] && n.lat >= bb[1] && n.lat <= bb[3] {
                    out.push((FeatureKind::Node, n.id.get()));
                    if full(&out) {
                        break;
                    }
                }
            }
        }
        if !full(&out)
            && matches!(
                kind,
                SubjectKind::Any | SubjectKind::Way | SubjectKind::Area
            )
        {
            for (id, b) in self.shared.way_boxes() {
                if spatial::boxes_overlap(&bb, b) {
                    out.push((FeatureKind::Way, id.get()));
                    if full(&out) {
                        break;
                    }
                }
            }
        }
        if !full(&out)
            && matches!(
                kind,
                SubjectKind::Any | SubjectKind::Relation | SubjectKind::Area
            )
        {
            for r in &data.relations {
                if crate::multipolygon::is_area_relation(&r.tags) {
                    let o = (FeatureKind::Relation, r.id.get());
                    if self
                        .shape(o)
                        .and_then(|s| s.bbox())
                        .is_some_and(|b| spatial::boxes_overlap(&bb, &b))
                    {
                        out.push(o);
                        if full(&out) {
                            break;
                        }
                    }
                }
            }
        }
        out.retain(|c| *c != obj);
        out
    }

    /// `cand <op> subject` for the operator `kind`.
    fn spatial_relation(&self, kind: LinkKind, cand: Obj, subject: Obj) -> bool {
        let (Some(c), Some(s)) = (self.shape(cand), self.shape(subject)) else {
            return false;
        };
        match kind {
            LinkKind::Intersects => spatial::intersects(&c, &s),
            LinkKind::Within => spatial::within(&c, &s),
            LinkKind::Contains => spatial::within(&s, &c),
            LinkKind::NotWithin => !spatial::within(&c, &s),
            LinkKind::NotContains => !spatial::within(&s, &c),
            LinkKind::Child | LinkKind::Parent => false,
        }
    }

    fn parents_of(&self, obj: Obj) -> Vec<Obj> {
        let index = self.shared.index();
        let mut out = Vec::new();
        if let FeatureKind::Node = obj.0 {
            if let Some(ways) = index.node_ways.get(&NodeId(obj.1)) {
                out.extend(ways.iter().map(|w| (FeatureKind::Way, w.get())));
            }
        }
        if let Some(rels) = index.in_relations.get(&obj) {
            out.extend(rels.iter().map(|&i| {
                (
                    FeatureKind::Relation,
                    self.shared.data.relations[i].id.get(),
                )
            }));
        }
        out
    }

    fn children_of(&self, obj: Obj) -> Vec<Obj> {
        match obj.0 {
            FeatureKind::Node => Vec::new(),
            FeatureKind::Way => {
                let mut seen = HashSet::new();
                self.shared
                    .way(obj.1)
                    .map(|w| {
                        w.nodes
                            .iter()
                            .filter(|n| seen.insert(**n))
                            .map(|n| (FeatureKind::Node, n.get()))
                            .collect()
                    })
                    .unwrap_or_default()
            }
            FeatureKind::Relation => {
                let mut seen = HashSet::new();
                self.shared
                    .relation(obj.1)
                    .map(|r| {
                        r.members
                            .iter()
                            .map(member_obj)
                            .filter(|o| seen.insert(*o) && self.shared.exists(*o))
                            .collect()
                    })
                    .unwrap_or_default()
            }
        }
    }

    /// Some membership of `child` in `parent` satisfies the link tests
    /// (`role`, `index`).
    fn link_ok(&self, parent: Obj, child: Obj, tests: &[Test]) -> bool {
        let positions: Vec<(usize, usize, String)> = match parent.0 {
            FeatureKind::Way => {
                let Some(w) = self.shared.way(parent.1) else {
                    return false;
                };
                let n = w.nodes.len();
                w.nodes
                    .iter()
                    .enumerate()
                    .filter(|(_, id)| child.0 == FeatureKind::Node && id.get() == child.1)
                    .map(|(i, _)| (i, n, String::new()))
                    .collect()
            }
            FeatureKind::Relation => {
                let Some(r) = self.shared.relation(parent.1) else {
                    return false;
                };
                let n = r.members.len();
                r.members
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| member_obj(m) == child)
                    .map(|(i, m)| (i, n, m.role.clone()))
                    .collect()
            }
            FeatureKind::Node => return false,
        };
        positions.iter().any(|(i, n, role)| {
            tests.iter().all(|t| {
                let Test::Tag(KeyMatch::Exact(k), op) = t else {
                    return false;
                };
                let value = match k.as_str() {
                    "role" => role.clone(),
                    "index" => (i + 1).to_string(),
                    _ => return false,
                };
                // A negative index counts from the end.
                if k == "index" {
                    if let Op::Eq(want) = op {
                        return want.trim().parse::<i64>().is_ok_and(|w| {
                            if w < 0 {
                                (*n as i64) + w == *i as i64
                            } else {
                                w == *i as i64 + 1
                            }
                        });
                    }
                }
                op_matches(op, Some(&value), &Tags::new())
            })
        })
    }

    fn simple_matches(&self, s: &Simple, obj: Obj, tags: &Tags) -> bool {
        let kind_ok = match s.kind {
            SubjectKind::Any | SubjectKind::Canvas => true,
            SubjectKind::Node => obj.0 == FeatureKind::Node,
            SubjectKind::Way => obj.0 == FeatureKind::Way,
            SubjectKind::Relation => obj.0 == FeatureKind::Relation,
            SubjectKind::Area => match obj.0 {
                // As in JOSM, `area` matches every way, open or closed.
                FeatureKind::Way => true,
                FeatureKind::Relation => crate::multipolygon::is_area_relation(tags),
                FeatureKind::Node => false,
            },
        };
        if !kind_ok {
            return false;
        }
        let ph = [];
        let cx = Cx {
            tags,
            obj,
            parent: None,
            placeholders: &ph,
        };
        for t in &s.tests {
            let ok = match t {
                Test::Tag(key, op) => tag_test(key, op, tags),
                Test::Expr(e) => eval(e, &cx, self).truthy(),
            };
            if !ok {
                return false;
            }
        }
        for (p, neg) in &s.pseudo {
            if self.pseudo(*p, obj, tags) == *neg {
                return false;
            }
        }
        for (c, neg) in &s.classes {
            if self.has_class(obj, c) == *neg {
                return false;
            }
        }
        true
    }

    fn pseudo(&self, p: Pseudo, obj: Obj, tags: &Tags) -> bool {
        let way = || self.shared.way(obj.1);
        match p {
            Pseudo::Always => true,
            Pseudo::Never => false,
            Pseudo::InRelation => self.shared.index().in_relations.contains_key(&obj),
            Pseudo::RightHand => true,
            Pseudo::New => obj.1 < 0,
            Pseudo::Modified => {
                let c = self.shared.changes;
                match obj.0 {
                    FeatureKind::Node => c.nodes.contains(&NodeId(obj.1)),
                    FeatureKind::Way => c.ways.contains(&WayId(obj.1)),
                    FeatureKind::Relation => c.relations.contains(&RelationId(obj.1)),
                }
            }
            Pseudo::Tagged => tags.keys().any(|k| !uninteresting_key(k)),
            Pseudo::Closed => obj.0 == FeatureKind::Way && way().is_some_and(|w| w.is_closed()),
            Pseudo::Closed2 => {
                obj.0 == FeatureKind::Way
                    && way()
                        .is_some_and(|w| w.nodes.len() >= 2 && w.nodes.first() == w.nodes.last())
            }
            Pseudo::Connection | Pseudo::Unconnected => {
                if obj.0 != FeatureKind::Node {
                    return false;
                }
                let ways = self
                    .shared
                    .index()
                    .node_ways
                    .get(&NodeId(obj.1))
                    .map_or(0, Vec::len);
                if p == Pseudo::Connection {
                    ways >= 2
                } else {
                    ways == 0
                }
            }
            Pseudo::Clockwise | Pseudo::Anticlockwise => {
                if obj.0 != FeatureKind::Way {
                    return false;
                }
                let Some(area) = way()
                    .filter(|w| w.is_closed())
                    .and_then(|w| signed_area(w, self.shared.data))
                else {
                    return false;
                };
                // Latitude grows upward, so a positive shoelace sum is
                // anticlockwise.
                (area < 0.0) == (p == Pseudo::Clockwise)
            }
        }
    }
}

fn uninteresting_key(k: &str) -> bool {
    matches!(
        k,
        "source" | "created_by" | "converted_by" | "attribution" | "note" | "comment"
    ) || k.starts_with("source:")
}

fn signed_area(w: &OsmWay, data: &OsmData) -> Option<f64> {
    let mut sum = 0.0;
    let pts: Option<Vec<(f64, f64)>> = w
        .nodes
        .iter()
        .map(|n| data.nodes.get(n).map(|n| (n.lon, n.lat)))
        .collect();
    let pts = pts?;
    for p in pts.windows(2) {
        sum += p[0].0 * p[1].1 - p[1].0 * p[0].1;
    }
    Some(sum / 2.0)
}

/// `{N.key}`, `{N.value}`, `{N.tag}` of the N-th tag test of the subject.
fn placeholders(subject: &Simple, tags: &Tags) -> Vec<(String, String, String)> {
    subject
        .tests
        .iter()
        .filter_map(|t| match t {
            Test::Tag(KeyMatch::Exact(k), _) => Some(k.clone()),
            Test::Tag(KeyMatch::Regex(re), _) => tags.keys().find(|k| re.is_match(k)).cloned(),
            Test::Expr(_) => None,
        })
        .map(|k| {
            let v = tags.get(&k).unwrap_or("").to_string();
            (k.clone(), v.clone(), format!("{k}={v}"))
        })
        .collect()
}

fn eval(e: &Expr, cx: &Cx, env: &Env) -> Val {
    match e {
        Expr::Str(s) => Val::Str(substitute(s, cx.placeholders)),
        Expr::Num(n) => Val::Num(*n),
        Expr::Bool(b) => Val::Bool(*b),
        Expr::Not(a) => Val::Bool(!eval(a, cx, env).truthy()),
        Expr::Neg(a) => eval(a, cx, env).num().map_or(Val::Null, |n| Val::Num(-n)),
        Expr::Cond(c, a, b) => {
            if eval(c, cx, env).truthy() {
                eval(a, cx, env)
            } else {
                eval(b, cx, env)
            }
        }
        Expr::Bin(op, a, b) => {
            // Short-circuit the logical operators.
            match op {
                BinOp::And => {
                    return Val::Bool(eval(a, cx, env).truthy() && eval(b, cx, env).truthy())
                }
                BinOp::Or => {
                    return Val::Bool(eval(a, cx, env).truthy() || eval(b, cx, env).truthy())
                }
                _ => {}
            }
            let (x, y) = (eval(a, cx, env), eval(b, cx, env));
            match op {
                BinOp::Add => match (x.num(), y.num(), &x, &y) {
                    (Some(p), Some(q), Val::Num(_), _) | (Some(p), Some(q), _, Val::Num(_)) => {
                        Val::Num(p + q)
                    }
                    _ => Val::Str(clip(format!("{}{}", x.text(), y.text()))),
                },
                BinOp::Sub | BinOp::Mul | BinOp::Div => match (x.num(), y.num()) {
                    (Some(p), Some(q)) => Val::Num(match op {
                        BinOp::Sub => p - q,
                        BinOp::Mul => p * q,
                        _ => p / q,
                    }),
                    _ => Val::Null,
                },
                BinOp::Eq | BinOp::Ne => {
                    let same = match (&x, &y) {
                        (Val::Null, Val::Null) => true,
                        (Val::Null, _) | (_, Val::Null) => false,
                        _ => match (x.num(), y.num()) {
                            (Some(p), Some(q)) => p == q,
                            _ => x.text() == y.text(),
                        },
                    };
                    Val::Bool(same == (*op == BinOp::Eq))
                }
                _ => match (x.num(), y.num()) {
                    (Some(p), Some(q)) => Val::Bool(match op {
                        BinOp::Lt => p < q,
                        BinOp::Gt => p > q,
                        BinOp::Le => p <= q,
                        _ => p >= q,
                    }),
                    _ => Val::Bool(false),
                },
            }
        }
        Expr::Call(name, args) => call(name, args, cx, env),
    }
}

thread_local! {
    /// How many `eval("...")` strings are being evaluated inside each other.
    static EVAL_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A string cut to [`MAX_STRING`] characters, so repeated concatenation or
/// replacement cannot grow without bound.
fn clip(s: String) -> String {
    if s.len() <= MAX_STRING {
        return s;
    }
    s.chars().take(MAX_STRING).collect()
}

/// `{0.key}`, `{1.value}`, `{0.tag}` in a string.
fn substitute(s: &str, ph: &[(String, String, String)]) -> String {
    if ph.is_empty() || !s.contains('{') {
        return s.to_string();
    }
    let mut out = s.to_string();
    for (i, (k, v, t)) in ph.iter().enumerate() {
        out = out
            .replace(&format!("{{{i}.key}}"), k)
            .replace(&format!("{{{i}.value}}"), v)
            .replace(&format!("{{{i}.tag}}"), t);
    }
    out
}

/// `%XX` escapes (and `+` as a space) undone, as Java's `URLDecoder` does.
fn url_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |j: usize| {
            b.get(j)
                .copied()
                .map(char::from)
                .and_then(|c| c.to_digit(16))
        };
        match b[i] {
            b'+' => out.push(b' '),
            b'%' => match (hex(i + 1), hex(i + 2)) {
                (Some(h), Some(l)) => {
                    out.push((h * 16 + l) as u8);
                    i += 2;
                }
                _ => out.push(b'%'),
            },
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A length such as `5`, `3.5 km`, `120 ft`, `2mi` or `6'3"` in metres. A
/// bare number is metres, as in OSM.
fn parse_length_m(s: &str) -> Option<f64> {
    let s = s.trim();
    if let Some((ft, rest)) = s.split_once('\'') {
        let feet: f64 = ft.trim().parse().ok()?;
        let inches = rest.trim().trim_end_matches('"').trim();
        let inches: f64 = if inches.is_empty() {
            0.0
        } else {
            inches.parse().ok()?
        };
        return Some((feet * 12.0 + inches) * 0.0254);
    }
    let split = s
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+')))
        .unwrap_or(s.len());
    let n: f64 = s[..split].parse().ok()?;
    let k = match s[split..].trim() {
        "" | "m" => 1.0,
        "mm" => 0.001,
        "cm" => 0.01,
        "km" => 1000.0,
        "in" | "\"" => 0.0254,
        "ft" | "'" => 0.3048,
        "yd" => 0.9144,
        "mi" => 1609.344,
        "nmi" => 1852.0,
        _ => return None,
    };
    n.is_finite().then_some(n * k)
}

fn call(name: &str, args: &[Expr], cx: &Cx, env: &Env) -> Val {
    let a = |i: usize| args.get(i).map(|e| eval(e, cx, env)).unwrap_or(Val::Null);
    let text = |i: usize| a(i).text();
    match name {
        "tag" | "prop" => cx
            .tags
            .get(&text(0))
            .map_or(Val::Null, |v| Val::Str(v.to_string())),
        "has_tag_key" => Val::Bool(cx.tags.contains_key(&text(0))),
        "number_of_tags" => Val::Num(cx.tags.len() as f64),
        "concat" => Val::Str(clip((0..args.len()).map(text).collect())),
        "tr" => {
            // `tr("... {0} ...", a, b)`: the arguments fill the holes.
            let mut s = text(0);
            for i in 1..args.len() {
                s = clip(s.replace(&format!("{{{}}}", i - 1), &text(i)));
            }
            Val::Str(s)
        }
        "eval" => match args.first() {
            // `eval("expression text")`: parsed now, so its nesting is
            // counted against the same depth limit as written expressions.
            Some(Expr::Str(src)) => EVAL_DEPTH.with(|d| {
                if d.get() >= MAX_EXPR_DEPTH {
                    return Val::Null;
                }
                d.set(d.get() + 1);
                let v = match parse_expr(src) {
                    Ok(inner) => eval(&inner, cx, env),
                    Err(_) => Val::Str(src.clone()),
                };
                d.set(d.get() - 1);
                v
            }),
            _ => a(0),
        },
        "regexp_test" | "regexp_match" => {
            let flags = text(2);
            match cached_regex(&text(0), &flags) {
                Some(re) => Val::Bool(re.is_match(&text(1))),
                None => Val::Bool(false),
            }
        }
        // The values of the tags whose key matches, as a `;` list.
        "tag_regex" => match cached_regex(&text(0), &text(1)) {
            Some(re) => {
                let mut vals: Vec<&str> = cx
                    .tags
                    .iter()
                    .filter(|(k, _)| re.is_match(k))
                    .map(|(_, v)| v.as_str())
                    .collect();
                vals.sort_unstable();
                Val::Str(vals.join(";"))
            }
            None => Val::Null,
        },
        "uniq_list" => {
            let mut seen = HashSet::new();
            let s = text(0);
            let kept: Vec<&str> = s.split(';').filter(|x| seen.insert(*x)).collect();
            Val::Str(kept.join(";"))
        }
        "join_list" => Val::Str(clip(text(1).split(';').collect::<Vec<_>>().join(&text(0)))),
        "length" => Val::Num(text(0).chars().count() as f64),
        "upper" => Val::Str(text(0).to_uppercase()),
        "lower" => Val::Str(text(0).to_lowercase()),
        "trim" => Val::Str(text(0).trim().to_string()),
        "substring" => {
            let s: Vec<char> = text(0).chars().collect();
            let from = a(1).num().unwrap_or(0.0).max(0.0) as usize;
            let to = a(2)
                .num()
                .map_or(s.len(), |n| n.max(0.0) as usize)
                .min(s.len());
            Val::Str(s.get(from..to.max(from)).unwrap_or(&[]).iter().collect())
        }
        "replace" => {
            let (from, to) = (text(1), text(2));
            if from.is_empty() {
                return Val::Str(text(0));
            }
            Val::Str(clip(text(0).replace(&from, &to)))
        }
        "osm_id" => Val::Num(cx.obj.1 as f64),
        "is_right_hand_traffic" => Val::Bool(true),
        "mod" => match (a(0).num(), a(1).num()) {
            (Some(x), Some(y)) if y != 0.0 => Val::Num(x % y),
            _ => Val::Null,
        },
        "cond" => {
            if a(0).truthy() {
                a(1)
            } else {
                a(2)
            }
        }
        "equal" => Val::Bool(a(0).text() == a(1).text()),
        "not" => Val::Bool(!a(0).truthy()),
        "and" => Val::Bool((0..args.len()).all(|i| a(i).truthy())),
        "or" => Val::Bool((0..args.len()).any(|i| a(i).truthy())),
        "any" => (0..args.len())
            .map(a)
            .find(|v| *v != Val::Null && !v.text().is_empty())
            .unwrap_or(Val::Null),
        "max" | "min" | "sum" => {
            let nums: Vec<f64> = (0..args.len()).filter_map(|i| a(i).num()).collect();
            if nums.is_empty() {
                return Val::Null;
            }
            Val::Num(match name {
                "max" => nums.iter().cloned().fold(f64::MIN, f64::max),
                "min" => nums.iter().cloned().fold(f64::MAX, f64::min),
                _ => nums.iter().sum(),
            })
        }
        "count" => Val::Num((0..args.len()).filter(|&i| a(i) != Val::Null).count() as f64),
        // Lists are only ever used through `get(list(...), i)`.
        "list" => Val::Str((0..args.len()).map(text).collect::<Vec<_>>().join(";")),
        "get" => {
            let i = a(1).num().unwrap_or(0.0) as usize;
            text(0)
                .split(';')
                .nth(i)
                .map_or(Val::Null, |s| Val::Str(s.to_string()))
        }
        "to_boolean" => Val::Bool(a(0).truthy()),
        "to_double" | "to_int" => a(0).num().map_or(Val::Null, |n| {
            Val::Num(if name == "to_int" { n.trunc() } else { n })
        }),
        "to_string" => Val::Str(text(0)),
        // The value of a tag on the object the selector's parent part
        // matched (`way[a] > node[b]`).
        "parent_tag" => cx
            .parent
            .and_then(|p| env.shared.tags(p))
            .and_then(|t| t.get(&text(0)))
            .map_or(Val::Null, |v| Val::Str(v.to_string())),
        // The values of a tag over every parent of the object, as a list.
        "parent_tags" => {
            let key = text(0);
            let mut seen = HashSet::new();
            let mut vals: Vec<String> = env
                .parents_of(cx.obj)
                .into_iter()
                .filter_map(|p| {
                    env.shared
                        .tags(p)
                        .and_then(|t| t.get(&key))
                        .map(String::from)
                })
                .filter(|v| seen.insert(v.clone()))
                .collect();
            vals.sort();
            if vals.is_empty() {
                Val::Null
            } else {
                Val::Str(clip(vals.join(";")))
            }
        }
        // The pieces of a string cut at a literal separator, as a list.
        "split" => {
            let (sep, s) = (text(0), text(1));
            if sep.is_empty() {
                return Val::Str(s);
            }
            Val::Str(clip(s.split(sep.as_str()).collect::<Vec<_>>().join(";")))
        }
        "siunit_length" => parse_length_m(&text(0)).map_or(Val::Null, Val::Num),
        "areasize" => env
            .shape(cx.obj)
            .map_or(Val::Null, |s| Val::Num(spatial::area_m2(&s))),
        "waylength" => env
            .shape(cx.obj)
            .filter(|s| !s.lines.is_empty() || !s.polys.is_empty())
            .map_or(Val::Null, |s| Val::Num(spatial::length_m(&s))),
        "URL_decode" => Val::Str(url_decode(&text(0))),
        // Java's `Math.round`: halves go up.
        "round" => a(0)
            .num()
            .map_or(Val::Null, |n| Val::Num((n + 0.5).floor())),
        // Debug output in JOSM; here it only passes its argument on.
        "println" => a(0),
        _ => Val::Null,
    }
}

// ------------------------------------------------------------ self-tests

/// The object a test description names, in a data set of its own.
fn build_test_object(desc: &str, ring: bool) -> Option<(OsmData, Obj)> {
    let chars: Vec<char> = desc.chars().collect();
    let mut words: Vec<String> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_whitespace() {
            i += 1;
            continue;
        }
        // A word, with quoted parts allowed (`name="a b"`).
        let mut w = String::new();
        while i < chars.len() && !chars[i].is_whitespace() {
            if chars[i] == '"' {
                let (s, next) = read_quoted(&chars, i)?;
                w.push_str(&s);
                i = next;
            } else {
                w.push(chars[i]);
                i += 1;
            }
        }
        words.push(w);
    }
    let kind = words.first()?.as_str();
    let mut tags = Tags::new();
    let mut closed = ring;
    for w in &words[1..] {
        if w == "closed" {
            closed = true;
        } else {
            let (k, v) = w.split_once('=')?;
            tags.insert(k, v);
        }
    }
    let node = |id: i64, lon: f64, lat: f64, tags: Tags| OsmNode {
        id: NodeId(id),
        lat,
        lon,
        version: 1,
        tags,
    };
    let mut data = OsmData {
        nodes: HashMap::new(),
        ways: HashMap::new(),
        relations: Vec::new(),
        bounds: Vec::new(),
    };
    match kind {
        "node" => {
            data.nodes.insert(NodeId(1), node(1, 0.0, 0.0, tags));
            Some((data, (FeatureKind::Node, 1)))
        }
        "way" => {
            let pts = [(0.0, 0.0), (0.001, 0.0), (0.001, 0.001), (0.0, 0.001)];
            let count = if closed { 4 } else { 2 };
            for (i, (x, y)) in pts.iter().take(count).enumerate() {
                data.nodes.insert(
                    NodeId(i as i64 + 1),
                    node(i as i64 + 1, *x, *y, Tags::new()),
                );
            }
            let mut refs: Vec<i64> = (1..=count as i64).collect();
            if closed {
                refs.push(1);
            }
            data.ways.insert(
                WayId(1),
                OsmWay {
                    id: WayId(1),
                    nodes: NodeId::from_raw_vec(&refs),
                    version: 1,
                    tags,
                },
            );
            Some((data, (FeatureKind::Way, 1)))
        }
        "relation" => {
            data.relations.push(OsmRelation {
                id: RelationId(1),
                members: Vec::new(),
                version: 1,
                tags,
            });
            Some((data, (FeatureKind::Relation, 1)))
        }
        _ => None,
    }
}

// ------------------------------------------------------------- validation

/// The objects to check for `changes`: the changed objects, the ways that
/// contain a changed node and the relations that contain any of those.
/// Objects merely inside a changed way or relation are not included, so
/// existing problems in untouched neighbours are not blamed on the mapper.
fn subjects(shared: &Shared) -> Vec<Obj> {
    let c = shared.changes;
    let data = shared.data;
    let mut out: HashSet<Obj> = HashSet::new();
    out.extend(c.nodes.iter().map(|n| (FeatureKind::Node, n.get())));
    out.extend(c.ways.iter().map(|w| (FeatureKind::Way, w.get())));
    out.extend(c.relations.iter().map(|r| (FeatureKind::Relation, r.get())));
    if !c.nodes.is_empty() {
        for way in data.ways.values() {
            if way.nodes.iter().any(|n| c.nodes.contains(n)) {
                out.insert((FeatureKind::Way, way.id.get()));
            }
        }
    }
    let mut rels = Vec::new();
    for r in &data.relations {
        if r.members.iter().any(|m| out.contains(&member_obj(m))) {
            rels.push((FeatureKind::Relation, r.id.get()));
        }
    }
    out.extend(rels);
    let mut v: Vec<Obj> = out.into_iter().filter(|o| shared.exists(*o)).collect();
    v.sort_by_key(|&(k, id)| {
        (
            match k {
                FeatureKind::Node => 0,
                FeatureKind::Way => 1,
                FeatureKind::Relation => 2,
            },
            id,
        )
    });
    v
}

/// A stable, nonzero id of the rule an alert came from: its file, its place
/// in the file and its severity. The message is left out, so the finding keeps
/// its identity when an edit changes the tag value the message quotes.
fn origin_of(file: &str, alert: &Alert) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (file, alert.rule, alert.severity).hash(&mut h);
    h.finish() | 1
}

/// Findings of `sets` on the objects `changes` touch (see [`subjects`]).
/// Each finding is `Check::Imported` with the severity the rule asked for.
pub fn validate_sets(
    data: &OsmData,
    changes: &Changes,
    sets: &[std::sync::Arc<RuleSet>],
) -> Vec<Finding> {
    if sets.is_empty() || changes.is_empty() {
        return Vec::new();
    }
    let shared = Shared::new(data, changes);
    let subjects = subjects(&shared);
    let mut out = Vec::new();
    for set in sets {
        if set.rules.is_empty() {
            continue;
        }
        let env = Env::new(&shared, set);
        let run_start = Instant::now();
        for (n, &obj) in subjects.iter().enumerate() {
            if n % 64 == 63 && run_start.elapsed() > RUN_BUDGET {
                set.disable(
                    usize::MAX,
                    format!(
                        "validation took over {} s; the remaining objects were not checked",
                        RUN_BUDGET.as_secs()
                    ),
                );
                break;
            }
            env.ensure(obj);
            if let Some(st) = env.states.borrow().get(&obj) {
                for alert in &st.alerts {
                    let features: Vec<Feature> = vec![obj];
                    out.push(Finding {
                        severity: alert.severity,
                        check: super::Check::Imported,
                        message: alert.message.clone(),
                        features,
                        fix: alert.fix.clone(),
                        origin: origin_of(&set.name, alert),
                    });
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests;
