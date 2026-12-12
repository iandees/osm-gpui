//! A road's lanes as its tags describe them: how many lanes run each way
//! (`lanes`, `lanes:forward`, `lanes:backward`, `lanes:both_ways`, oneway
//! rules) and each lane's turn arrows (`turn:lanes*`). Read for the Junction
//! inspector and the Lanes editor, and written back by the editor
//! ([`LaneConfig::tag_changes`]).
//!
//! "Forward" is the way's node order. Lanes are listed left to right as the
//! driver going that way sees them, as `turn:lanes` does.

use crate::tags::Tags;
use std::collections::BTreeMap;

/// Writes one direction's lanes out as a tag value.
type LaneValueFn<'a> = Box<dyn Fn(&DirLanes) -> Option<String> + 'a>;

/// One lane's `turn:lanes` arrows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Arrow {
    Reverse,
    SharpLeft,
    Left,
    SlightLeft,
    MergeToLeft,
    Through,
    MergeToRight,
    SlightRight,
    Right,
    SharpRight,
}

impl Arrow {
    /// The arrows the Lanes editor offers, left to right.
    pub const EDITABLE: [Arrow; 10] = [
        Arrow::Reverse,
        Arrow::SharpLeft,
        Arrow::Left,
        Arrow::SlightLeft,
        Arrow::MergeToLeft,
        Arrow::Through,
        Arrow::MergeToRight,
        Arrow::SlightRight,
        Arrow::Right,
        Arrow::SharpRight,
    ];

    pub fn parse(s: &str) -> Option<Arrow> {
        Some(match s.trim() {
            "sharp_left" => Arrow::SharpLeft,
            "left" => Arrow::Left,
            "slight_left" => Arrow::SlightLeft,
            "through" => Arrow::Through,
            "slight_right" => Arrow::SlightRight,
            "right" => Arrow::Right,
            "sharp_right" => Arrow::SharpRight,
            "reverse" => Arrow::Reverse,
            "merge_to_left" => Arrow::MergeToLeft,
            "merge_to_right" => Arrow::MergeToRight,
            _ => return None,
        })
    }

    /// The tag value.
    pub fn as_str(self) -> &'static str {
        match self {
            Arrow::SharpLeft => "sharp_left",
            Arrow::Left => "left",
            Arrow::SlightLeft => "slight_left",
            Arrow::Through => "through",
            Arrow::SlightRight => "slight_right",
            Arrow::Right => "right",
            Arrow::SharpRight => "sharp_right",
            Arrow::Reverse => "reverse",
            Arrow::MergeToLeft => "merge_to_left",
            Arrow::MergeToRight => "merge_to_right",
        }
    }

    /// The direction the arrow head points, in degrees clockwise from
    /// straight ahead.
    pub fn angle(self) -> f32 {
        match self {
            Arrow::SharpLeft => -135.0,
            Arrow::Left => -90.0,
            Arrow::SlightLeft => -45.0,
            Arrow::Through => 0.0,
            Arrow::SlightRight => 45.0,
            Arrow::Right => 90.0,
            Arrow::SharpRight => 135.0,
            Arrow::Reverse => -180.0,
            Arrow::MergeToLeft => -20.0,
            Arrow::MergeToRight => 20.0,
        }
    }
}

/// A lane's arrows; empty for `none` or an empty field.
pub type LaneArrows = Vec<Arrow>;

/// How a lane count was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CountSource {
    /// `lanes:<dir>`, or `lanes` on a oneway.
    Tagged,
    /// Half of an even `lanes`, or the number of `turn:lanes` fields.
    Inferred,
    /// Not known: drawn as one lane.
    Unknown,
}

/// The lanes of one travel direction.
#[derive(Debug, Clone, PartialEq)]
pub struct LaneGroup {
    pub count: u32,
    pub source: CountSource,
    /// Per lane, left to right as the driver sees them; `None` without
    /// `turn:lanes`.
    pub arrows: Option<Vec<LaneArrows>>,
    /// The tag `arrows` came from, for messages.
    pub arrows_key: Option<String>,
}

/// Whether a way is a road for cars, whose lanes and junctions matter here.
pub fn is_road(tags: &Tags) -> bool {
    matches!(
        tags.get("highway"),
        Some(
            "motorway"
                | "trunk"
                | "primary"
                | "secondary"
                | "tertiary"
                | "unclassified"
                | "residential"
                | "service"
                | "living_street"
                | "road"
                | "busway"
                | "motorway_link"
                | "trunk_link"
                | "primary_link"
                | "secondary_link"
                | "tertiary_link"
        )
    )
}

/// `Some(true)` oneway with the node order, `Some(false)` against it, `None`
/// two-way.
pub fn oneway(tags: &Tags) -> Option<bool> {
    match tags.get("oneway") {
        Some("yes" | "1" | "true") => return Some(true),
        Some("-1" | "reverse") => return Some(false),
        Some("no" | "0" | "false") => return None,
        _ => {}
    }
    let implied = tags.get("highway") == Some("motorway")
        || matches!(tags.get("junction"), Some("roundabout" | "circular"));
    implied.then_some(true)
}

fn parse_turn_lanes(value: &str) -> Vec<LaneArrows> {
    value
        .split('|')
        .map(|lane| lane.split(';').filter_map(Arrow::parse).collect())
        .collect()
}

/// A `turn:lanes` value: lanes joined by `|`, a lane's arrows by `;` in
/// left-to-right order, `none` for a lane without.
pub fn format_turn_lanes(lanes: &[LaneArrows]) -> String {
    lanes
        .iter()
        .map(|lane| {
            if lane.is_empty() {
                "none".to_string()
            } else {
                let mut arrows = lane.clone();
                arrows.sort();
                arrows.dedup();
                arrows
                    .iter()
                    .map(|a| a.as_str())
                    .collect::<Vec<_>>()
                    .join(";")
            }
        })
        .collect::<Vec<_>>()
        .join("|")
}

fn parse_count(tags: &Tags, key: &str) -> Option<u32> {
    tags.get(key)?.trim().parse().ok()
}

/// The lanes of the way's `forward` (with the node order) or `backward`
/// direction, or `None` if a oneway forbids that direction.
pub fn lane_group(tags: &Tags, forward: bool) -> Option<LaneGroup> {
    let dir = if forward { "forward" } else { "backward" };
    let ow = oneway(tags);
    if ow.is_some_and(|with| with != forward) {
        return None;
    }
    let dir_key = |base: &str| format!("{base}:{dir}");
    let (arrows_key, arrows) = [dir_key("turn:lanes")]
        .into_iter()
        .chain(ow.map(|_| "turn:lanes".to_string()))
        .find_map(|k| tags.get(&k).map(|v| (k.clone(), parse_turn_lanes(v))))
        .unzip();

    let explicit = parse_count(tags, &dir_key("lanes"))
        .or_else(|| ow.and_then(|_| parse_count(tags, "lanes")));
    let (count, source) = if let Some(n) = explicit {
        (n, CountSource::Tagged)
    } else if let Some(n) = parse_count(tags, "lanes")
        .map(|n| n.saturating_sub(parse_count(tags, "lanes:both_ways").unwrap_or(0)))
        .filter(|n| n % 2 == 0 && *n > 0)
    {
        (n / 2, CountSource::Inferred)
    } else if let Some(a) = &arrows {
        (a.len() as u32, CountSource::Inferred)
    } else {
        (1, CountSource::Unknown)
    };
    Some(LaneGroup {
        count: count.max(1),
        source,
        arrows,
        arrows_key,
    })
}

/// `lanes:forward + lanes:backward (+ lanes:both_ways)` against `lanes`, for
/// a way's tags. Returns the message when they disagree.
pub fn lanes_split_issue(tags: &Tags) -> Option<String> {
    let total = parse_count(tags, "lanes")?;
    let f = parse_count(tags, "lanes:forward")?;
    let b = parse_count(tags, "lanes:backward")?;
    let both = parse_count(tags, "lanes:both_ways").unwrap_or(0);
    (f + b + both != total).then(|| {
        format!(
            "lanes={total} but lanes:forward={f} + lanes:backward={b}{} adds up to {}",
            if both > 0 {
                format!(" + lanes:both_ways={both}")
            } else {
                String::new()
            },
            f + b + both
        )
    })
}

/// Which lanes of a road an edit or a diagram row belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Group {
    /// Lanes driving with the node order.
    Forward,
    /// Lanes driving against the node order.
    Backward,
    /// Shared centre turn lanes (`:both_ways`).
    BothWays,
}

impl Group {
    /// The key suffix on a two-way road.
    fn suffix(self) -> &'static str {
        match self {
            Group::Forward => "forward",
            Group::Backward => "backward",
            Group::BothWays => "both_ways",
        }
    }
}

/// A per-lane `*:lanes` access tag besides `turn:lanes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Category {
    Bicycle,
    Vehicle,
    Cycleway,
    /// `psv:lanes`, which the editor offers for bus lanes.
    Bus,
    /// `bus:lanes`: read, drawn and kept in step with lane edits, but not
    /// offered in the editor (it writes `psv:lanes`).
    BusOnly,
    /// `hov:lanes`: read, drawn and kept in step like [`Category::BusOnly`].
    Hov,
}

impl Category {
    /// Every per-lane key read and written back.
    pub const ALL: [Category; 6] = [
        Category::Bicycle,
        Category::Vehicle,
        Category::Cycleway,
        Category::Bus,
        Category::BusOnly,
        Category::Hov,
    ];

    /// The ones the editor offers values for.
    pub const EDITABLE: [Category; 4] = [
        Category::Bicycle,
        Category::Vehicle,
        Category::Cycleway,
        Category::Bus,
    ];

