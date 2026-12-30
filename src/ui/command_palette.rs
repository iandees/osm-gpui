//! The command palette (Cmd/Ctrl-Shift-P): a modal with one search field
//! that finds, in one list:
//!
//! * a typed or pasted position (`40.44, -79.98`, `40°26'N 79°58'W`, a map
//!   link), to go to (see [`crate::coord_parse`]);
//! * a tag query (`highway=`, `amenity=cafe type:node`), run as Find over
//!   the active layer (see [`crate::search`]);
//! * every command the menus offer (modes included);
//! * presets, applied to the one selected feature or added as a point at the
//!   map centre;
//! * places, from a geocoding service, when that is turned on.
//!
//! View › Go to Place… opens it in place mode ([`PaletteOptions::places_only`]):
//! only positions and places are listed, so the text typed and Enter search
//! for a place straight away. The search is still only sent on Enter.
//!
//! Commands and presets are ranked together by [`fuzzy_score`]; a position
//! and a tag query lead the list, a plain word's Find and places follow it.
//! Enter picks the highlighted row (the first, unless the arrows moved it).
//!
//! The dialog never runs anything itself: it hands the choice back as a
//! [`PaletteEvent`] and the host acts once the palette is gone. Find counts
//! and places depend on the host's state, so the palette reports each query
//! change ([`PaletteEvent::QueryChanged`]) and the host answers with
//! [`CommandPalette::set_find_count`] and [`CommandPalette::set_places`].

use gpui::{
    div, prelude::*, px, Action, App, Context, Entity, EventEmitter, FocusHandle, Focusable,
    KeyDownEvent, ScrollHandle, SharedString, Subscription, Window,
};
use gpui_component::{
    input::{Input, InputEvent, InputState},
    label::Label,
    v_flex, ActiveTheme as _,
};

use crate::coord_parse::ParsedPosition;
use crate::coordinates::GeoBounds;
use crate::geocode::Place;
use crate::preset_translations::PresetTranslations;
use crate::presets::{Geometry, PresetIndex};
use crate::ui::modal;
use crate::ui::style;
use crate::{tr, tr_count};

/// Most rows drawn at once; typing narrows the list well below this.
const MAX_ROWS: usize = 100;
/// Most preset rows listed for one query.
const MAX_PRESETS: usize = 6;
/// Taken off a preset's score so that, at an equal match, commands lead.
const PRESET_PENALTY: i32 = 10;

/// One command the palette can run.
pub struct PaletteEntry {
    /// The full menu path, e.g. "Edit › Find…". Matched against the query
    /// and shown as the row's text.
    pub path: SharedString,
    /// The key combination bound to the action, if any, ready to display.
    pub shortcut: Option<SharedString>,
    /// A checkable menu item that is currently on.
    pub checked: bool,
    /// The menu shows the item greyed out; the palette lists but won't run it.
    pub disabled: bool,
    pub action: Box<dyn Action>,
}

/// What picking a preset row does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresetMode {
    /// Change the selected features to the preset.
    Apply,
    /// Add a new point with the preset's tags at the map centre.
    Add,
}

/// Which presets the palette offers, and what picking one does.
#[derive(Debug, Clone, PartialEq)]
pub struct PresetScope {
    pub mode: PresetMode,
    /// Presets for any of these geometries, best first.
    pub geometries: Vec<Geometry>,
    /// Each selected feature's candidate geometries; a preset must fit all
    /// of them (see [`crate::presets::fits_all`]). Empty when adding.
    pub required: Vec<Vec<Geometry>>,
}

/// What the palette may offer besides commands and positions.
#[derive(Debug, Clone, Default)]
pub struct PaletteOptions {
    /// `None`: no preset rows (nowhere to apply or add one).
    pub presets: Option<PresetScope>,
    /// A data layer is active, so tag queries can be run.
    pub find: bool,
    /// The host name of the place search service, shown on the "Search
    /// places" row so it is clear where the text would go. `None`: no such
    /// row.
    pub place_service: Option<SharedString>,
    /// Go to Place: list only a position or the place search for the text
    /// (no commands, presets or Find), so Enter searches straight away.
    pub places_only: bool,
}

pub enum PaletteEvent {
    /// Run `action` (picked by `path`, which the host remembers as recent).
    Run {
        action: Box<dyn Action>,
        path: SharedString,
    },
    /// Move the map to a position or place.
    GoTo {
        lat: f64,
        lon: f64,
        zoom: Option<f64>,
        /// A place's extent, to fit in view instead of keeping the zoom.
        bounds: Option<GeoBounds>,
    },
    /// Select what the Find query `query` matches in the active layer.
    Find {
        query: String,
    },
    /// Look `query` up as a place (the user picked "Search places"). The
    /// palette stays open; the host answers with
    /// [`CommandPalette::set_places`].
    SearchPlaces {
        query: String,
    },
    /// Open the OSM wiki page at `url`.
    OpenWiki {
        url: String,
    },
    /// Apply or add the preset `id`.
    Preset {
        id: String,
        mode: PresetMode,
    },
    /// The search text changed; the palette stays open. The host may answer
    /// with [`CommandPalette::set_find_count`] / [`CommandPalette::set_places`].
    QueryChanged {
        query: String,
    },
    Cancelled,
}

