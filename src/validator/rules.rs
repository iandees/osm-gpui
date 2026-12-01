//! User-supplied validator rules in the MapCSS dialect JOSM uses for its
//! validator (`*.mapcss` files with `throwError` / `throwWarning` rules).
//!
//! The syntax and meaning follow the public MapCSS documentation on the JOSM
//! wiki. No rule files ship with this program: they are loaded from disk or
//! fetched on request (see [`super::rule_store`]).
//!
//! This is a separate parser from [`crate::style::mapcss`]: that one resolves
//! drawing styles and caches them per tag signature on the render path, so
//! it has no place for regular expressions, class sets, parent/child
//! selectors, `eval` or alert declarations. The two share the same dialect,
//! not code.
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
//! `@import`, `@media`, the object-relation operators (`∈`, `⧉`, ...),
//! pseudo-classes such as `:area-style`, `:open_end` and
//! `:unclosed_multipolygon`, functions that need geography or preferences
//! (`inside`, `JOSM_pref`, ...), and regular expressions the Rust engine
//! cannot compile (look-around, back-references).
//!
//! A skipped rule never fails the file: the rest keeps working and
//! [`RuleSet::skipped`] says what was left out and why.

use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};

use regex::Regex;

use super::{Changes, Feature, Finding, Fix, FixOp, Severity};
use crate::ids::{NodeId, RelationId, WayId};
use crate::osm::{MemberType, OsmData, OsmMember, OsmNode, OsmRelation, OsmWay};
use crate::selection::FeatureKind;
use crate::tags::Tags;

/// Functions an expression may call.
pub const FUNCTIONS: &[&str] = &[
    "tag",
    "prop",
    "has_tag_key",
    "number_of_tags",
    "concat",
    "tr",
    "eval",
    "regexp_test",
    "regexp_match",
    "length",
    "upper",
    "lower",
    "trim",
    "substring",
    "replace",
    "osm_id",
    "mod",
    "is_right_hand_traffic",
    "cond",
    "equal",
    "not",
    "and",
    "or",
    "any",
    "max",
    "min",
    "sum",
    "count",
    "list",
    "get",
    "to_boolean",
    "to_double",
    "to_int",
    "to_string",
];