    /// The tag key without a direction.
    pub fn key(self) -> &'static str {
        match self {
            Category::Bicycle => "bicycle:lanes",
            Category::Vehicle => "vehicle:lanes",
            Category::Cycleway => "cycleway:lanes",
            Category::Bus => "psv:lanes",
            Category::BusOnly => "bus:lanes",
            Category::Hov => "hov:lanes",
        }
    }

    /// The values the editor offers.
    pub fn values(self) -> &'static [&'static str] {
        match self {
            Category::Bicycle => &["yes", "designated", "no", "permissive", "dismount"],
            Category::Vehicle => &["yes", "no", "designated", "permissive", "hov"],
            Category::Cycleway => &["no", "lane", "share_busway", "track"],
            Category::Bus | Category::BusOnly => &["yes", "designated", "no", "permissive"],
            Category::Hov => &["designated", "yes", "no", "lane"],
        }
    }
}

/// The lanes of one group, as the editor changes them.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DirLanes {
    /// Every painted lane, including ones closed to motor vehicles.
    pub count: u32,
    /// Per lane; `None` when the group has no `turn:lanes`.
    pub arrows: Option<Vec<LaneArrows>>,
    /// Per lane, one value per [`Category`] (empty = unspecified).
    pub attrs: BTreeMap<Category, Vec<String>>,
}

impl DirLanes {
    /// The value of `cat` for `lane`, or "".
    pub fn attr(&self, cat: Category, lane: usize) -> &str {
        self.attrs
            .get(&cat)
            .and_then(|v| v.get(lane))
            .map_or("", String::as_str)
    }

    /// Lanes that carry motor traffic: those not marked `vehicle=no`. This is
    /// what `lanes=*` counts.
    pub fn vehicle_count(&self) -> u32 {
        (0..self.count as usize)
            .filter(|&i| self.attr(Category::Vehicle, i) != "no")
            .count() as u32
    }

    fn resize(&mut self) {
        let n = self.count as usize;
        if let Some(a) = &mut self.arrows {
            a.resize(n, Vec::new());
        }
        for v in self.attrs.values_mut() {
            v.resize(n, String::new());
        }
    }
}

/// Where cars stand beside the road (`parking:<side>`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParkingSide {
    /// `lane`, `street_side`, ... or "" for none.
    pub kind: String,
    /// `parallel`, `diagonal`, `perpendicular` or "".
    pub orientation: String,
}

/// Parking types the editor offers.
pub const PARKING_KINDS: [&str; 8] = [
    "lane",
    "street_side",
    "half_on_kerb",
    "on_kerb",
    "shoulder",
    "separate",
    "yes",
    "no",
];
/// Parking orientations the editor offers.
pub const PARKING_ORIENTATIONS: [&str; 3] = ["parallel", "diagonal", "perpendicular"];

/// Whether vehicles actually stand beside the road, the only parking an
/// orientation applies to and the only one drawn as a band.
pub fn parking_is_physical(kind: &str) -> bool {
    matches!(
        kind,
        "lane" | "street_side" | "half_on_kerb" | "on_kerb" | "shoulder" | "yes"
    )
}

/// A side of the way, looking along its node order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

impl Side {
    fn name(self) -> &'static str {
        match self {
            Side::Left => "left",
            Side::Right => "right",
        }
    }

    fn other(self) -> Side {
        match self {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
        }
    }
}

/// A cycle lane against a oneway (`oneway:bicycle=no`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Contraflow {
    pub side: Side,
    pub kind: ContraflowKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContraflowKind {
    /// `cycleway:<side>=lane`
    Lane,
    /// `cycleway:<side>=track`
    Track,
    /// Only `oneway:bicycle=no`: no separate lane.
    Shared,
}

impl ContraflowKind {
    fn tag(self) -> Option<&'static str> {
        match self {
            ContraflowKind::Lane => Some("lane"),
            ContraflowKind::Track => Some("track"),
            ContraflowKind::Shared => None,
        }
    }
}

/// What a side of the road has for cycling, from `cycleway:<side>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CycleKind {
    /// `lane`: a painted lane on the carriageway.
    Lane,
    /// `track`: separated from the carriageway, running beside it.
    Track,
    /// `shared_lane`: a sharrow marking in the traffic lane, no extra width.
    SharedLane,
    /// `share_busway`: cyclists may use the bus lane, nothing of its own.
    ShareBusway,
}

impl CycleKind {
    /// The `cycleway:<side>` value.
    pub fn tag(self) -> &'static str {
        match self {
            CycleKind::Lane => "lane",
            CycleKind::Track => "track",
            CycleKind::SharedLane => "shared_lane",
            CycleKind::ShareBusway => "share_busway",
        }
    }
}

/// Which way bikes may ride in a side's lane or track, relative to the way's
/// node order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CycleDir {
    Forward,
    Backward,
    Both,
}

/// One side's cycle lane or track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CycleSide {
    pub kind: CycleKind,
    pub dir: CycleDir,
    /// `cycleway:<side>:lane=advisory`: a dashed lane cars may enter.
    pub advisory: bool,
}

/// The way's side a contraflow bike lane goes on: the driver's left with
/// right-hand traffic (`Side::Left` along the node order, `Side::Right`
/// against it), the driver's right with left-hand traffic.
fn contra_side(with_order: bool, left_hand: bool) -> Side {
    if with_order != left_hand {
        Side::Left
    } else {
        Side::Right
    }
}

/// Reads one side's `cycleway:*` tags. The side's own key wins over
/// `cycleway:both`, which wins over a plain `cycleway` (both sides of a
/// two-way road; the driver's right of a oneway, or for the old `opposite*`
/// values the driver's left). `:oneway` gives the direction; without it a
/// two-way road's lanes go with the traffic beside them (right-hand
/// traffic), and a oneway's go with its traffic except on the driver's left
/// of a road with `oneway:bicycle=no` (the usual contraflow lane), or for
/// `opposite_lane`/`opposite_track`.
fn read_cycle_side(tags: &Tags, side: Side, left_hand: bool) -> Option<CycleSide> {
    let ow = oneway(tags);
    let own = format!("cycleway:{}", side.name());
    let plain_here = match ow {
        None => true,
        Some(with) => {
            let opposite = tags
                .get("cycleway")
                .is_some_and(|v| v.starts_with("opposite"));
            let left = contra_side(with, left_hand);
            (side == left) == opposite
        }
    };
    let prefix = [own.as_str(), "cycleway:both"]
        .into_iter()
        .chain(plain_here.then_some("cycleway"))
        .find(|k| tags.get(k).is_some())?;
    let value = tags.get(prefix)?;
    let (kind, opposite) = match value {
        "lane" => (CycleKind::Lane, false),
        "track" => (CycleKind::Track, false),
        "shared_lane" => (CycleKind::SharedLane, false),
        "share_busway" => (CycleKind::ShareBusway, false),
        "opposite_lane" => (CycleKind::Lane, true),
        "opposite_track" => (CycleKind::Track, true),
        "opposite_share_busway" => (CycleKind::ShareBusway, true),
        _ => return None,
    };
    let sub = |suffix: &str| {
        tags.get(&format!("{prefix}:{suffix}")).or_else(|| {
            (prefix != own)
                .then(|| tags.get(&format!("{own}:{suffix}")))
                .flatten()
        })
    };
    let against = |with: bool| {
        if with {
            CycleDir::Backward
        } else {
            CycleDir::Forward
        }
    };
    let dir = match (sub("oneway"), ow) {
        (Some("yes" | "1"), _) => CycleDir::Forward,
        (Some("-1"), _) => CycleDir::Backward,
        (Some("no"), _) => CycleDir::Both,
        (_, None) => match (side, left_hand) {
            (Side::Right, false) | (Side::Left, true) => CycleDir::Forward,
            _ => CycleDir::Backward,
        },
        (_, Some(with)) => {
            let contraflow = opposite
                || (tags.get("oneway:bicycle") == Some("no")
                    && side == contra_side(with, left_hand));
            if contraflow {
                against(with)
            } else if with {
                CycleDir::Forward
            } else {
                CycleDir::Backward
            }
        }
    };
    Some(CycleSide {
        kind,
        dir,
        advisory: kind == CycleKind::Lane && sub("lane") == Some("advisory"),
    })
}

/// A way's whole lane layout, as the Lanes editor shows and changes it.
#[derive(Debug, Clone, PartialEq)]
pub struct LaneConfig {
    /// With the node order; `None` when a oneway forbids it.
    pub forward: Option<DirLanes>,
    /// Against the node order; `None` when a oneway forbids it.
    pub backward: Option<DirLanes>,
    /// Shared centre turn lanes (`lanes:both_ways`); `count` 0 for none.
    pub both_ways: DirLanes,
    /// Contraflow cycling on a oneway, as the editor changes it. Read from
    /// the same tags as `cycle_left`/`cycle_right`, which are what's drawn.
    pub contraflow: Option<Contraflow>,
    /// Each side's cycle lane or track. The editor changes the kind through
    /// `LaneEdit::Cycleway` (and contraflow lanes through `contraflow`); the
    /// direction is only read.
    pub cycle_left: Option<CycleSide>,
    pub cycle_right: Option<CycleSide>,
    pub parking_left: ParkingSide,
    pub parking_right: ParkingSide,
    /// Read for left-hand traffic (`read_hand`): the tags that depend on
    /// which side traffic keeps to were taken that way, and are written back
    /// that way.
    pub left_hand: bool,
}

/// Lane edits the editor offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaneEdit {
    /// One more lane (`add`) or one fewer in a group. A lane is added or
    /// removed on the driver's right.
    Count { group: Group, add: bool },
    /// Turn `arrow` on or off for lane `lane` (left to right) of a group.
    Arrow {
        group: Group,
        lane: usize,
        arrow: Arrow,
    },
    /// Set a lane's access value for `cat`, or clear it (`value` "") when it
    /// already has that value.
    Attr {
        group: Group,
        lane: usize,
        cat: Category,
        value: String,
    },
    /// Swap a lane with its neighbour to the left (`left`) or right, as that
    /// group's driver sees them.
    Move {
        group: Group,
        lane: usize,
        left: bool,
    },
    /// Add a lane to a group, giving it the `defaults` access values.
    AddLane {
        group: Group,
        defaults: Vec<(Category, String)>,
    },
    /// Add a lane to a group as lane `at` (0 puts it on the driver's far
    /// left, the group's lane count on the far right), giving it the
    /// `defaults` access values. The lanes from `at` on shift over by one.
    Insert {
        group: Group,
        at: usize,
        defaults: Vec<(Category, String)>,
    },
    /// Remove lane `lane` of a group, with its turn arrows and access
    /// values; the lanes after it shift over by one. A direction keeps at
    /// least one lane.
    Remove { group: Group, lane: usize },
    /// Give every lane of every group these access values; when they all
    /// have a value already, clear it instead.
    SetAll(Vec<(Category, String)>),
    /// Set (or with `None`, remove) contraflow cycling.
    Contraflow(Option<Contraflow>),
    /// Set a side's parking; choosing the current type clears it.
    Parking {
        side: Side,
        kind: String,
        orientation: String,
    },
    /// Set a side's cycle lane or track to `kind`, or with `None` remove it.
    /// Which way bikes ride keeps whatever the tags say (or the default for
    /// the side).
    Cycleway { side: Side, kind: Option<CycleKind> },
}