/// How well `query` matches `text`, or `None` when it does not: every query
/// character must appear in `text`, in order, ignoring case and spaces.
/// Higher is better; a run of consecutive characters and characters that
/// start a word score extra, and gaps between characters cost a little.
pub fn fuzzy_score(query: &str, text: &str) -> Option<i32> {
    let text: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();
    let mut score = 0i32;
    let mut pos = 0usize;
    let mut last: Option<usize> = None;
    for q in query
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
    {
        let found = (pos..text.len()).find(|&i| text[i] == q)?;
        let word_start = found == 0 || !text[found - 1].is_alphanumeric();
        if word_start {
            score += 8;
        }
        match last {
            Some(l) if found == l + 1 => score += 6,
            Some(l) => score -= (found - l - 1).min(5) as i32,
            None => score -= (found as i32).min(5),
        }
        score += 1;
        last = Some(found);
        pos = found + 1;
    }
    Some(score)
}

/// [`fuzzy_score`] of the whole path, plus a bonus when the query is the
/// command's own name (the last path segment) or starts it, and a small
/// penalty for long names, so "add" ranks "Mode › Add" above "Tools › Add to
/// Relation…".
fn rank(query: &str, path: &str) -> Option<i32> {
    let base = fuzzy_score(query, path)?;
    let name = path.rsplit(" › ").next().unwrap_or(path).to_lowercase();
    let name: String = name.chars().filter(|c| !c.is_whitespace()).collect();
    let q: String = query
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let bonus = if name == q {
        40
    } else if name.starts_with(&q) {
        20
    } else {
        0
    };
    Some(base + bonus - (name.chars().count() as i32 / 4))
}

/// The indices of `entries` to list for `query`, best first. An empty query
/// lists the `recent` paths (newest first) and then everything else in menu
/// order; otherwise matches are ordered by score, menu order breaking ties.
pub fn filter_entries(
    entries: &[PaletteEntry],
    query: &str,
    recent: &[SharedString],
) -> Vec<usize> {
    scored_entries(entries, query, recent)
        .into_iter()
        .map(|(_, i)| i)
        .collect()
}

/// [`filter_entries`] with each match's score (0 for an empty query).
fn scored_entries(
    entries: &[PaletteEntry],
    query: &str,
    recent: &[SharedString],
) -> Vec<(i32, usize)> {
    if query.trim().is_empty() {
        let mut out: Vec<usize> = recent
            .iter()
            .filter_map(|r| entries.iter().position(|e| &e.path == r))
            .collect();
        out.dedup();
        for i in 0..entries.len() {
            if !out.contains(&i) {
                out.push(i);
            }
        }
        return out.into_iter().map(|i| (0, i)).collect();
    }
    let mut scored: Vec<(i32, usize)> = entries
        .iter()
        .enumerate()
        .filter_map(|(i, e)| rank(query, &e.path).map(|s| (s, i)))
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored
}

/// Whether `query` is written as a tag query rather than a plain word: it
/// uses an operator (`=`, `~`, `key:value`), quotes, grouping or negation.
/// Such a query's Find row leads the list; a plain word's follows it.
pub fn looks_like_tag_query(query: &str) -> bool {
    let q = query.trim();
    q.contains(['=', '~', '"', '(', ':'])
        || q.starts_with('-')
        || q.split_whitespace()
            .any(|w| w == "OR" || w == "|" || w == "NOT")
}

/// The key and value (`None` for `*`) of a plain `key=value` query, for the
/// wiki row. Anything fancier (quotes, grouping, spaces) is not a tag name.
pub fn parse_wiki_tag(query: &str) -> Option<(String, Option<String>)> {
    let (key, value) = query.trim().split_once('=')?;
    let plain = |s: &str| {
        !s.is_empty()
            && !s.contains(|c: char| c.is_whitespace() || matches!(c, '=' | '~' | '"' | '(' | ')'))
    };
    if !plain(key) || !plain(value) {
        return None;
    }
    Some((key.to_string(), (value != "*").then(|| value.to_string())))
}

/// One row of the list.
#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    /// `entries[i]`.
    Command(usize),
    GoTo(ParsedPosition),
    /// Run `query` as Find; `count` is the match count, once the host says.
    Find {
        query: String,
        count: Option<usize>,
        /// Written as a tag query (so it leads the list).
        tag_like: bool,
    },
    Preset {
        id: String,
        name: SharedString,
    },
    /// Open the OSM wiki page of the tag (or key, when `value` is `None`)
    /// the query names.
    Wiki {
        key: String,
        value: Option<String>,
    },
    /// Look the text up as a place: nothing is sent until this is picked.
    SearchPlaces {
        query: String,
    },
    /// `places[i]`.
    Place(usize),
}