type Obj = (FeatureKind, i64);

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
        let mut out = Vec::new();
        for a in &self.asserts {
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
        out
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

#[derive(Debug)]
struct Selector {
    parts: Vec<Simple>,
    /// `links[i]` joins `parts[i]` and `parts[i + 1]`.
    links: Vec<Link>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SubjectKind {
    Any,
    Node,
    Way,
    Relation,
    Area,
}

#[derive(Debug)]
struct Simple {
    kind: SubjectKind,
    tests: Vec<Test>,
    pseudo: Vec<(Pseudo, bool)>,
    classes: Vec<(String, bool)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pseudo {
    Closed,
    Closed2,
    New,
    Modified,
    Tagged,
    Connection,
    Unconnected,
    RightHand,
    Clockwise,
    Anticlockwise,
    Always,
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LinkKind {
    /// `A > B`: B (the later part) is a child of A.
    Child,
    /// `A < B`: A is a child of B.
    Parent,
}

#[derive(Debug)]
struct Link {
    kind: LinkKind,
    tests: Vec<Test>,
}

#[derive(Debug)]
enum KeyMatch {
    Exact(String),
    Regex(Regex),
}

#[derive(Debug)]
enum Op {
    Present,
    Absent,
    Eq(String),
    Ne(String),
    /// `[a=*b]` and `[a!=*b]`: compared with the value of tag `b`.
    EqTag(String),
    NeTag(String),
    Re(Regex),
    NotRe(Regex),
    Prefix(String),
    Suffix(String),
    Contains(String),
    InList(String),
    Cmp(Cmp, f64),
    /// `[?k]`: the value reads as true (or, negated, as false/missing).
    Bool(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cmp {
    Lt,
    Gt,
    Le,
    Ge,
}

#[derive(Debug)]
enum Test {
    Tag(KeyMatch, Op),
    Expr(Expr),
}

// ------------------------------------------------------------ expressions

#[derive(Debug, Clone)]
enum Expr {
    Str(String),
    Num(f64),
    Bool(bool),
    Call(String, Vec<Expr>),
    Bin(BinOp, Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
    Neg(Box<Expr>),
    Cond(Box<Expr>, Box<Expr>, Box<Expr>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
    And,
    Or,
}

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
            Val::Str(s) => matches!(s.trim().to_ascii_lowercase().as_str(), "true" | "yes" | "1"),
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

struct ExprParser {
    toks: Vec<Tok>,
    pos: usize,
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Str(String),
    Num(f64),
    Ident(String),
    Sym(&'static str),
}

const SYMBOLS: &[&str] = &[
    "&&", "||", "!=", "==", "<=", ">=", "(", ")", ",", "+", "-", "*", "/", "<", ">", "=", "!", "?",
    ":",
];

fn tokenize(src: &str) -> Result<Vec<Tok>, String> {
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
        } else if c == '"' || c == '\'' {
            let (s, next) = read_quoted(&chars, i).ok_or("unterminated string")?;
            out.push(Tok::Str(s));
            i = next;
        } else if c.is_ascii_digit()
            || (c == '.' && chars.get(i + 1).is_some_and(|d| d.is_ascii_digit()))
        {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                i += 1;
            }
            let t: String = chars[start..i].iter().collect();
            out.push(Tok::Num(t.parse().map_err(|_| format!("bad number {t}"))?));
        } else if c.is_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            out.push(Tok::Ident(chars[start..i].iter().collect()));
        } else {
            let rest: String = chars[i..chars.len().min(i + 2)].iter().collect();
            let sym = SYMBOLS
                .iter()
                .find(|s| rest.starts_with(**s))
                .ok_or_else(|| format!("unexpected character '{c}'"))?;
            out.push(Tok::Sym(sym));
            i += sym.len();
        }
    }
    Ok(out)
}

/// Read a quoted string starting at `chars[start]`; returns it unescaped and
/// the index after the closing quote.
fn read_quoted(chars: &[char], start: usize) -> Option<(String, usize)> {
    let q = chars[start];
    let mut i = start + 1;
    let mut s = String::new();
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && i + 1 < chars.len() {
            let n = chars[i + 1];
            s.push(match n {
                'n' => '\n',
                't' => '\t',
                other => other,
            });
            i += 2;
        } else if c == q {
            return Some((s, i + 1));
        } else {
            s.push(c);
            i += 1;
        }
    }
    None
}

fn parse_expr(src: &str) -> Result<Expr, String> {
    let mut p = ExprParser {
        toks: tokenize(src)?,
        pos: 0,
    };
    let e = p.cond()?;
    if p.pos != p.toks.len() {
        return Err(format!("unexpected '{:?}' in expression", p.toks[p.pos]));
    }
    Ok(e)
}

impl ExprParser {
    fn peek_sym(&self) -> Option<&'static str> {
        match self.toks.get(self.pos) {
            Some(Tok::Sym(s)) => Some(s),
            _ => None,
        }
    }

    fn eat(&mut self, sym: &str) -> bool {
        if self.peek_sym() == Some(sym) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn cond(&mut self) -> Result<Expr, String> {
        let c = self.binary(0)?;
        if self.eat("?") {
            let a = self.cond()?;
            if !self.eat(":") {
                return Err("expected ':' in conditional".into());
            }
            let b = self.cond()?;
            return Ok(Expr::Cond(Box::new(c), Box::new(a), Box::new(b)));
        }
        Ok(c)
    }

    fn level(level: usize) -> &'static [(&'static str, BinOp)] {
        match level {
            0 => &[("||", BinOp::Or)],
            1 => &[("&&", BinOp::And)],
            2 => &[("==", BinOp::Eq), ("=", BinOp::Eq), ("!=", BinOp::Ne)],
            3 => &[
                ("<=", BinOp::Le),
                (">=", BinOp::Ge),
                ("<", BinOp::Lt),
                (">", BinOp::Gt),
            ],
            4 => &[("+", BinOp::Add), ("-", BinOp::Sub)],
            _ => &[("*", BinOp::Mul), ("/", BinOp::Div)],
        }
    }

    fn binary(&mut self, level: usize) -> Result<Expr, String> {
        if level > 5 {
            return self.unary();
        }
        let mut left = self.binary(level + 1)?;
        'outer: loop {
            for (sym, op) in Self::level(level) {
                if self.peek_sym() == Some(sym) {
                    self.pos += 1;
                    let right = self.binary(level + 1)?;
                    left = Expr::Bin(*op, Box::new(left), Box::new(right));
                    continue 'outer;
                }
            }
            return Ok(left);
        }
    }

    fn unary(&mut self) -> Result<Expr, String> {
        if self.eat("!") {
            return Ok(Expr::Not(Box::new(self.unary()?)));
        }
        if self.eat("-") {
            return Ok(Expr::Neg(Box::new(self.unary()?)));
        }
        self.primary()
    }

    fn primary(&mut self) -> Result<Expr, String> {
        let tok = self
            .toks
            .get(self.pos)
            .cloned()
            .ok_or("expression ends early")?;
        self.pos += 1;
        match tok {
            Tok::Str(s) => Ok(Expr::Str(s)),
            Tok::Num(n) => Ok(Expr::Num(n)),
            Tok::Sym("(") => {
                let e = self.cond()?;
                if !self.eat(")") {
                    return Err("missing ')'".into());
                }
                Ok(e)
            }
            Tok::Ident(name) => {
                if self.eat("(") {
                    let mut args = Vec::new();
                    if !self.eat(")") {
                        loop {
                            args.push(self.cond()?);
                            if self.eat(")") {
                                break;
                            }
                            if !self.eat(",") {
                                return Err("expected ',' or ')'".into());
                            }
                        }
                    }
                    if !FUNCTIONS.contains(&name.as_str()) {
                        return Err(format!("function {name}() is not supported"));
                    }
                    check_call(&name, &args)?;
                    Ok(Expr::Call(name, args))
                } else {
                    match name.as_str() {
                        "true" => Ok(Expr::Bool(true)),
                        "false" => Ok(Expr::Bool(false)),
                        _ => Ok(Expr::Str(name)),
                    }
                }
            }
            t => Err(format!("unexpected {t:?}")),
        }
    }
}

/// Parse-time checks of a call: a literal regular expression must compile.
fn check_call(name: &str, args: &[Expr]) -> Result<(), String> {
    if matches!(name, "regexp_test" | "regexp_match") {
        if let Some(Expr::Str(re)) = args.first() {
            compile_regex(re, "")?;
        }
    }
    Ok(())
}

fn compile_regex(re: &str, flags: &str) -> Result<Regex, String> {
    let mut pattern = String::new();
    if flags.contains('i') {
        pattern.push_str("(?i)");
    }
    pattern.push_str(re);
    Regex::new(&pattern).map_err(|_| format!("regular expression /{re}/ is not supported"))
}

thread_local! {
    static REGEX_CACHE: RefCell<HashMap<String, Option<Regex>>> = RefCell::new(HashMap::new());
}

fn cached_regex(re: &str, flags: &str) -> Option<Regex> {
    let key = format!("{flags}/{re}");
    REGEX_CACHE.with(|c| {
        c.borrow_mut()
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

/// Index of the first top-level occurrence of a char in `stops` (outside
/// quotes, brackets and parentheses), or `chars.len()`.
fn find_top(chars: &[char], from: usize, stops: &[char]) -> usize {
    let mut i = from;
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
        } else if c == '"' || c == '\'' {
            quote = Some(c);
        } else if c == '\\' {
            i += 2;
            continue;
        } else if depth == 0 && stops.contains(&c) {
            return i;
        } else if c == '[' || c == '(' {
            depth += 1;
        } else if c == ']' || c == ')' {
            depth -= 1;
        }
        i += 1;
    }
    chars.len()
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
    let chars = strip_comments(src);
    let mut set = RuleSet {
        name: name.to_string(),
        rules: Vec::new(),
        skipped: Vec::new(),
        asserts: Vec::new(),
        by_kind: Default::default(),
    };
    let mut i = 0;
    while i < chars.len() {
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= chars.len() {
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
        i = end + 1;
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
                SubjectKind::Any => &[0, 1, 2],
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
        let end = find_top(&pre, start, &[',']);
        let text: String = pre[start..end].iter().collect();
        match parse_selector(&text) {
            Ok(Some(sel)) => selectors.push(sel),
            Ok(None) => ignored = true,
            Err(e) => errors.push((text, e)),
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
    let rule = parse_declarations(block, selectors)?;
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

fn parse_declarations(block: &str, selectors: Vec<Selector>) -> Result<Rule, String> {
    let chars: Vec<char> = block.chars().collect();
    let mut rule = Rule {
        selectors,
        sets: Vec::new(),
        throws: Vec::new(),
        group: None,
        fixes: Vec::new(),
        suggest: Vec::new(),
    };
    for stmt in split_statements(&chars) {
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
                Err(e)
            } else {
                Ok(Expr::Str(v.to_string()))
            }
        }
    }
}

fn parse_selector(text: &str) -> Result<Option<Selector>, String> {
    let chars: Vec<char> = text.trim().chars().collect();
    let mut pos = 0;
    let mut parts = Vec::new();
    let mut links = Vec::new();
    let mut ignored = false;
    loop {
        let (simple, next) = parse_simple(&chars, pos)?;
        match simple {
            Some(s) => parts.push(s),
            None => ignored = true,
        }
        pos = next;
        while pos < chars.len() && chars[pos].is_whitespace() {
            pos += 1;
        }
        if pos >= chars.len() {
            break;
        }
        let c = chars[pos];
        let kind = match c {
            '>' => Some(LinkKind::Child),
            '<' => Some(LinkKind::Parent),
            '∈' | '⊆' | '⊇' | '⊈' | '⊉' | '⧉' => {
                return Err(format!("the '{c}' operator is not supported"))
            }
            _ => None,
        };
        let mut tests = Vec::new();
        let kind = match kind {
            Some(k) => {
                pos += 1;
                while pos < chars.len() && chars[pos].is_whitespace() {
                    pos += 1;
                }
                while chars.get(pos) == Some(&'[') {
                    let (content, next) = read_bracket(&chars, pos)?;
                    tests.push(parse_test(&content)?);
                    pos = next;
                    while pos < chars.len() && chars[pos].is_whitespace() {
                        pos += 1;
                    }
                }
                k
            }
            // A space: the later part is a (direct) child of the earlier.
            None => LinkKind::Child,
        };
        links.push(Link { kind, tests });
    }
    if ignored {
        return Ok(None);
    }
    Ok(Some(Selector { parts, links }))
}

/// Read a `[...]` starting at `chars[pos] == '['`; returns the inside and
/// the index after `]`.
fn read_bracket(chars: &[char], pos: usize) -> Result<(String, usize), String> {
    let mut i = pos + 1;
    let mut depth = 1;
    let mut quote: Option<char> = None;
    let mut out = String::new();
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && i + 1 < chars.len() {
            out.push(c);
            out.push(chars[i + 1]);
            i += 2;
            continue;
        }
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
        } else if c == '"' || c == '\'' {
            quote = Some(c);
        } else if c == '[' {
            depth += 1;
        } else if c == ']' {
            depth -= 1;
            if depth == 0 {
                return Ok((out, i + 1));
            }
        }
        out.push(c);
        i += 1;
    }
    Err("unclosed '['".into())
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-')
}

/// One selector part. `None` for subjects (`meta`, `canvas`, `setting`)
/// that carry no validation.
fn parse_simple(chars: &[char], mut pos: usize) -> Result<(Option<Simple>, usize), String> {
    let start = pos;
    let kind = if chars.get(pos) == Some(&'*') {
        pos += 1;
        Some(SubjectKind::Any)
    } else {
        while pos < chars.len() && is_ident_char(chars[pos]) {
            pos += 1;
        }
        let word: String = chars[start..pos].iter().collect();
        match word.as_str() {
            "" => Some(SubjectKind::Any),
            "node" => Some(SubjectKind::Node),
            "way" => Some(SubjectKind::Way),
            "relation" => Some(SubjectKind::Relation),
            "area" => Some(SubjectKind::Area),
            "meta" | "canvas" | "setting" => None,
            other => return Err(format!("unknown selector type '{other}'")),
        }
    };
    let mut simple = Simple {
        kind: kind.unwrap_or(SubjectKind::Any),
        tests: Vec::new(),
        pseudo: Vec::new(),
        classes: Vec::new(),
    };
    loop {
        match chars.get(pos) {
            Some('[') => {
                let (content, next) = read_bracket(chars, pos)?;
                simple.tests.push(parse_test(&content)?);
                pos = next;
            }
            Some(':') | Some('!') | Some('.') => {
                let mut neg = false;
                if chars[pos] == '!' {
                    neg = true;
                    pos += 1;
                }
                match chars.get(pos) {
                    Some('.') => {
                        pos += 1;
                        let s = pos;
                        while pos < chars.len() && is_ident_char(chars[pos]) {
                            pos += 1;
                        }
                        simple.classes.push((chars[s..pos].iter().collect(), neg));
                    }
                    Some(':') => {
                        pos += 1;
                        if chars.get(pos) == Some(&'!') {
                            neg = !neg;
                            pos += 1;
                        }
                        let s = pos;
                        while pos < chars.len() && is_ident_char(chars[pos]) {
                            pos += 1;
                        }
                        let name: String = chars[s..pos].iter().collect();
                        simple.pseudo.push((pseudo_of(&name)?, neg));
                    }
                    _ => return Err("stray '!' in selector".into()),
                }
            }
            Some('|') => {
                // Zoom range: meaningless for validation.
                pos += 1;
                while pos < chars.len() && (chars[pos].is_alphanumeric() || chars[pos] == '-') {
                    pos += 1;
                }
            }
            _ => break,
        }
    }
    if kind.is_none() {
        return Ok((None, pos));
    }
    Ok((Some(simple), pos))
}

fn pseudo_of(name: &str) -> Result<Pseudo, String> {
    Ok(match name {
        "closed" => Pseudo::Closed,
        "closed2" => Pseudo::Closed2,
        "new" => Pseudo::New,
        "modified" => Pseudo::Modified,
        "tagged" => Pseudo::Tagged,
        "connection" => Pseudo::Connection,
        "unconnected" => Pseudo::Unconnected,
        "righthandtraffic" => Pseudo::RightHand,
        "clockwise" => Pseudo::Clockwise,
        "anticlockwise" => Pseudo::Anticlockwise,
        "in-downloaded-area" | "completely_downloaded" => Pseudo::Always,
        "selected" | "highlighted" => Pseudo::Never,
        other => return Err(format!("pseudo-class ':{other}' is not supported")),
    })
}

/// A bracket that opens with a function call (`[count(...) = 1]`) is an
/// expression, not a tag test.
fn starts_with_call(c: &str) -> bool {
    let word: String = c
        .chars()
        .take_while(|ch| ch.is_alphanumeric() || *ch == '_')
        .collect();
    !word.is_empty() && c[word.len()..].starts_with('(')
}

fn parse_test(content: &str) -> Result<Test, String> {
    let c = content.trim();
    if c.starts_with("eval(") || c.starts_with('(') || starts_with_call(c) {
        return Ok(Test::Expr(parse_expr(c)?));
    }
    let chars: Vec<char> = c.chars().collect();
    let mut pos = 0;
    let mut bool_test = false;
    let mut negate = false;
    if chars.first() == Some(&'?') {
        bool_test = true;
        pos += 1;
    }
    if chars.get(pos) == Some(&'!') {
        negate = true;
        pos += 1;
    }
    // The key.
    let key = if chars.get(pos) == Some(&'/') {
        let (re, next) = read_regex(&chars, pos)?;
        pos = next;
        KeyMatch::Regex(compile_regex(&re.0, &re.1)?)
    } else if matches!(chars.get(pos), Some('"') | Some('\'')) {
        let (s, next) = read_quoted(&chars, pos).ok_or("unterminated key")?;
        pos = next;
        KeyMatch::Exact(s)
    } else {
        let s = pos;
        while pos < chars.len()
            && !chars[pos].is_whitespace()
            && !matches!(chars[pos], '=' | '!' | '~' | '^' | '$' | '<' | '>')
            && !(chars[pos] == '*' && chars.get(pos + 1) == Some(&'='))
        {
            pos += 1;
        }
        KeyMatch::Exact(chars[s..pos].iter().collect())
    };
    while pos < chars.len() && chars[pos].is_whitespace() {
        pos += 1;
    }
    // `[key?]` is the other way to write `[?key]`.
    let key = match key {
        KeyMatch::Exact(k)
            if !bool_test && k.len() > 1 && k.ends_with('?') && pos >= chars.len() =>
        {
            bool_test = true;
            KeyMatch::Exact(k[..k.len() - 1].to_string())
        }
        other => other,
    };
    if let KeyMatch::Exact(k) = &key {
        if k.is_empty() {
            return Err("empty tag key".into());
        }
    }
    if bool_test {
        if pos < chars.len() {
            return Err("unsupported boolean test".into());
        }
        return Ok(Test::Tag(key, Op::Bool(!negate)));
    }
    if pos >= chars.len() {
        return Ok(Test::Tag(
            key,
            if negate { Op::Absent } else { Op::Present },
        ));
    }
    if negate {
        return Err("unsupported negated test".into());
    }
    let rest: String = chars[pos..].iter().collect();
    const OPS: &[&str] = &[
        "=~", "!~", "!=", "^=", "$=", "*=", "~=", "<=", ">=", "=", "<", ">",
    ];
    let op = OPS
        .iter()
        .find(|o| rest.starts_with(**o))
        .ok_or_else(|| format!("unknown operator in [{c}]"))?;
    let value_chars: Vec<char> = rest[op.len()..].trim().chars().collect();
    let plain = || -> Result<String, String> {
        if matches!(value_chars.first(), Some('"') | Some('\'')) {
            read_quoted(&value_chars, 0)
                .map(|(s, _)| s)
                .ok_or_else(|| "unterminated value".to_string())
        } else {
            Ok(value_chars.iter().collect())
        }
    };
    let op = match *op {
        "=~" | "!~" => {
            let (re, flags) = if value_chars.first() == Some(&'/') {
                read_regex(&value_chars, 0)?.0
            } else {
                (plain()?, String::new())
            };
            let rx = compile_regex(&re, &flags)?;
            if *op == "=~" {
                Op::Re(rx)
            } else {
                Op::NotRe(rx)
            }
        }
        // `[a=*b]`: the value of tag `b`.
        "=" | "!=" if value_chars.first() == Some(&'*') && value_chars.len() > 1 => {
            let other: String = value_chars[1..].iter().collect();
            let other = other.trim_matches(|c| c == '"' || c == '\'').to_string();
            if *op == "=" {
                Op::EqTag(other)
            } else {
                Op::NeTag(other)
            }
        }
        "=" => Op::Eq(plain()?),
        "!=" => Op::Ne(plain()?),
        "^=" => Op::Prefix(plain()?),
        "$=" => Op::Suffix(plain()?),
        "*=" => Op::Contains(plain()?),
        "~=" => Op::InList(plain()?),
        cmp => {
            let n: f64 = plain()?
                .trim()
                .parse()
                .map_err(|_| format!("[{c}] needs a number"))?;
            Op::Cmp(
                match cmp {
                    "<" => Cmp::Lt,
                    ">" => Cmp::Gt,
                    "<=" => Cmp::Le,
                    _ => Cmp::Ge,
                },
                n,
            )
        }
    };
    if matches!(key, KeyMatch::Regex(_)) && !matches!(op, Op::Eq(_) | Op::Re(_) | Op::Present) {
        return Err("a regular-expression key only works with =, =~ or no operator".into());
    }
    Ok(Test::Tag(key, op))
}

/// A `/regex/flags` at `chars[pos]`; returns `((regex, flags), next)`.
fn read_regex(chars: &[char], pos: usize) -> Result<((String, String), usize), String> {
    let mut i = pos + 1;
    let mut re = String::new();
    let mut class = false;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && i + 1 < chars.len() {
            // `\/` is an escaped delimiter, other escapes belong to the regex.
            if chars[i + 1] == '/' {
                re.push('/');
            } else {
                re.push(c);
                re.push(chars[i + 1]);
            }
            i += 2;
            continue;
        }
        if c == '[' {
            class = true;
        } else if c == ']' {
            class = false;
        } else if c == '/' && !class {
            let mut flags = String::new();
            i += 1;
            while i < chars.len() && chars[i].is_ascii_alphabetic() {
                flags.push(chars[i]);
                i += 1;
            }
            return Ok(((re, flags), i));
        }
        re.push(c);
        i += 1;
    }
    Err("unterminated regular expression".into())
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
}

/// What an expression sees: the object and its tags.
struct Cx<'e> {
    tags: &'e Tags,
    obj: Obj,
    /// `{0.key}` style values from the selector's tests.
    placeholders: &'e [(String, String, String)],
}

