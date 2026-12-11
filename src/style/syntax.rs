//! The MapCSS front end shared by the drawing stylesheet
//! ([`super::mapcss`]) and the validator rule files
//! ([`crate::validator::rules`]): selectors (types, tag tests, pseudo-classes,
//! classes, zoom ranges, child/parent links) and the expression language.
//!
//! This module only parses. It produces a general syntax tree and the pure
//! tag tests that go with it ([`tag_test`]); each consumer decides what it
//! can use. The stylesheet lowers a single simple selector into its compiled,
//! signature-cached matcher (so the render path keeps its own fast
//! representation), and the validator evaluates the full tree.
//!
//! What a consumer cannot use is reported as [`SelErr::unsupported`]; a
//! malformed selector is a plain error.

use regex::Regex;

use crate::tags::Tags;

/// A selector or expression that could not be parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelErr {
    pub message: String,
    /// The syntax is valid but this implementation does not support it.
    pub unsupported: bool,
}

impl SelErr {
    pub fn invalid(message: impl Into<String>) -> Self {
        SelErr {
            message: message.into(),
            unsupported: false,
        }
    }

    pub fn unsupported(message: impl Into<String>) -> Self {
        SelErr {
            message: message.into(),
            unsupported: true,
        }
    }
}

impl From<String> for SelErr {
    fn from(message: String) -> Self {
        SelErr::invalid(message)
    }
}

impl From<&str> for SelErr {
    fn from(message: &str) -> Self {
        SelErr::invalid(message)
    }
}

impl From<SelErr> for String {
    fn from(e: SelErr) -> Self {
        e.message
    }
}

type Res<T> = Result<T, SelErr>;

/// The longest selector text parsed (characters).
pub const MAX_SELECTOR_CHARS: usize = 8 * 1024;
/// The most parts (`a > b > c ...`) one selector may chain.
pub const MAX_SELECTOR_PARTS: usize = 16;
/// The most tokens in one expression.
pub const MAX_EXPR_TOKENS: usize = 4096;
/// The deepest nesting of parentheses, calls and prefix operators in an
/// expression.
pub const MAX_EXPR_DEPTH: usize = 48;
/// Compiled-regex size limits, in bytes (the engine's own defaults are far
/// larger).
pub const REGEX_SIZE_LIMIT: usize = 1 << 20;
pub const REGEX_DFA_LIMIT: usize = 2 << 20;
pub const REGEX_NEST_LIMIT: u32 = 64;