fn read_list(tags: &Tags, key: &str, count: usize) -> Option<Vec<String>> {
    tags.get(key).map(|v| {
        let mut l: Vec<String> = v.split('|').map(|s| s.trim().to_string()).collect();
        l.resize(count.max(l.len()), String::new());
        l
    })
}

/// Reads `base` for a group: the directional key, or on a oneway also the
/// plain one.
fn group_key(tags: &Tags, base: &str, group: Group, oneway: bool) -> Option<String> {
    let k = format!("{base}:{}", group.suffix());
    if tags.get(&k).is_some() {
        return Some(k);
    }
    (oneway && group != Group::BothWays && tags.get(base).is_some()).then(|| base.to_string())
}

/// A group's share of a plain `base` (`bus:lanes=designated|||designated`)
/// on a two-way road without directional `base:*` keys: it lists every lane
/// left to right going forward, the backward lanes first. `None` unless it
/// has one value per lane.
fn split_two_way_list(tags: &Tags, base: &str, group: Group) -> Option<Vec<String>> {
    let directional = ["forward", "backward", "both_ways"]
        .iter()
        .any(|g| tags.get(&format!("{base}:{g}")).is_some());
    if directional {
        return None;
    }
    let all: Vec<String> = tags
        .get(base)?
        .split('|')
        .map(|s| s.trim().to_string())
        .collect();
    let count = |forward| lane_group(tags, forward).map_or(0, |g| g.count as usize);
    let (b, f) = (count(false), count(true));
    let w = parse_count(tags, "lanes:both_ways").unwrap_or(0) as usize;
    if all.len() != b + w + f {
        return None;
    }
    Some(match group {
        // Listed from the way's left edge: the backward driver's rightmost.
        Group::Backward => all[..b].iter().rev().cloned().collect(),
        Group::BothWays => all[b..b + w].to_vec(),
        Group::Forward => all[b + w..].to_vec(),
    })
}

fn read_parking(tags: &Tags, side: Side) -> ParkingSide {
    let get = |key: String| tags.get(&key).map(str::to_string);
    let both = |suffix: &str| get(format!("parking:both{suffix}"));
    let own = |suffix: &str| get(format!("parking:{}{suffix}", side.name()));
    let kind = own("").or_else(|| both(""));
    let orientation = own(":orientation").or_else(|| both(":orientation"));
    if kind.is_none() && orientation.is_none() {
        if let Some(old) = read_old_parking(tags, side) {
            return old;
        }
    }
    ParkingSide {
        kind: kind.unwrap_or_default(),
        orientation: orientation.unwrap_or_default(),
    }
}

/// The keys the deprecated `parking:lane:*` scheme used for a side, which
/// the editor clears when it writes the current `parking:*` keys.
pub const OLD_PARKING_KEYS: [&str; 12] = [
    "parking:lane:both",
    "parking:lane:left",
    "parking:lane:right",
    "parking:lane:both:parallel",
    "parking:lane:both:diagonal",
    "parking:lane:both:perpendicular",
    "parking:lane:left:parallel",
    "parking:lane:left:diagonal",
    "parking:lane:left:perpendicular",
    "parking:lane:right:parallel",
    "parking:lane:right:diagonal",
    "parking:lane:right:perpendicular",
];

/// A side's parking from the deprecated `parking:lane:<side>=<orientation>`
/// and `parking:lane:<side>:<orientation>=<where>` tags, when the current
/// `parking:<side>` keys say nothing. `None` when the old keys don't either.
fn read_old_parking(tags: &Tags, side: Side) -> Option<ParkingSide> {
    let get = |key: String| tags.get(&key).map(str::to_string);
    let side_key = |s: &str| format!("parking:lane:{s}");
    let (key, value) = [side.name(), "both"]
        .into_iter()
        .find_map(|s| get(side_key(s)).map(|v| (side_key(s), v)))?;
    let (orientation, kind) = match value.as_str() {
        "parallel" | "diagonal" | "perpendicular" => {
            let kind = match get(format!("{key}:{value}")).as_deref() {
                None | Some("on_street") | Some("painted_area_only") => "lane",
                Some("street_side") => "street_side",
                Some("half_on_kerb") => "half_on_kerb",
                Some("on_kerb") => "on_kerb",
                Some("shoulder") => "shoulder",
                Some("no") | Some("no_parking") | Some("no_stopping") => "no",
                Some(_) => "lane",
            };
            (value.as_str(), kind)
        }
        "marked" => ("", "lane"),
        "yes" => ("", "yes"),
        "separate" => ("", "separate"),
        "no" | "no_parking" | "no_stopping" | "no_standing" | "fire_lane" => ("", "no"),
        _ => return None,
    };
    Some(ParkingSide {
        kind: kind.to_string(),
        orientation: orientation.to_string(),
    })
}

impl LaneConfig {
    /// The layout `tags` describe, for right-hand traffic.
    pub fn read(tags: &Tags) -> LaneConfig {
        Self::read_hand(tags, false)
    }

    /// The layout `tags` describe, for traffic that keeps to the left when
    /// `left_hand`: that decides which side a contraflow bike lane is on and
    /// which way an untagged two-way cycle lane goes.
    pub fn read_hand(tags: &Tags, left_hand: bool) -> LaneConfig {
        let ow = oneway(tags);
        let one_way = ow.is_some();
        let group = |g: Group| -> DirLanes {
            let base = match g {
                Group::BothWays => {
                    let n = parse_count(tags, "lanes:both_ways").unwrap_or(0);
                    DirLanes {
                        count: n,
                        ..Default::default()
                    }
                }
                _ => match lane_group(tags, g == Group::Forward) {
                    Some(lg) => DirLanes {
                        count: lg.count,
                        arrows: lg.arrows,
                        attrs: BTreeMap::new(),
                    },
                    None => DirLanes::default(),
                },
            };
            let mut d = base;
            if g == Group::BothWays {
                if let Some(v) = tags.get("turn:lanes:both_ways") {
                    d.arrows = Some(parse_turn_lanes(v));
                }
            }
            for cat in Category::ALL {
                if let Some(k) = group_key(tags, cat.key(), g, one_way) {
                    if let Some(list) = read_list(tags, &k, d.count as usize) {
                        d.attrs.insert(cat, list);
                    }
                } else if let Some(list) = (!one_way)
                    .then(|| split_two_way_list(tags, cat.key(), g))
                    .flatten()
                {
                    d.attrs.insert(cat, list);
                }
            }
            // Lanes closed to cars aren't in `lanes`, so the lists can run
            // longer than the tagged count.
            let longest = d
                .attrs
                .values()
                .map(Vec::len)
                .chain(d.arrows.iter().map(Vec::len))
                .max()
                .unwrap_or(0) as u32;
            if g == Group::BothWays || d.attrs.contains_key(&Category::Vehicle) {
                d.count = d.count.max(longest);
            } else if longest > d.count && d.arrows.is_none() {
                d.count = longest;
            }
            d.resize();
            d
        };
        let forward = lane_group(tags, true).map(|_| group(Group::Forward));
        let backward = lane_group(tags, false).map(|_| group(Group::Backward));
        let cycle_left = read_cycle_side(tags, Side::Left, left_hand);
        let cycle_right = read_cycle_side(tags, Side::Right, left_hand);
        // Contraflow: bikes allowed against a oneway, in the side lane or
        // track that runs against it if there is one.
        let opposite = |k: &str| tags.get(k).is_some_and(|v| v.starts_with("opposite"));
        let contraflow = ow
            .filter(|_| {
                tags.get("oneway:bicycle") == Some("no")
                    || [
                        "cycleway",
                        "cycleway:left",
                        "cycleway:right",
                        "cycleway:both",
                    ]
                    .iter()
                    .any(|k| opposite(k))
            })
            .map(|with| {
                let traffic = if with {
                    CycleDir::Forward
                } else {
                    CycleDir::Backward
                };
                [(Side::Left, cycle_left), (Side::Right, cycle_right)]
                    .into_iter()
                    .find_map(|(side, c)| {
                        let c = c.filter(|c| c.dir != traffic)?;
                        let kind = match c.kind {
                            CycleKind::Lane => ContraflowKind::Lane,
                            CycleKind::Track => ContraflowKind::Track,
                            _ => return None,
                        };
                        Some(Contraflow { side, kind })
                    })
                    .unwrap_or(Contraflow {
                        side: contra_side(with, left_hand),
                        kind: ContraflowKind::Shared,
                    })
            });
        LaneConfig {
            forward,
            backward,
            both_ways: group(Group::BothWays),
            contraflow,
            cycle_left,
            cycle_right,
            parking_left: read_parking(tags, Side::Left),
            parking_right: read_parking(tags, Side::Right),
            left_hand,
        }
    }

    /// The lanes of a group.
    pub fn group(&self, g: Group) -> Option<&DirLanes> {
        match g {
            Group::Forward => self.forward.as_ref(),
            Group::Backward => self.backward.as_ref(),
            Group::BothWays => Some(&self.both_ways),
        }
    }

    fn group_mut(&mut self, g: Group) -> Option<&mut DirLanes> {
        match g {
            Group::Forward => self.forward.as_mut(),
            Group::Backward => self.backward.as_mut(),
            Group::BothWays => Some(&mut self.both_ways),
        }
    }