impl<'a> Env<'a> {
    fn new(shared: &'a Shared<'a>, set: &'a RuleSet) -> Self {
        Env {
            shared,
            set,
            states: RefCell::new(HashMap::new()),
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
        for &ri in &self.set.by_kind[kind_ix] {
            let rule = &self.set.rules[ri];
            let tags = self.effective_tags(obj);
            let mut hit = None;
            for sel in &rule.selectors {
                if let Some(ph) = self.selector_matches(sel, obj, &tags) {
                    hit = Some(ph);
                    break;
                }
            }
            let Some(ph) = hit else { continue };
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
                    severity: *severity,
                    message,
                    fix: fix.clone(),
                };
                let mut states = self.states.borrow_mut();
                let st = states.get_mut(&obj).expect("state");
                if !st.alerts.iter().any(|a| a.message == alert.message) {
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
    /// does.
    fn selector_matches(
        &self,
        sel: &Selector,
        obj: Obj,
        tags: &Tags,
    ) -> Option<Vec<(String, String, String)>> {
        let last = sel.parts.len() - 1;
        if !self.simple_matches(&sel.parts[last], obj, tags) || !self.chain_matches(sel, last, obj)
        {
            return None;
        }
        Some(placeholders(&sel.parts[last], tags))
    }

    /// The parts before `idx` can be satisfied around `obj`, which matches
    /// part `idx`.
    fn chain_matches(&self, sel: &Selector, idx: usize, obj: Obj) -> bool {
        if idx == 0 {
            return true;
        }
        let link = &sel.links[idx - 1];
        let part = &sel.parts[idx - 1];
        let candidates = match link.kind {
            LinkKind::Child => self.parents_of(obj),
            LinkKind::Parent => self.children_of(obj),
        };
        candidates.into_iter().any(|cand| {
            let Some(base) = self.shared.tags(cand) else {
                return false;
            };
            let linked = match link.kind {
                LinkKind::Child => self.link_ok(cand, obj, &link.tests),
                LinkKind::Parent => self.link_ok(obj, cand, &link.tests),
            };
            linked
                && self.simple_matches(part, cand, base)
                && self.chain_matches(sel, idx - 1, cand)
        })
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
            SubjectKind::Any => true,
            SubjectKind::Node => obj.0 == FeatureKind::Node,
            SubjectKind::Way => obj.0 == FeatureKind::Way,
            SubjectKind::Relation => obj.0 == FeatureKind::Relation,
            SubjectKind::Area => match obj.0 {
                FeatureKind::Way => self.shared.way(obj.1).is_some_and(|w| w.is_closed()),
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

fn tag_test(key: &KeyMatch, op: &Op, tags: &Tags) -> bool {
    match key {
        KeyMatch::Exact(k) => op_matches(op, tags.get(k), tags),
        // `[!/re/]`: no key matches.
        KeyMatch::Regex(re) if matches!(op, Op::Absent) => !tags.keys().any(|k| re.is_match(k)),
        KeyMatch::Regex(re) => tags
            .iter()
            .any(|(k, v)| re.is_match(k) && op_matches(op, Some(v), tags)),
    }
}

fn op_matches(op: &Op, value: Option<&str>, tags: &Tags) -> bool {
    match op {
        Op::Present => value.is_some(),
        Op::Absent => value.is_none(),
        Op::Eq(want) => value == Some(want.as_str()),
        Op::Ne(want) => value != Some(want.as_str()),
        Op::EqTag(other) => value.is_some() && value == tags.get(other),
        Op::NeTag(other) => value != tags.get(other),
        Op::Re(re) => value.is_some_and(|v| re.is_match(v)),
        Op::NotRe(re) => !value.is_some_and(|v| re.is_match(v)),
        Op::Prefix(p) => value.is_some_and(|v| v.starts_with(p.as_str())),
        Op::Suffix(p) => value.is_some_and(|v| v.ends_with(p.as_str())),
        Op::Contains(p) => value.is_some_and(|v| v.contains(p.as_str())),
        Op::InList(p) => value.is_some_and(|v| v.split(';').any(|x| x.trim() == p)),
        Op::Cmp(c, n) => value
            .and_then(|v| v.trim().parse::<f64>().ok())
            .is_some_and(|v| match c {
                Cmp::Lt => v < *n,
                Cmp::Gt => v > *n,
                Cmp::Le => v <= *n,
                Cmp::Ge => v >= *n,
            }),
        Op::Bool(want) => {
            let yes = value.is_some_and(|v| Val::Str(v.to_string()).truthy());
            yes == *want
        }
    }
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
                    _ => Val::Str(format!("{}{}", x.text(), y.text())),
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
        "concat" => Val::Str((0..args.len()).map(text).collect()),
        "tr" => {
            // `tr("... {0} ...", a, b)`: the arguments fill the holes.
            let mut s = text(0);
            for i in 1..args.len() {
                s = s.replace(&format!("{{{}}}", i - 1), &text(i));
            }
            Val::Str(s)
        }
        "eval" => match args.first() {
            // `eval("expression text")`.
            Some(Expr::Str(src)) => match parse_expr(src) {
                Ok(inner) => eval(&inner, cx, env),
                Err(_) => Val::Str(src.clone()),
            },
            _ => a(0),
        },
        "regexp_test" | "regexp_match" => {
            let flags = text(2);
            match cached_regex(&text(0), &flags) {
                Some(re) => Val::Bool(re.is_match(&text(1))),
                None => Val::Bool(false),
            }
        }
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
        "replace" => Val::Str(text(0).replace(&text(1), &text(2))),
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
        for &obj in &subjects {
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
                    });
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests;