/// What the rows are built from, besides the query.
pub struct RowSources<'a> {
    pub entries: &'a [PaletteEntry],
    pub recent: &'a [SharedString],
    pub options: &'a PaletteOptions,
    pub presets: &'a PresetIndex,
    pub translations: Option<&'a PresetTranslations>,
    /// The host's match count for the Find query `.0`.
    pub find_count: Option<(&'a str, Option<usize>)>,
    pub places: PlaceState<'a>,
}

/// Where a place search for the current text stands.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PlaceState<'a> {
    /// Not asked for: offer the "Search places" row.
    NotSearched,
    Searching,
    Found(&'a [Place]),
}

/// The rows to list for `query`, in order. An empty query lists commands
/// only (recent ones first). Otherwise: a position, then a tag query's Find,
/// then commands and presets ranked together, then a plain word's Find (only
/// once it is known to match something), then the places found, or a row
/// to search for them. In place mode ([`PaletteOptions::places_only`]) only
/// the position, or the place search and its places, are listed.
pub fn build_rows(query: &str, src: &RowSources<'_>) -> Vec<Row> {
    let q = query.trim();
    if src.options.places_only {
        return place_rows(q, crate::coord_parse::parse(q), src);
    }
    let commands = scored_entries(src.entries, q, src.recent);
    if q.is_empty() {
        return commands.into_iter().map(|(_, i)| Row::Command(i)).collect();
    }
    let mut rows = Vec::new();

    let position = crate::coord_parse::parse(q);
    if let Some(p) = position {
        rows.push(Row::GoTo(p));
    }

    let find =
        (src.options.find && position.is_none() && crate::search::parse(q).is_ok()).then(|| {
            let count = src
                .find_count
                .filter(|(fq, _)| *fq == q)
                .and_then(|(_, c)| c);
            Row::Find {
                query: q.to_string(),
                count,
                tag_like: looks_like_tag_query(q),
            }
        });
    let (lead_find, trail_find) = match find {
        Some(row @ Row::Find { tag_like: true, .. }) => (Some(row), None),
        Some(row @ Row::Find { count: Some(n), .. }) if n > 0 => (None, Some(row)),
        _ => (None, None),
    };
    rows.extend(lead_find);
    if src.options.find && position.is_none() {
        if let Some((key, value)) = parse_wiki_tag(q) {
            rows.push(Row::Wiki { key, value });
        }
    }

    // Commands and presets, merged by score (commands first at a tie).
    let mut ranked: Vec<(i32, usize, Row)> = commands
        .into_iter()
        .map(|(s, i)| (s, 0, Row::Command(i)))
        .collect();
    if let Some(scope) = &src.options.presets {
        let mut presets: Vec<(i32, usize, Row)> = src
            .presets
            // Uncapped here: the cap applies to what fits the selection.
            .search_geometries_in(src.translations, q, &scope.geometries, usize::MAX)
            .into_iter()
            .filter(|p| crate::presets::fits_all(p, &scope.required))
            .enumerate()
            .map(|(order, p)| {
                let name = p.display_name(src.translations);
                let score = rank(q, name).unwrap_or(0) - PRESET_PENALTY;
                (
                    score,
                    1 + order,
                    Row::Preset {
                        id: p.id.clone(),
                        name: name.to_string().into(),
                    },
                )
            })
            .collect();
        presets.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        presets.truncate(MAX_PRESETS);
        ranked.extend(presets);
    }
    // Stable: commands keep their own order among equal scores.
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then((a.1 > 0).cmp(&(b.1 > 0))));
    rows.extend(ranked.into_iter().map(|(_, _, row)| row));

    rows.extend(trail_find);
    if position.is_none() {
        rows.extend(place_rows(q, None, src));
    }
    rows
}

/// The rows for `q` as a place: `position` when it is one, else the row to
/// search for it (until searched) or the places found.
fn place_rows(q: &str, position: Option<ParsedPosition>, src: &RowSources<'_>) -> Vec<Row> {
    if let Some(p) = position {
        return vec![Row::GoTo(p)];
    }
    let searchable =
        src.options.place_service.is_some() && crate::geocode::query_to_send(q).is_some();
    if !searchable {
        return Vec::new();
    }
    match src.places {
        PlaceState::NotSearched => vec![Row::SearchPlaces {
            query: q.to_string(),
        }],
        PlaceState::Searching => Vec::new(),
        PlaceState::Found(places) => (0..places.len()).map(Row::Place).collect(),
    }
}

pub struct CommandPalette {
    entries: Vec<PaletteEntry>,
    recent: Vec<SharedString>,
    options: PaletteOptions,
    query: Entity<InputState>,
    rows: Vec<Row>,
    /// Position within `rows` of the highlighted row.
    selected: usize,
    /// The host's match count for a Find query.
    find_count: Option<(String, Option<usize>)>,
    /// The text a place search was asked for, and its places (`None`
    /// while the search runs). Only shown while the text is still that.
    places_query: String,
    places: Option<Vec<Place>>,
    /// The query text the list was last built for. The input also reports
    /// a change when its text stays the same (Enter, a space in some
    /// layouts); those must not count as new text, or the host would drop
    /// the place search Enter just asked for.
    last_text: String,
    scroll: ScrollHandle,
    focus_handle: FocusHandle,
    _subscription: Subscription,
}