    /// Apply `edit`; `false` (and nothing changed) when it can't be: a
    /// direction the road doesn't have, removing a direction's last lane, or
    /// a contraflow lane on a road that isn't a oneway.
    pub fn apply(&mut self, edit: LaneEdit) -> bool {
        match edit {
            LaneEdit::Count { group, add } => {
                let min = if group == Group::BothWays { 0 } else { 1 };
                let Some(d) = self.group_mut(group) else {
                    return false;
                };
                if add {
                    d.count += 1;
                } else if d.count > min {
                    d.count -= 1;
                } else {
                    return false;
                }
                d.resize();
                true
            }
            LaneEdit::Arrow { group, lane, arrow } => {
                let Some(d) = self.group_mut(group) else {
                    return false;
                };
                if lane >= d.count as usize {
                    return false;
                }
                let count = d.count as usize;
                let arrows = d.arrows.get_or_insert_with(|| vec![Vec::new(); count]);
                let l = &mut arrows[lane];
                match l.iter().position(|&a| a == arrow) {
                    Some(i) => {
                        l.remove(i);
                    }
                    None => {
                        l.push(arrow);
                        l.sort();
                    }
                }
                true
            }
            LaneEdit::Attr {
                group,
                lane,
                cat,
                value,
            } => {
                let Some(d) = self.group_mut(group) else {
                    return false;
                };
                if lane >= d.count as usize {
                    return false;
                }
                let n = d.count as usize;
                let list = d.attrs.entry(cat).or_insert_with(|| vec![String::new(); n]);
                list[lane] = if list[lane] == value {
                    String::new()
                } else {
                    value
                };
                true
            }
            LaneEdit::Move { group, lane, left } => {
                let Some(d) = self.group_mut(group) else {
                    return false;
                };
                let other = if left {
                    match lane.checked_sub(1) {
                        Some(o) => o,
                        None => return false,
                    }
                } else {
                    lane + 1
                };
                if lane >= d.count as usize || other >= d.count as usize {
                    return false;
                }
                if let Some(a) = &mut d.arrows {
                    a.swap(lane, other);
                }
                for v in d.attrs.values_mut() {
                    v.swap(lane, other);
                }
                true
            }
            LaneEdit::AddLane { group, defaults } => {
                if !self.apply(LaneEdit::Count { group, add: true }) {
                    return false;
                }
                let d = self
                    .group_mut(group)
                    .expect("group exists after a count edit");
                let n = d.count as usize;
                for (cat, value) in defaults.into_iter().filter(|(_, v)| !v.is_empty()) {
                    d.attrs.entry(cat).or_insert_with(|| vec![String::new(); n])[n - 1] = value;
                }
                true
            }
            LaneEdit::Insert {
                group,
                at,
                defaults,
            } => {
                let Some(d) = self.group_mut(group) else {
                    return false;
                };
                if at > d.count as usize {
                    return false;
                }
                d.count += 1;
                if let Some(a) = &mut d.arrows {
                    a.insert(at, Vec::new());
                }
                for v in d.attrs.values_mut() {
                    v.insert(at, String::new());
                }
                let n = d.count as usize;
                for (cat, value) in defaults.into_iter().filter(|(_, v)| !v.is_empty()) {
                    d.attrs.entry(cat).or_insert_with(|| vec![String::new(); n])[at] = value;
                }
                true
            }
            LaneEdit::Remove { group, lane } => {
                let min = if group == Group::BothWays { 0 } else { 1 };
                let Some(d) = self.group_mut(group) else {
                    return false;
                };
                if lane >= d.count as usize || d.count <= min {
                    return false;
                }
                d.count -= 1;
                if let Some(a) = &mut d.arrows {
                    a.remove(lane);
                }
                for v in d.attrs.values_mut() {
                    if lane < v.len() {
                        v.remove(lane);
                    }
                }
                true
            }
            LaneEdit::SetAll(values) => {
                for (cat, value) in values.into_iter().filter(|(_, v)| !v.is_empty()) {
                    let groups = [Group::Forward, Group::Backward, Group::BothWays];
                    let all_set = groups
                        .iter()
                        .filter_map(|&g| self.group(g))
                        .all(|d| (0..d.count as usize).all(|i| d.attr(cat, i) == value));
                    for g in groups {
                        let Some(d) = self.group_mut(g) else { continue };
                        let n = d.count as usize;
                        if n == 0 {
                            continue;
                        }
                        let list = d.attrs.entry(cat).or_insert_with(|| vec![String::new(); n]);
                        list.fill(if all_set {
                            String::new()
                        } else {
                            value.clone()
                        });
                    }
                }
                true
            }
            LaneEdit::Contraflow(c) => {
                // Only a oneway has a contraflow.
                if c.is_some() && self.forward.is_some() == self.backward.is_some() {
                    return false;
                }
                self.contraflow = c;
                true
            }
            LaneEdit::Parking {
                side,
                kind,
                orientation,
            } => {
                let p = match side {
                    Side::Left => &mut self.parking_left,
                    Side::Right => &mut self.parking_right,
                };
                if !kind.is_empty() {
                    *p = if p.kind == kind {
                        ParkingSide::default()
                    } else {
                        ParkingSide {
                            orientation: if parking_is_physical(&kind) {
                                p.orientation.clone()
                            } else {
                                String::new()
                            },
                            kind,
                        }
                    };
                } else if parking_is_physical(&p.kind) {
                    p.orientation = if p.orientation == orientation {
                        String::new()
                    } else {
                        orientation
                    };
                }
                true
            }
            LaneEdit::Cycleway { side, kind } => {
                let slot = match side {
                    Side::Left => &mut self.cycle_left,
                    Side::Right => &mut self.cycle_right,
                };
                match (kind, slot.as_mut()) {
                    (None, None) => return false,
                    (None, Some(_)) => *slot = None,
                    (Some(kind), Some(c)) if c.kind == kind => return false,
                    (Some(kind), Some(c)) => {
                        c.kind = kind;
                        c.advisory &= kind == CycleKind::Lane;
                    }
                    (Some(kind), None) => {
                        *slot = Some(CycleSide {
                            kind,
                            dir: CycleDir::Forward,
                            advisory: false,
                        });
                    }
                }
                true
            }
        }
    }

    /// A side's cycle lane or track.
    pub fn cycle(&self, side: Side) -> Option<CycleSide> {
        match side {
            Side::Left => self.cycle_left,
            Side::Right => self.cycle_right,
        }
    }