// ------------------------------------------------------------ the tree

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubjectKind {
    Any,
    Node,
    Way,
    Relation,
    Area,
    /// `canvas`: the map background (drawing only).
    Canvas,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pseudo {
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
    /// `:in-relation` (drawing): a member of any relation.
    InRelation,
    Always,
    Never,
}

#[derive(Debug)]
pub struct Simple {
    pub kind: SubjectKind,
    pub tests: Vec<Test>,
    /// `(pseudo-class, negated)`.
    pub pseudo: Vec<(Pseudo, bool)>,
    /// `(class, negated)`.
    pub classes: Vec<(String, bool)>,
    /// `|z12-16` as `(min, max)`, open ends `i32::MIN` / `i32::MAX`.
    pub zoom: Option<(i32, i32)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkKind {
    /// `A > B`: B (the later part) is a child of A.
    Child,
    /// `A < B`: A is a child of B.
    Parent,
    /// `A ⧉ B`: the two geometries intersect.
    Intersects,
    /// `A ∈ B` and `A ⊆ B`: A lies within B.
    Within,
    /// `A ⊇ B`: B lies within A.
    Contains,
    /// `A ⊈ B`: A does not lie within B.
    NotWithin,
    /// `A ⊉ B`: B does not lie within A.
    NotContains,
}

impl LinkKind {
    /// A geometric relation (`⧉ ∈ ⊆ ⊇ ⊈ ⊉`), as opposed to a parent/child
    /// link.
    pub fn is_spatial(self) -> bool {
        !matches!(self, LinkKind::Child | LinkKind::Parent)
    }
}

#[derive(Debug)]
pub struct Link {
    pub kind: LinkKind,
    pub tests: Vec<Test>,
}

#[derive(Debug)]
pub struct Selector {
    pub parts: Vec<Simple>,
    /// `links[i]` joins `parts[i]` and `parts[i + 1]`. The last part is the
    /// subject.
    pub links: Vec<Link>,
}

#[derive(Debug, Clone)]
pub enum KeyMatch {
    Exact(String),
    Regex(Regex),
}

#[derive(Debug, Clone)]
pub enum Op {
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
pub enum Cmp {
    Lt,
    Gt,
    Le,
    Ge,
}

#[derive(Debug)]
pub enum Test {
    Tag(KeyMatch, Op),
    Expr(Expr),
}

#[derive(Debug, Clone)]
pub enum Expr {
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
pub enum BinOp {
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
    "tag_regex",
    "uniq_list",
    "join_list",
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
    "parent_tag",
    "parent_tags",
    "split",
    "siunit_length",
    "areasize",
    "waylength",
    "URL_decode",
    "round",
    "println",
];

// ------------------------------------------------------- tag tests

/// Whether `tags` satisfy a tag test.
pub fn tag_test(key: &KeyMatch, op: &Op, tags: &Tags) -> bool {
    match key {
        KeyMatch::Exact(k) => op_matches(op, tags.get(k), tags),
        // `[!/re/]`: no key matches.
        KeyMatch::Regex(re) if matches!(op, Op::Absent) => !tags.keys().any(|k| re.is_match(k)),
        // `[/k/!~/v/]` is the negation of `[/k/=~/v/]` (as in JOSM): no tag
        // has a matching key and a matching value.
        KeyMatch::Regex(re) if matches!(op, Op::NotRe(_)) => {
            let Op::NotRe(vre) = op else { unreachable!() };
            !tags.iter().any(|(k, v)| re.is_match(k) && vre.is_match(v))
        }
        // `[/k/!=v]` and `[/k/!=*other]` likewise: no tag with a matching
        // key has that value.
        KeyMatch::Regex(re) if matches!(op, Op::Ne(_) | Op::NeTag(_)) => {
            !tags.iter().any(|(k, v)| {
                re.is_match(k)
                    && match op {
                        Op::Ne(want) => v == want,
                        Op::NeTag(other) => tags.get(other) == Some(v.as_str()),
                        _ => false,
                    }
            })
        }
        KeyMatch::Regex(re) => tags
            .iter()
            .any(|(k, v)| re.is_match(k) && op_matches(op, Some(v), tags)),
    }
}

/// Whether a tag's value (`None` when the key is absent) satisfies `op`.
pub fn op_matches(op: &Op, value: Option<&str>, tags: &Tags) -> bool {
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
            let yes = value.is_some_and(truthy_text);
            yes == *want
        }
    }
}

/// `true`, `yes` and `1` read as true.
pub fn truthy_text(s: &str) -> bool {
    matches!(s.trim().to_ascii_lowercase().as_str(), "true" | "yes" | "1")
}

// ------------------------------------------------------ text scanning

/// Byte index of the first char of `stops` outside quotes, brackets and
/// parentheses (and not escaped), or the length of `s`.
pub fn find_top_str(s: &str, stops: &[char]) -> usize {
    let mut quote: Option<char> = None;
    let mut depth = 0i32;
    let mut it = s.char_indices();
    while let Some((i, c)) = it.next() {
        if let Some(q) = quote {
            if c == '\\' {
                it.next();
            } else if c == q {
                quote = None;
            }
        } else if c == '"' || c == '\'' {
            quote = Some(c);
        } else if c == '\\' {
            it.next();
        } else if depth == 0 && stops.contains(&c) {
            return i;
        } else if c == '[' || c == '(' {
            depth += 1;
        } else if c == ']' || c == ')' {
            depth -= 1;
        }
    }
    s.len()
}

/// [`find_top_str`] over chars, from index `from`; returns an index into
/// `chars`.
pub fn find_top(chars: &[char], from: usize, stops: &[char]) -> usize {
    let mut quote: Option<char> = None;
    let mut depth = 0i32;
    let mut i = from;
    while i < chars.len() {
        let c = chars[i];
        if let Some(q) = quote {
            if c == '\\' {
                i += 1;
            } else if c == q {
                quote = None;
            }
        } else if c == '"' || c == '\'' {
            quote = Some(c);
        } else if c == '\\' {
            i += 1;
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

/// Read a quoted string starting at `chars[start]`; returns it unescaped and
/// the index after the closing quote.
pub fn read_quoted(chars: &[char], start: usize) -> Option<(String, usize)> {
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

pub fn compile_regex(re: &str, flags: &str) -> Res<Regex> {
    let mut pattern = String::new();
    if flags.contains('i') {
        pattern.push_str("(?i)");
    }
    pattern.push_str(re);
    if pattern.len() > MAX_SELECTOR_CHARS {
        return Err(SelErr::unsupported("regular expression is too long"));
    }
    regex::RegexBuilder::new(&pattern)
        .size_limit(REGEX_SIZE_LIMIT)
        .dfa_size_limit(REGEX_DFA_LIMIT)
        .nest_limit(REGEX_NEST_LIMIT)
        .build()
        .map_err(|_| SelErr::unsupported(format!("regular expression /{re}/ is not supported")))
}

// ----------------------------------------------------------- expressions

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

fn tokenize(src: &str) -> Res<Vec<Tok>> {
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

struct ExprParser {
    toks: Vec<Tok>,
    pos: usize,
    /// Current nesting, capped at [`MAX_EXPR_DEPTH`].
    depth: usize,
}

pub fn parse_expr(src: &str) -> Res<Expr> {
    let toks = tokenize(src)?;
    if toks.len() > MAX_EXPR_TOKENS {
        return Err(SelErr::unsupported(format!(
            "expression has more than {MAX_EXPR_TOKENS} tokens"
        )));
    }
    let mut p = ExprParser {
        toks,
        pos: 0,
        depth: 0,
    };
    let e = p.cond()?;
    if p.pos != p.toks.len() {
        return Err(SelErr::invalid(format!(
            "unexpected '{:?}' in expression",
            p.toks[p.pos]
        )));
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

    /// Enter one nesting level, or fail past [`MAX_EXPR_DEPTH`].
    fn descend<T>(&mut self, f: impl FnOnce(&mut Self) -> Res<T>) -> Res<T> {
        if self.depth >= MAX_EXPR_DEPTH {
            return Err(SelErr::unsupported(format!(
                "expression nested deeper than {MAX_EXPR_DEPTH}"
            )));
        }
        self.depth += 1;
        let r = f(self);
        self.depth -= 1;
        r
    }

    fn cond(&mut self) -> Res<Expr> {
        self.descend(Self::cond_inner)
    }

    fn cond_inner(&mut self) -> Res<Expr> {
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

    fn binary(&mut self, level: usize) -> Res<Expr> {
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

    fn unary(&mut self) -> Res<Expr> {
        if self.eat("!") {
            return Ok(Expr::Not(Box::new(self.descend(Self::unary)?)));
        }
        if self.eat("-") {
            return Ok(Expr::Neg(Box::new(self.descend(Self::unary)?)));
        }
        self.primary()
    }

    fn primary(&mut self) -> Res<Expr> {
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
                        return Err(SelErr::unsupported(format!(
                            "function {name}() is not supported"
                        )));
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
            t => Err(SelErr::invalid(format!("unexpected {t:?}"))),
        }
    }
}

/// Parse-time checks of a call: a literal regular expression must compile.
fn check_call(name: &str, args: &[Expr]) -> Res<()> {
    if matches!(name, "regexp_test" | "regexp_match") {
        if let Some(Expr::Str(re)) = args.first() {
            compile_regex(re, "")?;
        }
    }
    Ok(())
}

// ------------------------------------------------------------ selectors

/// Parse one selector (no `,` list): `way[highway]:closed`, `relation >
/// way`, ... `Ok(None)` for a subject that carries nothing for either
/// consumer (`meta`, `setting`).
pub fn parse_selector(text: &str) -> Res<Option<Selector>> {
    let chars: Vec<char> = text.trim().chars().collect();
    if chars.len() > MAX_SELECTOR_CHARS {
        return Err(SelErr::unsupported(format!(
            "selector longer than {MAX_SELECTOR_CHARS} characters"
        )));
    }
    let mut pos = 0;
    let mut parts = Vec::new();
    let mut links = Vec::new();
    let mut ignored = false;
    loop {
        if parts.len() >= MAX_SELECTOR_PARTS {
            return Err(SelErr::unsupported(format!(
                "selector chains more than {MAX_SELECTOR_PARTS} parts"
            )));
        }
        let (simple, next) = parse_simple(&chars, pos)?;
        // Every part must consume input: a character that cannot start one
        // (a stray quote or slash) is an error, never an empty part.
        if next == pos {
            let c = chars
                .get(pos)
                .map_or("end of text".to_string(), |c| format!("'{c}'"));
            return Err(SelErr::invalid(format!("unexpected {c} in selector")));
        }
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
            '⧉' => Some(LinkKind::Intersects),
            '∈' | '⊆' => Some(LinkKind::Within),
            '⊇' => Some(LinkKind::Contains),
            '⊈' => Some(LinkKind::NotWithin),
            '⊉' => Some(LinkKind::NotContains),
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
fn read_bracket(chars: &[char], pos: usize) -> Res<(String, usize)> {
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

/// One selector part. `None` for subjects (`meta`, `setting`) that carry
/// nothing.
fn parse_simple(chars: &[char], mut pos: usize) -> Res<(Option<Simple>, usize)> {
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
            "canvas" => Some(SubjectKind::Canvas),
            "meta" | "setting" => None,
            other => {
                return Err(SelErr::unsupported(format!(
                    "unknown selector type '{other}'"
                )))
            }
        }
    };
    let mut simple = Simple {
        kind: kind.unwrap_or(SubjectKind::Any),
        tests: Vec::new(),
        pseudo: Vec::new(),
        classes: Vec::new(),
        zoom: None,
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
                pos += 1;
                let (zoom, next) = parse_zoom(chars, pos)?;
                simple.zoom = Some(zoom);
                pos = next;
            }
            _ => break,
        }
    }
    if kind.is_none() {
        return Ok((None, pos));
    }
    Ok((Some(simple), pos))
}

/// The part of a zoom selector after `|`: `z12`, `z12-`, `z-14`, `z12-16`.
fn parse_zoom(chars: &[char], mut pos: usize) -> Res<((i32, i32), usize)> {
    if chars.get(pos) != Some(&'z') {
        return Err("expected 'z' in zoom selector".into());
    }
    pos += 1;
    let uint = |pos: &mut usize| -> Option<i32> {
        let s = *pos;
        while chars.get(*pos).is_some_and(|c| c.is_ascii_digit()) {
            *pos += 1;
        }
        chars[s..*pos].iter().collect::<String>().parse().ok()
    };
    let min = uint(&mut pos);
    let (min, max) = if chars.get(pos) == Some(&'-') {
        pos += 1;
        (min, uint(&mut pos))
    } else {
        match min {
            Some(m) => (Some(m), Some(m)),
            None => return Err("expected zoom level after 'z'".into()),
        }
    };
    let range = (min.unwrap_or(i32::MIN), max.unwrap_or(i32::MAX));
    if range.0 > range.1 {
        return Err("empty zoom range".into());
    }
    Ok((range, pos))
}

fn pseudo_of(name: &str) -> Res<Pseudo> {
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
        "in-relation" => Pseudo::InRelation,
        "in-downloaded-area" | "completely_downloaded" => Pseudo::Always,
        "selected" | "highlighted" => Pseudo::Never,
        other => {
            return Err(SelErr::unsupported(format!(
                "pseudo-class ':{other}' is not supported"
            )))
        }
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

pub fn parse_test(content: &str) -> Res<Test> {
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
            return Err(SelErr::unsupported("unsupported boolean test"));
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
        return Err(SelErr::unsupported("unsupported negated test"));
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
    let plain = || -> Res<String> {
        if matches!(value_chars.first(), Some('"') | Some('\'')) {
            read_quoted(&value_chars, 0)
                .map(|(s, _)| s)
                .ok_or_else(|| SelErr::invalid("unterminated value"))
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
                .map_err(|_| SelErr::unsupported(format!("[{c}] needs a number")))?;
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
    Ok(Test::Tag(key, op))
}

/// A `/regex/flags` at `chars[pos]`; returns `((regex, flags), next)`.
fn read_regex(chars: &[char], pos: usize) -> Res<((String, String), usize)> {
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