impl EventEmitter<PaletteEvent> for CommandPalette {}

impl CommandPalette {
    /// A palette of `entries` (and positions), with nothing else to offer.
    pub fn new(
        entries: Vec<PaletteEntry>,
        recent: Vec<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_with(entries, recent, PaletteOptions::default(), window, cx)
    }

    pub fn new_with(
        entries: Vec<PaletteEntry>,
        recent: Vec<SharedString>,
        options: PaletteOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = if options.places_only {
            tr!("dialog.palette.place_placeholder")
        } else {
            tr!("dialog.palette.placeholder")
        };
        let query = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        query.update(cx, |state, cx| state.focus(window, cx));
        let subscription = cx.subscribe(&query, |this, _input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.refilter(cx);
            }
        });
        let mut this = Self {
            entries,
            recent,
            options,
            query,
            rows: Vec::new(),
            selected: 0,
            find_count: None,
            places_query: String::new(),
            places: None,
            last_text: String::new(),
            scroll: ScrollHandle::new(),
            focus_handle: cx.focus_handle(),
            _subscription: subscription,
        };
        this.rebuild("", false);
        this
    }

    pub fn query_text(&self, cx: &App) -> String {
        self.query.read(cx).value().to_string()
    }

    /// Replace the query text (and the list with it).
    pub fn set_query(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.query.update(cx, |state, cx| {
            state.set_value(text.to_string(), window, cx)
        });
        self.refilter(cx);
    }

    /// The text of the rows listed now, best match first: a command's path,
    /// a preset's or place's name, a position or a Find query.
    pub fn shown_paths(&self) -> Vec<SharedString> {
        self.rows.iter().map(|r| self.row_label(r)).collect()
    }

    pub fn selected_path(&self) -> Option<SharedString> {
        self.rows.get(self.selected).map(|r| self.row_label(r))
    }

    /// The rows listed now.
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// The host's answer to [`PaletteEvent::QueryChanged`]: `query` (as sent)
    /// matches `count` features. Ignored if the text has changed since.
    pub fn set_find_count(&mut self, query: &str, count: Option<usize>, cx: &mut Context<Self>) {
        self.find_count = Some((query.trim().to_string(), count));
        let text = self.query_text(cx);
        self.rebuild(&text, true);
        cx.notify();
    }

    /// The places found for `query` (from a search the user asked for, or
    /// the host's cache). The first place is highlighted, so Enter goes
    /// there. Ignored if the text has changed since.
    pub fn set_places(&mut self, query: &str, places: Vec<Place>, cx: &mut Context<Self>) {
        let text = self.query_text(cx);
        if text.trim() != query.trim() {
            return;
        }
        self.places_query = query.trim().to_string();
        self.places = Some(places);
        self.rebuild(&text, true);
        if let Some(first) = self.rows.iter().position(|r| matches!(r, Row::Place(_))) {
            self.selected = first;
            self.scroll.scroll_to_item(first);
        }
        cx.notify();
    }

    /// Where a place search for `q` stands.
    fn place_state(&self, q: &str) -> PlaceState<'_> {
        if self.places_query != q {
            return PlaceState::NotSearched;
        }
        match &self.places {
            None => PlaceState::Searching,
            Some(places) => PlaceState::Found(places),
        }
    }

    /// A search was asked for but its answer has not come.
    fn places_searching(&self, cx: &App) -> bool {
        self.place_state(self.query_text(cx).trim()) == PlaceState::Searching
    }

    /// Whether a search for the current text found nothing.
    fn places_none_found(&self, cx: &App) -> bool {
        matches!(self.place_state(self.query_text(cx).trim()), PlaceState::Found(p) if p.is_empty())
    }

    fn row_label(&self, row: &Row) -> SharedString {
        match row {
            Row::Command(i) => self.entries[*i].path.clone(),
            Row::GoTo(p) => tr!(
                "dialog.palette.go_to",
                position = format!("{:.6}, {:.6}", p.lat, p.lon)
            ),
            Row::Find { query, .. } => tr!("dialog.palette.find", query = query.clone()),
            Row::Preset { name, .. } => match self.options.presets.as_ref().map(|s| s.mode) {
                Some(PresetMode::Add) => tr!("dialog.palette.preset_add", name = name.clone()),
                _ => tr!("dialog.palette.preset_apply", name = name.clone()),
            },
            Row::SearchPlaces { query } => {
                tr!("dialog.palette.search_places", query = query.clone())
            }
            Row::Wiki { key, value } => tr!(
                "dialog.palette.wiki",
                tag = match value {
                    Some(v) => format!("{key}={v}"),
                    None => key.clone(),
                }
            ),
            Row::Place(i) => self
                .places
                .as_ref()
                .and_then(|p| p.get(*i))
                .map(|p| p.name.clone().into())
                .unwrap_or_default(),
        }
    }

    /// The muted text at a row's right: a command's shortcut, else what kind
    /// of row it is.
    fn row_hint(&self, row: &Row) -> Option<SharedString> {
        match row {
            Row::Command(i) => self.entries[*i].shortcut.clone(),
            Row::GoTo(_) => Some(tr!("dialog.palette.kind.position")),
            Row::Find { count, .. } => Some(match count {
                Some(0) => tr!("dialog.find.no_matches"),
                Some(n) => tr_count!("dialog.find.matches", *n),
                None => tr!("dialog.palette.kind.find"),
            }),
            // A preset from an imported JOSM file says which file.
            Row::Preset { id, .. } => Some(
                crate::presets::preset_index()
                    .get(id)
                    .and_then(|p| p.source.clone())
                    .map(SharedString::from)
                    .unwrap_or_else(|| tr!("dialog.palette.kind.preset")),
            ),
            Row::Place(_) => Some(tr!("dialog.palette.kind.place")),
            Row::Wiki { .. } => Some(tr!("dialog.palette.kind.wiki")),
            Row::SearchPlaces { .. } => self.options.place_service.clone(),
        }
    }

    fn row_disabled(&self, row: &Row) -> bool {
        matches!(row, Row::Command(i) if self.entries[*i].disabled)
    }

    /// Rebuild the rows for `text`. `keep_selection` keeps the highlighted
    /// position (an answer arriving must not move it); otherwise it resets
    /// to the top.
    fn rebuild(&mut self, text: &str, keep_selection: bool) {
        let q = text.trim();
        let places = self.place_state(q);
        let src = RowSources {
            entries: &self.entries,
            recent: &self.recent,
            options: &self.options,
            presets: crate::presets::preset_index(),
            translations: crate::preset_translations::active(),
            find_count: self.find_count.as_ref().map(|(q, c)| (q.as_str(), *c)),
            places,
        };
        self.rows = build_rows(text, &src);
        if keep_selection {
            self.selected = self.selected.min(self.rows.len().saturating_sub(1));
        } else {
            self.selected = 0;
            self.scroll.scroll_to_item(0);
        }
    }

    fn refilter(&mut self, cx: &mut Context<Self>) {
        let text = self.query_text(cx);
        if !text_changed(&mut self.last_text, &text) {
            return;
        }
        self.rebuild(&text, false);
        cx.emit(PaletteEvent::QueryChanged {
            query: text.trim().to_string(),
        });
        cx.notify();
    }

    pub fn move_selection(&mut self, key: &str, cx: &mut Context<Self>) {
        let count = self.rows.len().min(MAX_ROWS);
        if let Some(next) = modal::move_selection(self.selected, count, key) {
            self.selected = next;
            self.scroll.scroll_to_item(next);
            cx.notify();
        }
    }

    /// Pick the row at `position` in the list. A disabled row does nothing.
    pub fn run_at(&mut self, position: usize, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(position) else {
            return;
        };
        if self.row_disabled(row) {
            return;
        }
        let event = match row {
            Row::Command(i) => {
                let entry = &self.entries[*i];
                PaletteEvent::Run {
                    action: entry.action.boxed_clone(),
                    path: entry.path.clone(),
                }
            }
            Row::GoTo(p) => PaletteEvent::GoTo {
                lat: p.lat,
                lon: p.lon,
                zoom: p.zoom,
                bounds: None,
            },
            Row::Find { query, .. } => PaletteEvent::Find {
                query: query.clone(),
            },
            Row::Preset { id, .. } => {
                let Some(scope) = &self.options.presets else {
                    return;
                };
                PaletteEvent::Preset {
                    id: id.clone(),
                    mode: scope.mode,
                }
            }
            Row::Wiki { key, value } => PaletteEvent::OpenWiki {
                url: crate::tag_links::wiki_url(key, value.as_deref()),
            },
            Row::SearchPlaces { query } => {
                let query = query.clone();
                self.places_query = query.clone();
                self.places = None;
                let text = self.query_text(cx);
                self.rebuild(&text, true);
                cx.notify();
                PaletteEvent::SearchPlaces { query }
            }
            Row::Place(i) => {
                let Some(place) = self.places.as_ref().and_then(|p| p.get(*i)) else {
                    return;
                };
                PaletteEvent::GoTo {
                    lat: place.lat,
                    lon: place.lon,
                    zoom: None,
                    bounds: place.bounds,
                }
            }
        };
        cx.emit(event);
    }

    pub fn press_cancel(&mut self, cx: &mut Context<Self>) {
        cx.emit(PaletteEvent::Cancelled);
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        match modal::classify_key(ev) {
            modal::ModalKey::Escape => self.press_cancel(cx),
            modal::ModalKey::Enter => self.run_at(self.selected, cx),
            modal::ModalKey::Other => {
                if let key @ ("up" | "down") = ev.keystroke.key.as_str() {
                    self.move_selection(key, cx);
                }
            }
        }
    }
}