    /// The tag changes that make `tags` describe this layout: `(key, new
    /// value or None to remove)`, only keys whose value changes. On a oneway
    /// the plain `lanes` / `turn:lanes` hold the open direction; a two-way
    /// road gets `lanes:forward` / `lanes:backward` unless both are equal and
    /// weren't tagged, and `turn:lanes:forward` / `:backward`. A group
    /// whose lanes all lack a value has no such tag. `lanes` counts only
    /// lanes not marked `vehicle=no`.
    pub fn tag_changes(&self, tags: &Tags) -> Vec<(String, Option<String>)> {
        let mut want: Vec<(String, Option<String>)> = Vec::new();
        let mut put = |k: String, v: Option<String>| want.push((k, v));
        let arrows_value = |d: &DirLanes| {
            d.arrows
                .as_ref()
                .filter(|a| d.count > 0 && a.iter().any(|l| !l.is_empty()))
                .map(|a| format_turn_lanes(a))
        };
        let attr_value = |d: &DirLanes, cat: Category| {
            let list = d.attrs.get(&cat)?;
            (d.count > 0 && list.iter().any(|v| !v.is_empty())).then(|| list.join("|"))
        };
        let two_way = self.forward.is_some() && self.backward.is_some();
        let base = LaneConfig::read_hand(tags, self.left_hand);
        let lanes_changed = (&self.forward, &self.backward, &self.both_ways)
            != (&base.forward, &base.backward, &base.both_ways);
        match (&self.forward, &self.backward) {
            _ if !lanes_changed => {}
            (Some(d), None) | (None, Some(d)) => {
                put("lanes".into(), Some(d.vehicle_count().to_string()));
                put("turn:lanes".into(), arrows_value(d));
                for cat in Category::ALL {
                    put(cat.key().into(), attr_value(d, cat));
                }
                for g in ["forward", "backward", "both_ways"] {
                    put(format!("lanes:{g}"), None);
                    put(format!("turn:lanes:{g}"), None);
                    for cat in Category::ALL {
                        put(format!("{}:{g}", cat.key()), None);
                    }
                }
            }
            (Some(f), Some(b)) => {
                let bw = &self.both_ways;
                let (fc, bc, wc) = (f.vehicle_count(), b.vehicle_count(), bw.vehicle_count());
                put("lanes".into(), Some((fc + bc + wc).to_string()));
                let was_split =
                    tags.get("lanes:forward").is_some() || tags.get("lanes:backward").is_some();
                let split = was_split || fc != bc || wc > 0;
                put("lanes:forward".into(), split.then(|| fc.to_string()));
                put("lanes:backward".into(), split.then(|| bc.to_string()));
                put("lanes:both_ways".into(), (wc > 0).then(|| wc.to_string()));
                // A plain `*:lanes` on a two-way road is replaced once any
                // directional value is written.
                let mut series: Vec<(&str, LaneValueFn<'_>)> =
                    vec![("turn:lanes", Box::new(&arrows_value))];
                for cat in Category::ALL {
                    series.push((cat.key(), Box::new(move |d| attr_value(d, cat))));
                }
                for (base, value) in &series {
                    let vals = [(&f, "forward"), (&b, "backward"), (&bw, "both_ways")]
                        .map(|(d, g)| (g, value(d)));
                    let existing = ["forward", "backward", "both_ways"]
                        .iter()
                        .any(|g| tags.get(&format!("{base}:{g}")).is_some());
                    if existing || vals.iter().any(|(_, v)| v.is_some()) {
                        put((*base).into(), None);
                    }
                    for (g, v) in vals {
                        put(format!("{base}:{g}"), v);
                    }
                }
            }
            (None, None) => {}
        }
        // Contraflow cycling, on a oneway, written only when it changed: the
        // tags it is read from have several spellings.
        let (cf, prev) = (self.contraflow, base.contraflow);
        if let Some(with) = oneway(tags).filter(|_| !two_way && cf != prev) {
            put("oneway:bicycle".into(), cf.map(|_| "no".to_string()));
            // The old `opposite*` values say the same and would outlive the edit.
            for k in [
                "cycleway",
                "cycleway:left",
                "cycleway:right",
                "cycleway:both",
            ] {
                if tags.get(k).is_some_and(|v| v.starts_with("opposite")) {
                    put(k.into(), None);
                }
            }
            let against = if with { "-1" } else { "yes" };
            for side in [Side::Left, Side::Right] {
                let tag_of =
                    |c: Option<Contraflow>| c.filter(|c| c.side == side).and_then(|c| c.kind.tag());
                let (mine, was) = (tag_of(cf), tag_of(prev));
                if mine.is_some() || was.is_some() {
                    let k = format!("cycleway:{}", side.name());
                    put(format!("{k}:oneway"), mine.map(|_| against.to_string()));
                    put(k, mine.map(str::to_string));
                }
            }
        }
        // A side's cycle lane or track, written only for a side whose kind
        // changed. `cycleway:both` and a plain `cycleway` cover both sides at
        // once, so before one side changes they are spelled out per side.
        for side in [Side::Left, Side::Right] {
            let (mine, was) = (
                self.cycle(side).map(|c| c.kind),
                base.cycle(side).map(|c| c.kind),
            );
            if mine == was {
                continue;
            }
            let key = |s: Side| format!("cycleway:{}", s.name());
            for s in [side, side.other()] {
                let after = if s == side {
                    mine
                } else {
                    base.cycle(s).map(|c| c.kind)
                };
                let Some(kind) = after else { continue };
                if tags.get(&key(s)).is_none() {
                    put(key(s), Some(kind.tag().to_string()));
                    for suffix in ["oneway", "lane"] {
                        let from = format!("cycleway:both:{suffix}");
                        if let Some(v) = tags.get(&from) {
                            put(format!("{}:{suffix}", key(s)), Some(v.to_string()));
                        }
                    }
                }
            }
            for shorthand in [
                "cycleway:both",
                "cycleway:both:oneway",
                "cycleway:both:lane",
            ] {
                put(shorthand.into(), None);
            }
            if tags
                .get("cycleway")
                .is_some_and(|v| !v.starts_with("opposite"))
            {
                put("cycleway".into(), None);
            }
            let k = key(side);
            put(k.clone(), mine.map(|m| m.tag().to_string()));
            match mine {
                None => {
                    put(format!("{k}:oneway"), None);
                    put(format!("{k}:lane"), None);
                }
                Some(CycleKind::Lane) => {}
                Some(_) => put(format!("{k}:lane"), None),
            }
        }
        // Parking.
        let (l, r) = (&self.parking_left, &self.parking_right);
        let side_tags = |side: &str, p: &ParkingSide| -> Vec<(String, Option<String>)> {
            vec![
                (
                    format!("parking:{side}"),
                    (!p.kind.is_empty()).then(|| p.kind.clone()),
                ),
                (
                    format!("parking:{side}:orientation"),
                    (!p.orientation.is_empty() && parking_is_physical(&p.kind))
                        .then(|| p.orientation.clone()),
                ),
            ]
        };
        let blank = vec![
            ("parking:both".to_string(), None),
            ("parking:both:orientation".to_string(), None),
            ("parking:left".to_string(), None),
            ("parking:left:orientation".to_string(), None),
            ("parking:right".to_string(), None),
            ("parking:right:orientation".to_string(), None),
        ];
        let mut parking = blank;
        // Parking read from the deprecated keys is written back in the
        // current ones, so the old ones go.
        parking.extend(OLD_PARKING_KEYS.iter().map(|k| (k.to_string(), None)));
        let mut set = |v: Vec<(String, Option<String>)>| {
            for (k, val) in v {
                if let Some(e) = parking.iter_mut().find(|(ek, _)| *ek == k) {
                    e.1 = val;
                }
            }
        };
        // `both` is the shorthand for two identical sides.
        if !l.kind.is_empty() && l == r {
            set(side_tags("both", l));
        } else {
            set(side_tags("left", l));
            set(side_tags("right", r));
        }
        want.extend(parking);
        // Later entries win; keep the last value per key.
        let mut out: Vec<(String, Option<String>)> = Vec::new();
        for (k, v) in want {
            match out.iter_mut().find(|(ek, _)| *ek == k) {
                Some(e) => e.1 = v,
                None => out.push((k, v)),
            }
        }
        out.into_iter()
            .filter(|(k, v)| tags.get(k) != v.as_deref())
            .collect()
    }
}

/// Whether `key` is one the Lanes editor owns: lane counts and per-lane
/// tags, oneway, contraflow cycling and parking.
pub fn is_lane_key(key: &str) -> bool {
    key == "oneway"
        || key == "oneway:bicycle"
        || key.starts_with("lanes")
        || key.contains(":lanes")
        || key.starts_with("cycleway:")
        || key.starts_with("parking:")
}

/// Whether `key` describes the lane structure itself (lane counts and
/// per-lane tags). Pasting removes these when the clipboard lacks them, since
/// stale per-lane values would disagree with the new lane count. Other copied
/// keys (`oneway*`, `cycleway:*`, `parking:*`) are only overwritten, never
/// removed, by a paste.
fn is_lane_structure_key(key: &str) -> bool {
    key.starts_with("lanes") || key.contains(":lanes")
}

/// The lane tags of `tags` as `key=value` lines, for copying.
pub fn lane_tags_text(tags: &Tags) -> String {
    let mut pairs: Vec<_> = tags.iter().filter(|(k, _)| is_lane_key(k)).collect();
    pairs.sort();
    pairs
        .into_iter()
        .map(|(k, v)| format!("{k}={v}\n"))
        .collect()
}

/// The lane tags in pasted text (`key=value` per line, as JOSM and iD copy
/// them; a `\t`-separated pair works too), ignoring other keys.
pub fn parse_lane_tags(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let (k, v) = line.split_once('=').or_else(|| line.split_once('\t'))?;
            let (k, v) = (k.trim(), v.trim());
            (!v.is_empty() && is_lane_key(k)).then(|| (k.to_string(), v.to_string()))
        })
        .collect()
}

/// The changes that apply `pasted` to `tags`: new values set, and lane
/// structure tags (`lanes*`, `*:lanes*`) missing from the paste removed.
/// `oneway*`, `cycleway:*` and `parking:*` on the target are kept unless the
/// paste carries them.
pub fn paste_changes(tags: &Tags, pasted: &[(String, String)]) -> Vec<(String, Option<String>)> {
    let mut out: Vec<(String, Option<String>)> = pasted
        .iter()
        .filter(|(k, v)| tags.get(k) != Some(v.as_str()))
        .map(|(k, v)| (k.clone(), Some(v.clone())))
        .collect();
    let mut gone: Vec<_> = tags
        .iter()
        .map(|(k, _)| k)
        .filter(|k| is_lane_structure_key(k) && !pasted.iter().any(|(pk, _)| pk == *k))
        .collect();
    gone.sort();
    out.extend(gone.into_iter().map(|k| (k.clone(), None)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changes(
        tags: &[(&str, &str)],
        edit: impl FnOnce(&mut LaneConfig),
    ) -> Vec<(String, Option<String>)> {
        let tags = Tags::from(tags);
        let mut c = LaneConfig::read(&tags);
        edit(&mut c);
        let mut out = c.tag_changes(&tags);
        out.sort();
        out
    }

    fn set(k: &str, v: &str) -> (String, Option<String>) {
        (k.to_string(), Some(v.to_string()))
    }

    fn unset(k: &str) -> (String, Option<String>) {
        (k.to_string(), None)
    }

    fn paste(target: &[(&str, &str)], clip: &[(&str, &str)]) -> Vec<(String, Option<String>)> {
        let clip: Vec<(String, String)> = clip
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let mut out = paste_changes(&Tags::from(target), &clip);
        out.sort();
        out
    }

    #[test]
    fn paste_keeps_target_oneway() {
        let out = paste(
            &[("highway", "primary"), ("oneway", "yes"), ("lanes", "1")],
            &[("lanes", "2")],
        );
        assert_eq!(out, vec![set("lanes", "2")]);
    }

    #[test]
    fn paste_keeps_target_cycleway_and_parking() {
        let out = paste(
            &[
                ("cycleway:left", "lane"),
                ("parking:right", "lane"),
                ("oneway:bicycle", "no"),
            ],
            &[("lanes", "2")],
        );
        assert_eq!(out, vec![set("lanes", "2")]);
    }

    #[test]
    fn paste_removes_stale_per_lane_tags() {
        let out = paste(
            &[
                ("lanes", "3"),
                ("turn:lanes", "left|through|right"),
                ("lanes:forward", "2"),
            ],
            &[("lanes", "2")],
        );
        assert_eq!(
            out,
            vec![
                set("lanes", "2"),
                unset("lanes:forward"),
                unset("turn:lanes")
            ]
        );
    }

    #[test]
    fn paste_applies_clipboard_oneway() {
        let out = paste(&[("highway", "primary")], &[("oneway", "yes")]);
        assert_eq!(out, vec![set("oneway", "yes")]);
    }

    #[test]
    fn copy_then_paste_is_identity() {
        let tags = Tags::from([
            ("highway", "primary"),
            ("oneway", "yes"),
            ("lanes", "2"),
            ("turn:lanes", "left|right"),
            ("cycleway:right", "lane"),
            ("parking:left", "no"),
        ]);
        let pasted = parse_lane_tags(&lane_tags_text(&tags));
        assert!(paste_changes(&tags, &pasted).is_empty());
    }

    #[test]
    fn lanes_split_mismatch() {
        let t = Tags::from([
            ("lanes", "4"),
            ("lanes:forward", "2"),
            ("lanes:backward", "1"),
        ]);
        assert!(lanes_split_issue(&t).is_some());
        let t = Tags::from([
            ("lanes", "3"),
            ("lanes:forward", "2"),
            ("lanes:backward", "1"),
        ]);
        assert!(lanes_split_issue(&t).is_none());
    }

    #[test]
    fn reading_and_writing_back_unchanged_is_no_change() {
        for tags in [
            &[("highway", "primary"), ("lanes", "2")][..],
            &[
                ("highway", "primary"),
                ("lanes", "3"),
                ("lanes:forward", "2"),
                ("lanes:backward", "1"),
                ("turn:lanes:forward", "left|through;right"),
            ][..],
            &[
                ("highway", "primary"),
                ("oneway", "yes"),
                ("lanes", "2"),
                ("turn:lanes", "left|through"),
            ][..],
        ] {
            assert_eq!(changes(tags, |_| {}), [], "{tags:?}");
        }
    }

    #[test]
    fn adding_a_lane_one_way_splits_the_counts() {
        let c = changes(&[("highway", "primary"), ("lanes", "2")], |c| {
            assert!(c.apply(LaneEdit::Count {
                group: Group::Forward,
                add: true
            }));
        });
        assert_eq!(
            c,
            [
                set("lanes", "3"),
                set("lanes:backward", "1"),
                set("lanes:forward", "2")
            ]
        );
    }

    #[test]
    fn arrows_are_toggled_per_lane_and_written_in_order() {
        let c = changes(
            &[
                ("highway", "primary"),
                ("lanes:forward", "2"),
                ("lanes:backward", "1"),
                ("lanes", "3"),
            ],
            |c| {
                for (lane, arrow) in [(0, Arrow::Left), (1, Arrow::Right), (1, Arrow::Through)] {
                    assert!(c.apply(LaneEdit::Arrow {
                        group: Group::Forward,
                        lane,
                        arrow
                    }));
                }
            },
        );
        assert_eq!(c, [set("turn:lanes:forward", "left|through;right")]);

        // Turning the last arrow off removes the tag.
        let c = changes(
            &[
                ("highway", "primary"),
                ("oneway", "yes"),
                ("lanes", "1"),
                ("turn:lanes", "left"),
            ],
            |c| {
                c.apply(LaneEdit::Arrow {
                    group: Group::Forward,
                    lane: 0,
                    arrow: Arrow::Left,
                });
            },
        );
        assert_eq!(c, [unset("turn:lanes")]);
    }

    #[test]
    fn removing_a_lane_drops_its_arrows_and_keeps_one() {
        let c = changes(
            &[
                ("highway", "primary"),
                ("oneway", "yes"),
                ("lanes", "2"),
                ("turn:lanes", "left|through"),
            ],
            |c| {
                assert!(c.apply(LaneEdit::Count {
                    group: Group::Forward,
                    add: false
                }));
                assert!(!c.apply(LaneEdit::Count {
                    group: Group::Forward,
                    add: false
                }));
                // A oneway has no backward lanes to change.
                assert!(!c.apply(LaneEdit::Count {
                    group: Group::Backward,
                    add: true
                }));
            },
        );
        assert_eq!(c, [set("lanes", "1"), set("turn:lanes", "left")]);
    }

    #[test]
    fn a_two_way_plain_turn_lanes_is_replaced_by_the_directional_keys() {
        let c = changes(
            &[
                ("highway", "primary"),
                ("lanes", "2"),
                ("turn:lanes", "left"),
            ],
            |c| {
                c.apply(LaneEdit::Arrow {
                    group: Group::Backward,
                    lane: 0,
                    arrow: Arrow::Through,
                });
            },
        );
        assert_eq!(
            c,
            [unset("turn:lanes"), set("turn:lanes:backward", "through")]
        );
    }

    #[test]
    fn a_bike_only_lane_is_painted_but_not_counted_in_lanes() {
        let tags = &[
            ("highway", "primary"),
            ("oneway", "yes"),
            ("lanes", "2"),
            ("vehicle:lanes", "yes|yes|no"),
            ("bicycle:lanes", "yes|yes|designated"),
        ];
        let c = LaneConfig::read(&Tags::from(tags));
        assert_eq!(c.forward.as_ref().unwrap().count, 3);
        assert_eq!(changes(tags, |_| {}), []);
        // Opening the bike lane to cars makes it count.
        let c = changes(tags, |c| {
            c.apply(LaneEdit::Attr {
                group: Group::Forward,
                lane: 2,
                cat: Category::Vehicle,
                value: "no".into(),
            });
        });
        assert_eq!(c, [set("lanes", "3"), set("vehicle:lanes", "yes|yes|")]);
    }

    #[test]
    fn access_values_toggle_and_use_directional_keys_on_a_two_way_road() {
        let c = changes(&[("highway", "primary"), ("lanes", "2")], |c| {
            for g in [Group::Forward, Group::Backward] {
                c.apply(LaneEdit::Attr {
                    group: g,
                    lane: 0,
                    cat: Category::Bus,
                    value: "designated".into(),
                });
            }
            // Choosing the same value again clears it.
            c.apply(LaneEdit::Attr {
                group: Group::Backward,
                lane: 0,
                cat: Category::Bus,
                value: "designated".into(),
            });
        });
        assert_eq!(c, [set("psv:lanes:forward", "designated")]);
    }

    #[test]
    fn shared_centre_lanes_have_their_own_count_and_arrows() {
        let c = changes(
            &[
                ("highway", "primary"),
                ("lanes", "2"),
                ("lanes:forward", "1"),
                ("lanes:backward", "1"),
            ],
            |c| {
                assert!(c.apply(LaneEdit::Count {
                    group: Group::BothWays,
                    add: true
                }));
                assert!(c.apply(LaneEdit::Arrow {
                    group: Group::BothWays,
                    lane: 0,
                    arrow: Arrow::Left
                }));
            },
        );
        assert_eq!(
            c,
            [
                set("lanes", "3"),
                set("lanes:both_ways", "1"),
                set("turn:lanes:both_ways", "left"),
            ]
        );
        let tags = &[
            ("highway", "primary"),
            ("lanes", "3"),
            ("lanes:forward", "1"),
            ("lanes:backward", "1"),
            ("lanes:both_ways", "1"),
            ("turn:lanes:both_ways", "left"),
        ];
        assert_eq!(changes(tags, |_| {}), []);
        // Removing it drops its tags.
        let c = changes(tags, |c| {
            c.apply(LaneEdit::Count {
                group: Group::BothWays,
                add: false,
            });
        });
        assert!(c.contains(&unset("lanes:both_ways")));
        assert!(c.contains(&unset("turn:lanes:both_ways")));
        assert!(c.contains(&set("lanes", "2")));
    }

    #[test]
    fn merge_arrows_round_trip() {
        let tags = &[
            ("highway", "primary"),
            ("oneway", "yes"),
            ("lanes", "2"),
            ("turn:lanes", "through|merge_to_left"),
        ];
        assert_eq!(changes(tags, |_| {}), []);
    }

    #[test]
    fn contraflow_cycling_on_a_oneway() {
        let base = &[("highway", "residential"), ("oneway", "yes")][..];
        let cf = |side, kind| LaneEdit::Contraflow(Some(Contraflow { side, kind }));
        let c = changes(base, |c| {
            assert!(c.apply(cf(Side::Left, ContraflowKind::Lane)));
        });
        assert_eq!(
            c,
            [
                set("cycleway:left", "lane"),
                set("cycleway:left:oneway", "-1"),
                set("oneway:bicycle", "no"),
            ]
        );
        let c = changes(base, |c| {
            c.apply(cf(Side::Right, ContraflowKind::Shared));
        });
        assert_eq!(c, [set("oneway:bicycle", "no")]);
        let tagged = &[
            ("highway", "residential"),
            ("oneway", "yes"),
            ("oneway:bicycle", "no"),
            ("cycleway:right", "track"),
            ("cycleway:right:oneway", "-1"),
        ];
        assert_eq!(changes(tagged, |_| {}), []);
        let c = changes(tagged, |c| {
            c.apply(LaneEdit::Contraflow(None));
        });
        assert_eq!(
            c,
            [
                unset("cycleway:right"),
                unset("cycleway:right:oneway"),
                unset("oneway:bicycle")
            ]
        );
        // Not on a two-way road.
        let mut two = LaneConfig::read(&Tags::from([("highway", "residential")]));
        assert!(!two.apply(cf(Side::Left, ContraflowKind::Lane)));
    }

    fn cycleway(side: Side, kind: Option<CycleKind>) -> LaneEdit {
        LaneEdit::Cycleway { side, kind }
    }

    #[test]
    fn a_side_gets_a_cycle_lane_changes_kind_or_loses_it() {
        let bare = &[("highway", "secondary")][..];
        let c = changes(bare, |c| {
            assert!(c.apply(cycleway(Side::Right, Some(CycleKind::Lane))));
        });
        assert_eq!(c, [set("cycleway:right", "lane")]);
        // The same kind again is no change.
        let mut same = LaneConfig::read(&Tags::from([
            ("highway", "secondary"),
            ("cycleway:right", "lane"),
        ]));
        assert!(!same.apply(cycleway(Side::Right, Some(CycleKind::Lane))));
        assert!(!same.apply(cycleway(Side::Left, None)));
        // Another kind replaces it, and an advisory dash goes: only a lane has one.
        let lane = &[
            ("highway", "secondary"),
            ("cycleway:right", "lane"),
            ("cycleway:right:lane", "advisory"),
        ][..];
        let c = changes(lane, |c| {
            c.apply(cycleway(Side::Right, Some(CycleKind::Track)));
        });
        assert_eq!(
            c,
            [set("cycleway:right", "track"), unset("cycleway:right:lane")]
        );
        // Removing clears the side's own keys.
        let tagged = &[
            ("highway", "secondary"),
            ("cycleway:right", "track"),
            ("cycleway:right:oneway", "no"),
        ][..];
        let c = changes(tagged, |c| {
            assert!(c.apply(cycleway(Side::Right, None)));
        });
        assert_eq!(c, [unset("cycleway:right"), unset("cycleway:right:oneway")]);
        // A oneway gets one too.
        let oneway = &[("highway", "residential"), ("oneway", "yes")][..];
        let c = changes(oneway, |c| {
            c.apply(cycleway(Side::Right, Some(CycleKind::SharedLane)));
        });
        assert_eq!(c, [set("cycleway:right", "shared_lane")]);
    }

    #[test]
    fn changing_one_side_spells_out_the_shorthand_for_the_other() {
        // `cycleway:both` and its direction go to the side that stays.
        let both = &[
            ("highway", "secondary"),
            ("cycleway:both", "lane"),
            ("cycleway:both:oneway", "no"),
        ][..];
        let c = changes(both, |c| {
            c.apply(cycleway(Side::Right, None));
        });
        assert_eq!(
            c,
            [
                unset("cycleway:both"),
                unset("cycleway:both:oneway"),
                set("cycleway:left", "lane"),
                set("cycleway:left:oneway", "no"),
            ]
        );
        // A plain `cycleway` means both sides of a two-way road.
        let plain = &[("highway", "secondary"), ("cycleway", "lane")][..];
        let c = changes(plain, |c| {
            c.apply(cycleway(Side::Right, Some(CycleKind::Track)));
        });
        assert_eq!(
            c,
            [
                unset("cycleway"),
                set("cycleway:left", "lane"),
                set("cycleway:right", "track"),
            ]
        );
        // Written back, the road reads as the edit says.
        let mut tags = Tags::from(plain);
        for (k, v) in c {
            match v {
                Some(v) => tags.insert(k, v),
                None => tags.remove(&k),
            };
        }
        let read = LaneConfig::read(&tags);
        assert_eq!(read.cycle_left.map(|c| c.kind), Some(CycleKind::Lane));
        assert_eq!(read.cycle_right.map(|c| c.kind), Some(CycleKind::Track));
    }

    fn sides(tags: &[(&str, &str)]) -> (Option<CycleSide>, Option<CycleSide>) {
        let c = LaneConfig::read(&Tags::from(tags));
        (c.cycle_left, c.cycle_right)
    }

    fn lane(dir: CycleDir) -> Option<CycleSide> {
        Some(CycleSide {
            kind: CycleKind::Lane,
            dir,
            advisory: false,
        })
    }

    #[test]
    fn cycle_lanes_go_with_the_traffic_beside_them_on_a_two_way_road() {
        let (l, r) = sides(&[("highway", "secondary"), ("cycleway:both", "lane")]);
        assert_eq!((l, r), (lane(CycleDir::Backward), lane(CycleDir::Forward)));
        // A plain `cycleway` means both sides; a side's own key wins.
        let (l, r) = sides(&[
            ("highway", "secondary"),
            ("cycleway", "lane"),
            ("cycleway:left", "no"),
        ]);
        assert_eq!((l, r), (None, lane(CycleDir::Forward)));
        let (_, r) = sides(&[
            ("highway", "secondary"),
            ("cycleway:right", "track"),
            ("cycleway:right:oneway", "no"),
        ]);
        assert_eq!(
            r.map(|s| (s.kind, s.dir)),
            Some((CycleKind::Track, CycleDir::Both))
        );
        for none in ["no", "separate", "shoulder", "opposite"] {
            assert_eq!(
                sides(&[("highway", "secondary"), ("cycleway:both", none)]),
                (None, None)
            );
        }
    }

    #[test]
    fn a_left_lane_on_a_oneway_is_contraflow_only_with_oneway_bicycle_no() {
        let base = [
            ("highway", "secondary"),
            ("oneway", "yes"),
            ("cycleway:left", "lane"),
        ];
        assert_eq!(sides(&base).0, lane(CycleDir::Forward));
        let c = LaneConfig::read(&Tags::from(&base[..]));
        assert_eq!(c.contraflow, None);
        let mut t = base.to_vec();
        t.push(("oneway:bicycle", "no"));
        assert_eq!(sides(&t).0, lane(CycleDir::Backward));
        let c = LaneConfig::read(&Tags::from(&t[..]));
        assert_eq!(
            c.contraflow,
            Some(Contraflow {
                side: Side::Left,
                kind: ContraflowKind::Lane
            })
        );
        // An explicit `:oneway` wins.
        t.push(("cycleway:left:oneway", "yes"));
        assert_eq!(sides(&t).0, lane(CycleDir::Forward));
        // Against the node order the driver's left is the way's right.
        let (l, r) = sides(&[
            ("highway", "secondary"),
            ("oneway", "-1"),
            ("oneway:bicycle", "no"),
            ("cycleway:right", "lane"),
        ]);
        assert_eq!((l, r), (None, lane(CycleDir::Forward)));
    }

    #[test]
    fn removing_a_lane_takes_its_arrows_and_access_with_it() {
        let tags = [
            ("highway", "primary"),
            ("oneway", "yes"),
            ("lanes", "3"),
            ("turn:lanes", "left|through|right"),
            ("bicycle:lanes", "|designated|"),
        ];
        let t = Tags::from(&tags[..]);
        let mut c = LaneConfig::read(&t);
        assert!(c.apply(LaneEdit::Remove {
            group: Group::Forward,
            lane: 1
        }));
        let d = c.forward.as_ref().unwrap();
        assert_eq!(d.count, 2);
        assert_eq!(d.arrows.as_ref().unwrap().len(), 2);
        assert_eq!(d.arrows.as_ref().unwrap()[0], vec![Arrow::Left]);
        assert_eq!(d.arrows.as_ref().unwrap()[1], vec![Arrow::Right]);
        assert_eq!(d.attr(Category::Bicycle, 0), "");
        assert_eq!(d.attr(Category::Bicycle, 1), "");
        let out = c.tag_changes(&t);
        assert!(out.contains(&set("lanes", "2")));
        assert!(out.contains(&set("turn:lanes", "left|right")));
        assert!(out.contains(&("bicycle:lanes".to_string(), None)));
        // The last lane of a direction stays; so do out-of-range ones.
        let mut one =
            LaneConfig::read(&Tags::from([("highway", "residential"), ("oneway", "yes")]));
        assert!(!one.apply(LaneEdit::Remove {
            group: Group::Forward,
            lane: 0
        }));
        assert!(!c.apply(LaneEdit::Remove {
            group: Group::Forward,
            lane: 5
        }));
    }

    #[test]
    fn inserting_a_lane_shifts_the_ones_after_it() {
        let tags = [
            ("highway", "primary"),
            ("oneway", "yes"),
            ("lanes", "2"),
            ("turn:lanes", "left|right"),
            ("bicycle:lanes", "designated|"),
        ];
        let t = Tags::from(&tags[..]);
        let mut c = LaneConfig::read(&t);
        assert!(c.apply(LaneEdit::Insert {
            group: Group::Forward,
            at: 1,
            defaults: vec![(Category::Bus, "designated".to_string())],
        }));
        let d = c.forward.as_ref().unwrap();
        assert_eq!(d.count, 3);
        let arrows = d.arrows.as_ref().unwrap();
        assert_eq!(
            (&arrows[0], &arrows[1], &arrows[2]),
            (&vec![Arrow::Left], &vec![], &vec![Arrow::Right])
        );
        assert_eq!(d.attr(Category::Bicycle, 0), "designated");
        assert_eq!(d.attr(Category::Bicycle, 1), "");
        assert_eq!(d.attr(Category::Bus, 1), "designated");
        assert_eq!(d.attr(Category::Bus, 2), "");
        let out = c.tag_changes(&t);
        assert!(out.contains(&set("lanes", "3")));
        assert!(out.contains(&set("turn:lanes", "left|none|right")));
        // Either end is allowed; past the end is not.
        let n = d.count as usize;
        assert!(c.apply(LaneEdit::Insert {
            group: Group::Forward,
            at: 0,
            defaults: vec![]
        }));
        assert!(c.apply(LaneEdit::Insert {
            group: Group::Forward,
            at: n + 1,
            defaults: vec![]
        }));
        assert!(!c.apply(LaneEdit::Insert {
            group: Group::Forward,
            at: 99,
            defaults: vec![]
        }));
    }

    #[test]
    fn left_hand_traffic_puts_the_contraflow_lane_on_the_drivers_right() {
        // The same tags: a lane on the way's right of a oneway (along the
        // node order) is the contraflow one when traffic keeps left.
        let tags = Tags::from([
            ("highway", "secondary"),
            ("oneway", "yes"),
            ("oneway:bicycle", "no"),
            ("cycleway:right", "lane"),
        ]);
        let rh = LaneConfig::read_hand(&tags, false);
        let lh = LaneConfig::read_hand(&tags, true);
        assert_eq!(rh.cycle_right.map(|c| c.dir), Some(CycleDir::Forward));
        assert_eq!(lh.cycle_right.map(|c| c.dir), Some(CycleDir::Backward));
        assert_eq!(
            lh.contraflow,
            Some(Contraflow {
                side: Side::Right,
                kind: ContraflowKind::Lane
            })
        );
        // Without a lane the shared contraflow sits on the same side.
        let shared = Tags::from([
            ("highway", "residential"),
            ("oneway", "yes"),
            ("oneway:bicycle", "no"),
        ]);
        assert_eq!(
            LaneConfig::read_hand(&shared, false)
                .contraflow
                .map(|c| c.side),
            Some(Side::Left)
        );
        assert_eq!(
            LaneConfig::read_hand(&shared, true)
                .contraflow
                .map(|c| c.side),
            Some(Side::Right)
        );
    }

    #[test]
    fn left_hand_traffic_flips_an_untagged_two_way_cycle_lane() {
        let tags = Tags::from([("highway", "residential"), ("cycleway:both", "lane")]);
        let rh = LaneConfig::read_hand(&tags, false);
        assert_eq!(rh.cycle_left.map(|c| c.dir), Some(CycleDir::Backward));
        assert_eq!(rh.cycle_right.map(|c| c.dir), Some(CycleDir::Forward));
        let lh = LaneConfig::read_hand(&tags, true);
        assert_eq!(lh.cycle_left.map(|c| c.dir), Some(CycleDir::Forward));
        assert_eq!(lh.cycle_right.map(|c| c.dir), Some(CycleDir::Backward));
    }

    #[test]
    fn editing_with_left_hand_traffic_writes_nothing_for_unchanged_lanes() {
        let tags = Tags::from([
            ("highway", "secondary"),
            ("oneway", "yes"),
            ("oneway:bicycle", "no"),
            ("cycleway:right", "lane"),
        ]);
        let c = LaneConfig::read_hand(&tags, true);
        assert!(c.tag_changes(&tags).is_empty());
    }

    #[test]
    fn the_old_opposite_values_are_contraflow() {
        let tags = [
            ("highway", "residential"),
            ("oneway", "yes"),
            ("cycleway", "opposite_lane"),
        ];
        assert_eq!(sides(&tags), (lane(CycleDir::Backward), None));
        let c = LaneConfig::read(&Tags::from(&tags[..]));
        assert_eq!(c.contraflow.map(|c| c.kind), Some(ContraflowKind::Lane));
        // Unchanged, nothing is written; removed, the old value goes too.
        assert_eq!(changes(&tags, |_| {}), []);
        let out = changes(&tags, |c| {
            c.apply(LaneEdit::Contraflow(None));
        });
        assert_eq!(out, [unset("cycleway")]);
        let c = LaneConfig::read(&Tags::from([
            ("highway", "residential"),
            ("oneway", "yes"),
            ("cycleway", "opposite"),
        ]));
        assert_eq!(c.contraflow.map(|c| c.kind), Some(ContraflowKind::Shared));
    }

    #[test]
    fn an_advisory_lane_is_marked() {
        let (_, r) = sides(&[
            ("highway", "residential"),
            ("cycleway:right", "lane"),
            ("cycleway:right:lane", "advisory"),
        ]);
        assert!(r.unwrap().advisory);
    }

    #[test]
    fn a_plain_lanes_list_on_a_two_way_road_is_split_by_direction() {
        let tags = Tags::from([
            ("highway", "secondary"),
            ("lanes", "4"),
            ("bus:lanes", "designated|||yes"),
        ]);
        let c = LaneConfig::read(&tags);
        let f = c.forward.as_ref().unwrap();
        let b = c.backward.as_ref().unwrap();
        // Backward lanes are listed from the way's left edge, their driver's
        // rightmost lane.
        assert_eq!(b.attr(Category::BusOnly, 0), "");
        assert_eq!(b.attr(Category::BusOnly, 1), "designated");
        assert_eq!(f.attr(Category::BusOnly, 1), "yes");
        // Not one value per lane: ignored.
        let c = LaneConfig::read(&Tags::from([
            ("highway", "secondary"),
            ("lanes", "4"),
            ("bus:lanes", "designated|"),
        ]));
        assert!(!c.forward.unwrap().attrs.contains_key(&Category::BusOnly));
    }

    #[test]
    fn moving_a_lane_keeps_bus_and_hov_lanes_in_step() {
        let tags = &[
            ("highway", "primary"),
            ("oneway", "yes"),
            ("lanes", "2"),
            ("hov:lanes", "designated|"),
        ][..];
        let out = changes(tags, |c| {
            assert!(c.apply(LaneEdit::Move {
                group: Group::Forward,
                lane: 0,
                left: false
            }));
        });
        assert_eq!(out, [set("hov:lanes", "|designated")]);
    }

    #[test]
    fn parking_collapses_to_both_and_orients_only_physical_parking() {
        let edit = |side, kind: &str, orientation: &str| LaneEdit::Parking {
            side,
            kind: kind.into(),
            orientation: orientation.into(),
        };
        let c = changes(&[("highway", "residential")], |c| {
            c.apply(edit(Side::Left, "lane", ""));
            c.apply(edit(Side::Right, "lane", ""));
            c.apply(edit(Side::Left, "", "parallel"));
            c.apply(edit(Side::Right, "", "parallel"));
        });
        assert_eq!(
            c,
            [
                set("parking:both", "lane"),
                set("parking:both:orientation", "parallel")
            ]
        );
        // Splitting the sides rewrites `both`.
        let c = changes(
            &[("highway", "residential"), ("parking:both", "lane")],
            |c| {
                c.apply(edit(Side::Right, "no", ""));
            },
        );
        assert_eq!(
            c,
            [
                unset("parking:both"),
                set("parking:left", "lane"),
                set("parking:right", "no")
            ]
        );
        // `no` takes no orientation.
        let mut cfg = LaneConfig::read(&Tags::from([("parking:left", "no")]));
        cfg.apply(edit(Side::Left, "", "diagonal"));
        assert_eq!(cfg.parking_left.orientation, "");
    }

    fn parking(pairs: &[(&str, &str)]) -> (ParkingSide, ParkingSide) {
        let mut all = vec![("highway", "residential")];
        all.extend_from_slice(pairs);
        let c = LaneConfig::read(&Tags::from_iter(all));
        (c.parking_left, c.parking_right)
    }

    fn side(kind: &str, orientation: &str) -> ParkingSide {
        ParkingSide {
            kind: kind.into(),
            orientation: orientation.into(),
        }
    }

    #[test]
    fn deprecated_parking_lane_keys_are_read_as_the_current_ones() {
        // Orientation on the side, where on the orientation's own key.
        let (l, r) = parking(&[
            ("parking:lane:both", "parallel"),
            ("parking:lane:both:parallel", "half_on_kerb"),
        ]);
        assert_eq!(
            (l, r),
            (
                side("half_on_kerb", "parallel"),
                side("half_on_kerb", "parallel")
            )
        );
        // No `where` key: on the street.
        let (l, r) = parking(&[
            ("parking:lane:left", "diagonal"),
            ("parking:lane:right", "no_parking"),
        ]);
        assert_eq!((l, r), (side("lane", "diagonal"), side("no", "")));
        let (l, _) = parking(&[
            ("parking:lane:left", "perpendicular"),
            ("parking:lane:left:perpendicular", "on_kerb"),
        ]);
        assert_eq!(l, side("on_kerb", "perpendicular"));
        let (l, _) = parking(&[("parking:lane:left", "marked")]);
        assert_eq!(l, side("lane", ""));
        // The current keys win over the old ones.
        let (l, _) = parking(&[
            ("parking:left", "street_side"),
            ("parking:lane:left", "parallel"),
        ]);
        assert_eq!(l, side("street_side", ""));
    }

    #[test]
    fn editing_a_road_with_old_parking_keys_writes_the_current_ones() {
        let tags = Tags::from([
            ("highway", "residential"),
            ("parking:lane:both", "parallel"),
            ("parking:lane:both:parallel", "street_side"),
        ]);
        let cfg = LaneConfig::read(&tags);
        let c = cfg.tag_changes(&tags);
        assert!(c.contains(&set("parking:both", "street_side")));
        assert!(c.contains(&set("parking:both:orientation", "parallel")));
        assert!(c.contains(&unset("parking:lane:both")));
        assert!(c.contains(&unset("parking:lane:both:parallel")));
    }

    #[test]
    fn lanes_move_with_their_arrows_and_access_values() {
        let c = changes(
            &[
                ("highway", "primary"),
                ("oneway", "yes"),
                ("lanes", "2"),
                ("turn:lanes", "left|through"),
                ("bicycle:lanes", "no|yes"),
            ],
            |c| {
                assert!(c.apply(LaneEdit::Move {
                    group: Group::Forward,
                    lane: 0,
                    left: false
                }));
                // Nothing to the left of the first lane or right of the last.
                assert!(!c.apply(LaneEdit::Move {
                    group: Group::Forward,
                    lane: 0,
                    left: true
                }));
                assert!(!c.apply(LaneEdit::Move {
                    group: Group::Forward,
                    lane: 1,
                    left: false
                }));
            },
        );
        assert_eq!(
            c,
            [
                set("bicycle:lanes", "yes|no"),
                set("turn:lanes", "through|left")
            ]
        );
    }

    #[test]
    fn new_lanes_take_the_defaults_and_set_all_toggles() {
        let tags = &[("highway", "primary"), ("oneway", "yes"), ("lanes", "1")];
        let c = changes(tags, |c| {
            c.apply(LaneEdit::AddLane {
                group: Group::Forward,
                defaults: vec![(Category::Bus, "designated".into())],
            });
        });
        assert_eq!(c, [set("lanes", "2"), set("psv:lanes", "|designated")]);
        let c = changes(tags, |c| {
            c.apply(LaneEdit::SetAll(vec![(Category::Bicycle, "yes".into())]));
        });
        assert_eq!(c, [set("bicycle:lanes", "yes")]);
        let c = changes(
            &[
                ("highway", "primary"),
                ("oneway", "yes"),
                ("lanes", "1"),
                ("bicycle:lanes", "yes"),
            ],
            |c| {
                c.apply(LaneEdit::SetAll(vec![(Category::Bicycle, "yes".into())]));
            },
        );
        assert_eq!(c, [unset("bicycle:lanes")]);
    }

    #[test]
    fn pasting_replaces_the_lane_tags_only() {
        let pasted = parse_lane_tags(
            "highway=primary\nlanes = 3\noneway=yes\nturn:lanes=left|through|through;right\nname=x\nlanes:forward=",
        );
        assert_eq!(
            pasted,
            [
                ("lanes".to_string(), "3".to_string()),
                ("oneway".to_string(), "yes".to_string()),
                (
                    "turn:lanes".to_string(),
                    "left|through|through;right".to_string()
                ),
            ]
        );
        let tags = Tags::from([
            ("highway", "primary"),
            ("name", "Main"),
            ("lanes", "3"),
            ("lanes:forward", "2"),
            ("parking:both", "lane"),
        ]);
        let mut c = paste_changes(&tags, &pasted);
        c.sort();
        assert_eq!(
            c,
            [
                unset("lanes:forward"),
                set("oneway", "yes"),
                set("turn:lanes", "left|through|through;right"),
            ]
        );
        assert_eq!(
            lane_tags_text(&Tags::from([
                ("name", "x"),
                ("lanes", "2"),
                ("oneway", "yes")
            ])),
            "lanes=2\noneway=yes\n"
        );
    }
}