/// Record `text` as the query's text in `last`, and whether it differs from
/// what was there before.
fn text_changed(last: &mut String, text: &str) -> bool {
    if last == text {
        return false;
    }
    last.clear();
    last.push_str(text);
    true
}

impl modal::ModalDialog for CommandPalette {
    fn initial_focus(&self, cx: &App) -> FocusHandle {
        self.query.read(cx).focus_handle(cx)
    }
}

crate::focusable_dialog!(CommandPalette);

impl Render for CommandPalette {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let searching = self.places_searching(cx);
        let none_found = self.places_none_found(cx);
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let accent = theme.accent;

        let rows = self
            .rows
            .iter()
            .take(MAX_ROWS)
            .enumerate()
            .map(|(position, row)| {
                let disabled = self.row_disabled(row);
                let checked = matches!(row, Row::Command(i) if self.entries[*i].checked);
                let text_color = if disabled { muted } else { theme.foreground };
                div()
                    .id(("palette-row", position))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .when(!disabled, |el| el.cursor_pointer())
                    .when(position == self.selected, |el| el.bg(accent))
                    .hover(|el| el.bg(accent))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                div()
                                    .w(px(14.0))
                                    .flex_none()
                                    .text_color(muted)
                                    .child(if checked { "✓" } else { "" }),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(Label::new(self.row_label(row)).text_color(text_color)),
                            ),
                    )
                    .children(
                        self.row_hint(row)
                            .map(|s| div().flex_none().child(style::hint(s, cx))),
                    )
                    .on_click(cx.listener(move |this, _, _w, cx| this.run_at(position, cx)))
            });

        let list = if self.rows.is_empty() && !searching && !none_found {
            let empty = if self.options.places_only {
                tr!("dialog.palette.place_hint")
            } else {
                tr!("dialog.palette.empty")
            };
            div()
                .px_2()
                .py_1()
                .child(style::hint(empty, cx))
                .into_any_element()
        } else {
            div()
                .id("palette-list")
                .max_h(px(360.0))
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .child(v_flex().children(rows))
                .into_any_element()
        };

        let footer_text = if searching {
            Some(tr!("dialog.palette.places_searching"))
        } else if none_found {
            Some(tr!("dialog.palette.places_none"))
        } else {
            None
        };
        let footer = footer_text.map(|text| div().px_2().child(style::hint(text, cx)));

        let body = v_flex()
            .w(px(modal::WIDTH_L - 32.0))
            .gap_2()
            .child(div().w_full().child(Input::new(&self.query).w_full()))
            .child(list)
            .children(footer);

        let title = if self.options.places_only {
            tr!("dialog.palette.place_title")
        } else {
            tr!("dialog.palette.title")
        };
        let frame = modal::card(cx, px(modal::WIDTH_L), title, body).build();
        modal::top_aligned(modal::scrim_dismissing(
            &self.focus_handle,
            cx.listener(Self::on_key_down),
            cx.listener(|this, _, _w, cx| this.press_cancel(cx)),
            frame,
        ))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_input_change_with_the_same_text_is_not_a_new_query() {
        // The input reports a change on Enter with its text unchanged; that
        // must not count as new text, or the place search Enter asked for
        // is dropped before it is sent.
        let mut last = String::new();
        assert!(!super::text_changed(&mut last, ""));
        assert!(super::text_changed(&mut last, "City Hall"));
        assert!(!super::text_changed(&mut last, "City Hall"));
        assert!(super::text_changed(&mut last, "City Hal"));
        assert_eq!(last, "City Hal");
    }

    use super::*;

    gpui::actions!(palette_test, [Nop]);

    fn entry(path: &str) -> PaletteEntry {
        PaletteEntry {
            path: path.to_string().into(),
            shortcut: None,
            checked: false,
            disabled: false,
            action: Box::new(Nop),
        }
    }

    fn names(entries: &[PaletteEntry], idx: &[usize]) -> Vec<String> {
        idx.iter().map(|&i| entries[i].path.to_string()).collect()
    }

    #[test]
    fn subsequence_matches_ignoring_case_and_spaces() {
        assert!(fuzzy_score("sel all", "Edit › Select All").is_some());
        assert!(fuzzy_score("EDF", "Edit › Find…").is_some());
        assert!(fuzzy_score("zzz", "Edit › Find…").is_none());
        // Order matters.
        assert!(fuzzy_score("fe", "Edit › Find…").is_none());
    }

    #[test]
    fn word_starts_and_runs_beat_scattered_letters() {
        let tight = fuzzy_score("find", "Edit › Find…").unwrap();
        let loose = fuzzy_score("find", "File › Download Notes Data").unwrap();
        assert!(tight > loose);
    }

    #[test]
    fn matches_are_ranked_best_first() {
        let entries = [
            entry("Imagery › Bing Aerial"),
            entry("Mode › Add"),
            entry("Edit › Add Tag"),
        ];
        let got = filter_entries(&entries, "add", &[]);
        assert_eq!(names(&entries, &got), ["Mode › Add", "Edit › Add Tag"]);
    }

    #[test]
    fn a_command_named_by_the_query_beats_one_that_merely_starts_with_it() {
        let entries = [entry("Tools › Add to Relation…"), entry("Mode › Add")];
        let got = filter_entries(&entries, "add", &[]);
        assert_eq!(names(&entries, &got)[0], "Mode › Add");
    }

    #[test]
    fn empty_query_lists_recent_first_then_menu_order() {
        let entries = [entry("A"), entry("B"), entry("C")];
        let got = filter_entries(&entries, "  ", &["C".into(), "gone".into()]);
        assert_eq!(names(&entries, &got), ["C", "A", "B"]);
    }

    #[test]
    fn tag_queries_are_told_from_plain_words() {
        for q in [
            "highway=",
            "amenity=cafe",
            "name~main",
            "addr:street",
            "-building",
            "\"a b\"",
            "a OR b",
            "(a)",
        ] {
            assert!(looks_like_tag_query(q), "{q}");
        }
        for q in ["amenity", "add", "bench", "select all"] {
            assert!(!looks_like_tag_query(q), "{q}");
        }
    }

    const PRESETS: &str = r#"[
        {"id": "amenity/bench", "name": "Bench", "tags": {"amenity": "bench"}, "geometry": ["point", "vertex", "line"]},
        {"id": "amenity/cafe", "name": "Cafe", "tags": {"amenity": "cafe"}, "geometry": ["point", "area"]},
        {"id": "address", "name": "Address", "tags": {"addr:*": "*"}, "geometry": ["point"]},
        {"id": "highway/residential", "name": "Residential Road", "tags": {"highway": "residential"}, "geometry": ["line"]}
    ]"#;

    struct Fixture {
        entries: Vec<PaletteEntry>,
        presets: PresetIndex,
        options: PaletteOptions,
        places: Vec<Place>,
    }

    impl Fixture {
        fn new() -> Self {
            Fixture {
                entries: vec![
                    entry("Mode › Add"),
                    entry("Edit › Add Tag"),
                    entry("Edit › Find…"),
                ],
                presets: PresetIndex::from_json(PRESETS).unwrap(),
                options: PaletteOptions {
                    presets: Some(PresetScope {
                        mode: PresetMode::Add,
                        geometries: vec![Geometry::Point],
                        required: Vec::new(),
                    }),
                    find: true,
                    place_service: Some("nominatim.example.org".into()),
                    places_only: false,
                },
                places: vec![Place {
                    name: "Benchville".into(),
                    lat: 1.0,
                    lon: 2.0,
                    bounds: None,
                }],
            }
        }

        fn rows(&self, q: &str, find_count: Option<(&str, Option<usize>)>) -> Vec<Row> {
            build_rows(
                q,
                &RowSources {
                    entries: &self.entries,
                    recent: &[],
                    options: &self.options,
                    presets: &self.presets,
                    translations: None,
                    find_count,
                    places: PlaceState::Found(&self.places),
                },
            )
        }

        fn rows_with(&self, q: &str, places: PlaceState<'_>) -> Vec<Row> {
            build_rows(
                q,
                &RowSources {
                    entries: &self.entries,
                    recent: &[],
                    options: &self.options,
                    presets: &self.presets,
                    translations: None,
                    find_count: None,
                    places,
                },
            )
        }
    }

    fn preset(id: &str, name: &str) -> Row {
        Row::Preset {
            id: id.into(),
            name: name.to_string().into(),
        }
    }

    #[test]
    fn an_empty_query_lists_only_commands() {
        let f = Fixture::new();
        assert_eq!(
            f.rows("", None),
            [Row::Command(0), Row::Command(1), Row::Command(2)]
        );
    }

    #[test]
    fn commands_lead_presets_at_a_similar_match() {
        let f = Fixture::new();
        let rows = f.rows("add", None);
        assert_eq!(rows[0], Row::Command(0));
        assert_eq!(rows[1], Row::Command(1));
        assert!(rows.contains(&preset("address", "Address")));
    }

    #[test]
    fn a_preset_named_by_the_query_leads_and_only_scoped_geometries_are_offered() {
        let f = Fixture::new();
        let rows = f.rows("bench", Some(("bench", Some(0))));
        assert_eq!(rows[0], preset("amenity/bench", "Bench"));
        // No Find row for a plain word that matches nothing; the place last.
        assert_eq!(rows.last(), Some(&Row::Place(0)));
        assert!(!rows.iter().any(|r| matches!(r, Row::Find { .. })));
        // A line-only preset is not offered for adding a point.
        assert!(!f
            .rows("residential", None)
            .contains(&preset("highway/residential", "Residential Road")));
    }

    #[test]
    fn plain_tag_queries_offer_a_wiki_row() {
        assert_eq!(
            parse_wiki_tag("highway=residential"),
            Some(("highway".into(), Some("residential".into())))
        );
        assert_eq!(parse_wiki_tag("highway=*"), Some(("highway".into(), None)));
        assert_eq!(parse_wiki_tag("highway="), None);
        assert_eq!(parse_wiki_tag("highway"), None);
        assert_eq!(parse_wiki_tag("\"a b\"=c"), None);
        assert_eq!(parse_wiki_tag("a=b OR c=d"), None);
        let f = Fixture::new();
        let rows = f.rows("highway=residential", None);
        assert!(rows.contains(&Row::Wiki {
            key: "highway".into(),
            value: Some("residential".into())
        }));
    }

    #[test]
    fn a_tag_query_leads_with_its_find_row() {
        let f = Fixture::new();
        let rows = f.rows("highway=", Some(("highway=", Some(3))));
        assert_eq!(
            rows[0],
            Row::Find {
                query: "highway=".into(),
                count: Some(3),
                tag_like: true
            }
        );
        // A stale count is not shown.
        let rows = f.rows("amenity=", Some(("highway=", Some(3))));
        assert!(matches!(&rows[0], Row::Find { count: None, .. }));
    }

    #[test]
    fn a_plain_word_that_matches_features_offers_find_after_commands() {
        let f = Fixture::new();
        let rows = f.rows("cafe", Some(("cafe", Some(2))));
        let find = rows
            .iter()
            .position(|r| matches!(r, Row::Find { .. }))
            .unwrap();
        let cafe = rows
            .iter()
            .position(|r| *r == preset("amenity/cafe", "Cafe"))
            .unwrap();
        assert!(cafe < find);
        assert_eq!(rows.last(), Some(&Row::Place(0)));
    }

    #[test]
    fn a_position_leads_and_replaces_find_and_places() {
        let f = Fixture::new();
        let rows = f.rows("40.44, -79.98", None);
        assert!(matches!(rows[0], Row::GoTo(p) if p.lat == 40.44 && p.lon == -79.98));
        assert!(!rows
            .iter()
            .any(|r| matches!(r, Row::Find { .. } | Row::Place(_))));
    }

    #[test]
    fn places_are_only_searched_for_when_asked() {
        let f = Fixture::new();
        // Not searched yet: one row to ask for it, last.
        assert_eq!(
            f.rows_with("pittsburgh", PlaceState::NotSearched).last(),
            Some(&Row::SearchPlaces {
                query: "pittsburgh".into()
            })
        );
        // While it runs, and once it is answered, the row is gone.
        let searching = f.rows_with("pittsburgh", PlaceState::Searching);
        assert!(!searching
            .iter()
            .any(|r| matches!(r, Row::SearchPlaces { .. } | Row::Place(_))));
        assert_eq!(
            f.rows_with("pittsburgh", PlaceState::Found(&f.places))
                .last(),
            Some(&Row::Place(0))
        );
        // Too short to send, a position, or place search off: no row.
        assert!(!f
            .rows_with("pi", PlaceState::NotSearched)
            .iter()
            .any(|r| matches!(r, Row::SearchPlaces { .. })));
        assert!(!f
            .rows_with("40.4, -79.9", PlaceState::NotSearched)
            .iter()
            .any(|r| matches!(r, Row::SearchPlaces { .. })));
        let mut off = Fixture::new();
        off.options.place_service = None;
        assert!(!off
            .rows_with("pittsburgh", PlaceState::NotSearched)
            .iter()
            .any(|r| matches!(r, Row::SearchPlaces { .. })));
    }

    #[test]
    fn place_mode_lists_only_the_place_search_or_a_position() {
        let mut f = Fixture::new();
        f.options.places_only = true;
        // Nothing typed: no commands, just the hint.
        assert_eq!(f.rows_with("", PlaceState::NotSearched), Vec::<Row>::new());
        // A word that names commands and presets ("add", "bench") still only
        // offers the search, first, so Enter runs it.
        for q in ["add", "bench", "highway="] {
            assert_eq!(
                f.rows_with(q, PlaceState::NotSearched),
                [Row::SearchPlaces { query: q.into() }],
                "{q}"
            );
        }
        assert_eq!(
            f.rows_with("bench", PlaceState::Found(&f.places)),
            [Row::Place(0)]
        );
        assert_eq!(
            f.rows_with("bench", PlaceState::Searching),
            Vec::<Row>::new()
        );
        // Coordinates still go straight there.
        assert!(matches!(
            f.rows_with("40.44, -79.98", PlaceState::NotSearched).as_slice(),
            [Row::GoTo(p)] if p.lat == 40.44
        ));
        // Too short to send.
        assert_eq!(
            f.rows_with("pi", PlaceState::NotSearched),
            Vec::<Row>::new()
        );
    }

    #[test]
    fn without_options_only_commands_and_positions_are_offered() {
        let mut f = Fixture::new();
        f.options = PaletteOptions::default();
        assert_eq!(f.rows("bench", Some(("bench", Some(5)))), Vec::<Row>::new());
        assert_eq!(f.rows("highway=", None), Vec::<Row>::new());
        assert!(matches!(f.rows("1, 2", None)[0], Row::GoTo(_)));
    }
}
