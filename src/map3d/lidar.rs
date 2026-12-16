//! LIDAR point clouds among the tilted map's buildings, so a building's
//! height and roof can be checked against what was measured.
//!
//! The points come from an [Entwine Point Tile](https://entwine.io/en/latest/entwine-point-tile.html)
//! (EPT) octree such as USGS 3DEP's public archive on AWS, which is already
//! in Web Mercator (EPSG:3857), the map's own coordinates. Each octree node
//! is a LAZ file of points spread evenly over its cube; the levels add up
//! (a child holds points its parent does not), so a view draws every node
//! from the root down to the depth it needs, finer near the eye.
//!
//! Heights are measured above the ground, like the buildings' heights:
//! ground-classified points feed a grid of ground elevations ([`Ground`])
//! that each node's points are leveled against as it loads. Ground points
//! themselves are not drawn (the imagery shows the ground), nor are noise
//! and water.
//!
//! Nodes and hierarchy pages load on worker threads; [`frame`], called on
//! the main thread as the buildings are painted, picks what the view needs,
//! queues what is missing and puts what has arrived on the GPU.

use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use super::gpu::PointVertex;
use crate::coordinates::MercatorProjector;
use crate::http::{HttpClient, HttpRequest};
use crate::idle_tracker::IdleTracker;

/// The cloud shown until datasets can be picked by place: USGS 3DEP's 2022
/// survey of the Twin Cities.
pub const DEFAULT_EPT_URL: &str =
    "https://s3-us-west-2.amazonaws.com/usgs-lidar-public/MN_CentralMissRiver_4_B22/ept.json";

/// Environment variable naming another EPT (its `ept.json` URL) to show.
pub const EPT_URL_ENV: &str = "OSM_GPUI_LIDAR_EPT";

/// Below this zoom no points are drawn: too many nodes to load for too
/// little to see.
pub const MIN_ZOOM: f64 = 15.0;

/// Most points one view draws.
const POINT_BUDGET: u64 = 4_000_000;
/// Most points kept on the GPU; past it the least recently drawn nodes go.
const RESIDENT_BUDGET: u64 = 10_000_000;
/// A node is split while its points are further apart on screen than this
/// (logical pixels). Points are drawn at least two device pixels across.
const REFINE_PX: f64 = 2.5;
/// Downloads at once.
const WORKERS: usize = 6;
/// Points drawn this many times their node's spacing across.
const RADIUS_PER_SPACING: f64 = 0.5;
/// Web Mercator's sphere radius: `y / R` gives the latitude's isometric
/// coordinate, whose `cosh` is the Mercator scale factor there.
const MERCATOR_R: f64 = 6_378_137.0;

/// A node of the octree: depth and position in the grid at that depth.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key {
    pub d: u32,
    pub x: u32,
    pub y: u32,
    pub z: u32,
}

impl Key {
    pub const ROOT: Key = Key {
        d: 0,
        x: 0,
        y: 0,
        z: 0,
    };

    /// `"D-X-Y-Z"`, as EPT names nodes.
    pub fn parse(s: &str) -> Option<Key> {
        let mut it = s.split('-').map(|p| p.parse::<u32>().ok());
        let key = Key {
            d: it.next()??,
            x: it.next()??,
            y: it.next()??,
            z: it.next()??,
        };
        it.next().is_none().then_some(key)
    }

    pub fn children(self) -> [Key; 8] {
        let mut out = [self; 8];
        for (i, k) in out.iter_mut().enumerate() {
            let i = i as u32;
            *k = Key {
                d: self.d + 1,
                x: self.x * 2 + (i & 1),
                y: self.y * 2 + ((i >> 1) & 1),
                z: self.z * 2 + ((i >> 2) & 1),
            };
        }
        out
    }
}

impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}-{}-{}-{}", self.d, self.x, self.y, self.z)
    }
}

/// An EPT's metadata (`ept.json`): what is needed to find and place nodes.
#[derive(Debug, Clone, PartialEq)]
pub struct Ept {
    /// The URL `ept.json` is in, ending in `/`.
    pub base: String,
    /// The dataset's name: the last part of `base`.
    pub name: String,
    /// The root cube: min x, y, z, max x, y, z (EPSG:3857 metres).
    pub bounds: [f64; 6],
    /// Points across a node, along each axis.
    pub span: f64,
}

impl Ept {
    /// Read `ept.json` (fetched from `url`). Only LAZ data in EPSG:3857 is
    /// taken: anything else would need reprojecting.
    pub fn parse(url: &str, json: &str) -> Result<Ept, String> {
        let v: serde_json::Value =
            serde_json::from_str(json).map_err(|e| format!("ept.json: {e}"))?;
        let data_type = v["dataType"].as_str().unwrap_or("");
        if data_type != "laszip" {
            return Err(format!("ept.json: data type {data_type:?}, not laszip"));
        }
        let srs = &v["srs"];
        let horizontal = srs["horizontal"]
            .as_str()
            .map(str::to_string)
            .or_else(|| srs["horizontal"].as_u64().map(|n| n.to_string()));
        if horizontal.as_deref() != Some("3857") {
            return Err(format!("ept.json: SRS {horizontal:?}, not EPSG:3857"));
        }
        let b: Vec<f64> = v["bounds"]
            .as_array()
            .map(|a| a.iter().filter_map(serde_json::Value::as_f64).collect())
            .unwrap_or_default();
        let bounds: [f64; 6] = b
            .try_into()
            .map_err(|_| "ept.json: bounds is not six numbers".to_string())?;
        let span = v["span"].as_f64().unwrap_or(128.0);
        let base = match url.rfind('/') {
            Some(i) => url[..=i].to_string(),
            None => return Err(format!("not a URL: {url}")),
        };
        let name = base
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or("")
            .to_string();
        Ok(Ept {
            base,
            name,
            bounds,
            span,
        })
    }

    /// `key`'s cube: min x, y, z, max x, y, z.
    pub fn node_bounds(&self, key: Key) -> [f64; 6] {
        let n = f64::from(1u32 << key.d.min(31));
        let size = |axis: usize| (self.bounds[axis + 3] - self.bounds[axis]) / n;
        let (sx, sy, sz) = (size(0), size(1), size(2));
        let x0 = self.bounds[0] + f64::from(key.x) * sx;
        let y0 = self.bounds[1] + f64::from(key.y) * sy;
        let z0 = self.bounds[2] + f64::from(key.z) * sz;
        [x0, y0, z0, x0 + sx, y0 + sy, z0 + sz]
    }

    /// How far apart `key`'s points are, roughly (metres).
    pub fn spacing(&self, key: Key) -> f64 {
        let width = self.bounds[3] - self.bounds[0];
        width / f64::from(1u32 << key.d.min(31)) / self.span
    }

    fn hierarchy_url(&self, key: Key) -> String {
        format!("{}ept-hierarchy/{key}.json", self.base)
    }

    fn data_url(&self, key: Key) -> String {
        format!("{}ept-data/{key}.laz", self.base)
    }
}

/// Read a hierarchy page: node name to point count, -1 for a node whose
/// own page has to be fetched to go further.
pub fn parse_hierarchy(json: &str) -> Result<HashMap<Key, i64>, String> {
    let v: HashMap<String, i64> =
        serde_json::from_str(json).map_err(|e| format!("hierarchy: {e}"))?;
    Ok(v.into_iter()
        .filter_map(|(k, n)| Some((Key::parse(&k)?, n)))
        .collect())
}

/// What one view needs.
#[derive(Debug, Default, PartialEq)]
pub struct Selection {
    /// Nodes to draw, most needed first.
    pub draw: Vec<Key>,
    /// Nodes whose hierarchy pages are needed to go deeper, most needed
    /// first.
    pub hierarchy: Vec<Key>,
}

/// A node waiting in [`select`]'s queue, by how far apart its points are
/// on screen.
struct Candidate {
    px: f64,
    key: Key,
}

impl PartialEq for Candidate {
    fn eq(&self, other: &Self) -> bool {
        self.px.total_cmp(&other.px).is_eq()
    }
}

impl Eq for Candidate {}

impl PartialOrd for Candidate {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Candidate {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.px.total_cmp(&other.px)
    }
}

/// The nodes a `size` (logical pixels) view through `proj` draws: from the
/// root, splitting the node whose points are furthest apart on screen first,
/// until every node is fine enough or the point budget is spent. Nodes off
/// screen are skipped.
pub fn select(
    ept: &Ept,
    hierarchy: &HashMap<Key, i64>,
    proj: &MercatorProjector,
    size: (f64, f64),
    budget: u64,
) -> Selection {
    let mut out = Selection::default();
    if !hierarchy.contains_key(&Key::ROOT) {
        out.hierarchy.push(Key::ROOT);
        return out;
    }
    let camera = proj.camera();
    let eye = proj.eye();
    let merc = (proj.center().1 / MERCATOR_R).cosh();
    // Points stand up to about this high above the ground (Mercator metres);
    // a node is on screen if this slab over its footprint is.
    let slab = 120.0 * merc;
    let on_screen = |b: &[f64; 6]| {
        let mut pts = Vec::with_capacity(8);
        for &(x, y) in &[(b[0], b[1]), (b[3], b[1]), (b[3], b[4]), (b[0], b[4])] {
            for h in [0.0, slab] {
                let (sx, sy) = proj.to_screen_3d(x, y, h);
                pts.push((f64::from(sx), f64::from(sy)));
            }
        }
        !(pts.iter().all(|p| p.0 < 0.0)
            || pts.iter().all(|p| p.0 > size.0)
            || pts.iter().all(|p| p.1 < 0.0)
            || pts.iter().all(|p| p.1 > size.1))
    };
    // On-screen spacing at the node's nearest point to the eye.
    let spacing_px = |key: Key, b: &[f64; 6]| {
        let nx = eye.0.clamp(b[0], b[3]);
        let ny = eye.1.clamp(b[1], b[4]);
        let nz = eye.2.clamp(0.0, slab);
        let dist = ((eye.0 - nx).powi(2) + (eye.1 - ny).powi(2) + (eye.2 - nz).powi(2)).sqrt();
        let (ppm, _) = proj.pixels_per_meter();
        // `camera.d` pixels away, a Mercator metre is `ppm` pixels.
        let near = camera.d / ppm;
        ept.spacing(key) * camera.d / dist.max(near * 0.02)
    };

    let mut heap = BinaryHeap::new();
    let root_bounds = ept.node_bounds(Key::ROOT);
    heap.push(Candidate {
        px: spacing_px(Key::ROOT, &root_bounds),
        key: Key::ROOT,
    });
    let mut total = 0u64;
    while let Some(Candidate { px, key }) = heap.pop() {
        let count = match hierarchy.get(&key) {
            Some(&n) => n,
            None => continue,
        };
        if count < 0 {
            out.hierarchy.push(key);
            continue;
        }
        if total + count as u64 > budget {
            continue;
        }
        total += count as u64;
        out.draw.push(key);
        if px <= REFINE_PX {
            continue;
        }
        for child in key.children() {
            if !hierarchy.contains_key(&child) {
                continue;
            }
            let b = ept.node_bounds(child);
            if on_screen(&b) {
                heap.push(Candidate {
                    px: spacing_px(child, &b),
                    key: child,
                });
            }
        }
    }
    out
}

/// Ground elevations, from ground-classified points, on grids from fine to
/// coarse: a spot with no ground point nearby (under a large roof) takes
/// the coarser grid's.
#[derive(Debug, Default)]
pub struct Ground {
    /// Per grid, the sum and count of the elevations in each cell.
    grids: [HashMap<(i64, i64), (f64, u32)>; 4],
}

/// The grids' cell sizes (Mercator metres).
const GROUND_CELLS: [f64; 4] = [4.0, 32.0, 256.0, 2048.0];

impl Ground {
    pub fn add(&mut self, x: f64, y: f64, z: f64) {
        for (grid, cell) in self.grids.iter_mut().zip(GROUND_CELLS) {
            let at = ((x / cell).floor() as i64, (y / cell).floor() as i64);
            let e = grid.entry(at).or_insert((0.0, 0));
            e.0 += z;
            e.1 += 1;
        }
    }

    /// The ground's elevation at (`x`, `y`): the finest grid's cell there,
    /// or the mean of its neighbours, else the next grid's.
    pub fn at(&self, x: f64, y: f64) -> Option<f64> {
        for (grid, cell) in self.grids.iter().zip(GROUND_CELLS) {
            let (cx, cy) = ((x / cell).floor() as i64, (y / cell).floor() as i64);
            if let Some(&(sum, n)) = grid.get(&(cx, cy)) {
                return Some(sum / f64::from(n));
            }
            let (mut sum, mut n) = (0.0, 0u32);
            for dy in -1..=1 {
                for dx in -1..=1 {
                    if let Some(&(s, c)) = grid.get(&(cx + dx, cy + dy)) {
                        sum += s / f64::from(c);
                        n += 1;
                    }
                }
            }
            if n > 0 {
                return Some(sum / f64::from(n));
            }
        }
        None
    }
}

/// ASPRS classes.
const UNCLASSIFIED: u8 = 1;
const GROUND: u8 = 2;
const LOW_VEGETATION: u8 = 3;
const HIGH_VEGETATION: u8 = 5;
#[cfg(test)]
const BUILDING: u8 = 6;
const LOW_NOISE: u8 = 7;
const WATER: u8 = 9;
#[cfg(test)]
const HIGH_NOISE: u8 = 18;

/// Linear interpolation through `stops` (height in metres, colour).
fn ramp(stops: &[(f64, [u8; 3])], h: f64) -> [u8; 4] {
    let first = stops[0];
    if h <= first.0 {
        return [first.1[0], first.1[1], first.1[2], 255];
    }
    for w in stops.windows(2) {
        let (a, b) = (w[0], w[1]);
        if h <= b.0 {
            let t = (h - a.0) / (b.0 - a.0);
            let mix = |i: usize| {
                (f64::from(a.1[i]) + (f64::from(b.1[i]) - f64::from(a.1[i])) * t).round() as u8
            };
            return [mix(0), mix(1), mix(2), 255];
        }
    }
    let last = stops[stops.len() - 1];
    [last.1[0], last.1[1], last.1[2], 255]
}

/// A point's colour: vegetation green; anything else, buildings above all,
/// warm by height, from pale yellow low to deep red and purple high, so a
/// roof's slope reads in its colours. Many surveys leave buildings
/// unclassified, so the ramp is not kept to the building class.
pub fn point_colour(class: u8, height_m: f64) -> [u8; 4] {
    match class {
        LOW_VEGETATION..=HIGH_VEGETATION => {
            ramp(&[(0.0, [150, 200, 110]), (20.0, [50, 125, 60])], height_m)
        }
        _ => ramp(
            &[
                (0.0, [255, 245, 170]),
                (8.0, [254, 196, 79]),
                (20.0, [245, 120, 40]),
                (50.0, [215, 40, 40]),
                (150.0, [140, 0, 90]),
            ],
            height_m,
        ),
    }
}

/// Whether points of `class` are drawn. High noise is: some surveys file
/// the tops of towers under it.
fn drawn_class(class: u8) -> bool {
    !matches!(class, GROUND | LOW_NOISE | WATER)
}

/// Unclassified points nearer the ground than this (metres) are not drawn:
/// the ground the survey left unclassified, kerbs and the like.
const MIN_UNCLASSIFIED_HEIGHT: f64 = 0.5;

/// Turn a node's LAZ file into points to draw, relative to `origin`. Its
/// ground points go into `ground` first, so the node is leveled against
/// them as well as those of the nodes loaded before it.
pub fn decode_node(
    bytes: Vec<u8>,
    ground: &Mutex<Ground>,
    origin: (f64, f64),
    spacing: f64,
) -> Result<Vec<PointVertex>, String> {
    let mut reader =
        las::Reader::new(std::io::Cursor::new(bytes)).map_err(|e| format!("LAZ: {e}"))?;
    let data = reader.read_all().map_err(|e| format!("LAZ: {e}"))?;
    let xs: Vec<f64> = data.x().collect();
    let ys: Vec<f64> = data.y().collect();
    let zs: Vec<f64> = data.z().collect();
    let classes: Vec<u8> = data.classification().collect();

    let mut ground = ground.lock().unwrap_or_else(|e| e.into_inner());
    for i in 0..xs.len() {
        if classes[i] == GROUND {
            ground.add(xs[i], ys[i], zs[i]);
        }
    }
    // A node with no ground anywhere near it is leveled at its lowest point.
    let lowest = zs.iter().copied().fold(f64::INFINITY, f64::min);
    let radius = (spacing * RADIUS_PER_SPACING) as f32;
    let mut out = Vec::with_capacity(xs.len());
    for i in 0..xs.len() {
        let class = classes[i];
        if !drawn_class(class) {
            continue;
        }
        let (x, y) = (xs[i], ys[i]);
        let height = zs[i] - ground.at(x, y).unwrap_or(lowest);
        let floor = if class == UNCLASSIFIED {
            MIN_UNCLASSIFIED_HEIGHT
        } else {
            -2.0
        };
        if height < floor {
            continue;
        }
        let merc = (y / MERCATOR_R).cosh();
        out.push(PointVertex {
            pos: [
                (x - origin.0) as f32,
                (y - origin.1) as f32,
                (height * merc) as f32,
                radius,
            ],
            color: point_colour(class, height),
        });
    }
    Ok(out)
}

/// Work for the loader's threads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Job {
    Meta,
    Hierarchy(Key),
    Data(Key),
}

enum Done {
    Meta(Result<(), String>),
    Hierarchy(Key, Result<HashMap<Key, i64>, String>),
    Data(Key, Result<Vec<PointVertex>, String>),
}

/// What the threads share with the main thread.
#[derive(Default)]
struct Queue {
    /// Waiting, most needed first. Rebuilt every frame.
    waiting: VecDeque<Job>,
    in_flight: HashSet<Job>,
    /// Finished, for the next frame to take.
    done: Vec<Done>,
    /// Whether results are wanted: off, they are dropped.
    active: bool,
    /// Whether the idle tracker has been told the loader is busy.
    reported_busy: bool,
}

impl Queue {
    fn busy(&self) -> bool {
        !self.waiting.is_empty() || !self.in_flight.is_empty() || !self.done.is_empty()
    }

    /// Tell the idle tracker when the loader starts or stops being busy, so
    /// a script's `wait_idle` waits for the points.
    fn sync_idle(&mut self) {
        let busy = self.busy();
        if busy == self.reported_busy {
            return;
        }
        self.reported_busy = busy;
        if let Some(idle) = IDLE.get() {
            if busy {
                idle.task_started();
            } else {
                idle.task_finished();
            }
        }
    }
}

/// What the workers need to fetch and decode nodes, once `ept.json` is in.
struct Context {
    ept: Ept,
    /// Point positions are relative to this (the root's centre), so they
    /// fit in `f32`.
    origin: (f64, f64),
    ground: Mutex<Ground>,
}

/// A node on the GPU.
struct Resident {
    gpu_key: u64,
    points: u64,
    last_drawn: u64,
}

/// The main thread's side.
#[derive(Default)]
struct State {
    hierarchy: HashMap<Key, i64>,
    /// Hierarchy pages and nodes that failed to load; not asked for again.
    failed: HashSet<Job>,
    resident: HashMap<Key, Resident>,
    meta_error: Option<String>,
    frame: u64,
}

struct Loader {
    url: String,
    queue: Arc<(Mutex<Queue>, Condvar)>,
    context: Arc<OnceLock<Context>>,
    state: Mutex<State>,
}

static LOADER: OnceLock<Loader> = OnceLock::new();
static IDLE: OnceLock<Arc<IdleTracker>> = OnceLock::new();

/// Let scripts' `wait_idle` wait for points to load.
pub fn set_idle_tracker(idle: Arc<IdleTracker>) {
    let _ = IDLE.set(idle);
}

fn loader() -> &'static Loader {
    LOADER.get_or_init(|| {
        let url = std::env::var(EPT_URL_ENV).unwrap_or_else(|_| DEFAULT_EPT_URL.to_string());
        let loader = Loader {
            url,
            queue: Arc::new((Mutex::new(Queue::default()), Condvar::new())),
            context: Arc::new(OnceLock::new()),
            state: Mutex::new(State::default()),
        };
        let client = crate::http::default_client();
        for i in 0..WORKERS {
            let queue = loader.queue.clone();
            let context = loader.context.clone();
            let client = client.clone();
            let url = loader.url.clone();
            let _ = std::thread::Builder::new()
                .name(format!("lidar-{i}"))
                .spawn(move || worker(&queue, &context, client.as_ref(), &url));
        }
        loader
    })
}

fn worker(
    queue: &(Mutex<Queue>, Condvar),
    context: &OnceLock<Context>,
    client: &dyn HttpClient,
    url: &str,
) {
    let (lock, cv) = queue;
    loop {
        let job = {
            let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(job) = q.waiting.pop_front() {
                    q.in_flight.insert(job);
                    break job;
                }
                q = cv.wait(q).unwrap_or_else(|e| e.into_inner());
            }
        };
        let done = run(job, context, client, url);
        let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
        q.in_flight.remove(&job);
        if q.active {
            q.done.push(done);
        }
        q.sync_idle();
    }
}

fn run(job: Job, context: &OnceLock<Context>, client: &dyn HttpClient, url: &str) -> Done {
    match job {
        Job::Meta => Done::Meta((|| {
            let bytes = fetch(client, url, None)?;
            let json = String::from_utf8(bytes).map_err(|e| e.to_string())?;
            let ept = Ept::parse(url, &json)?;
            let origin = (
                (ept.bounds[0] + ept.bounds[3]) / 2.0,
                (ept.bounds[1] + ept.bounds[4]) / 2.0,
            );
            let _ = context.set(Context {
                ept,
                origin,
                ground: Mutex::new(Ground::default()),
            });
            Ok(())
        })()),
        Job::Hierarchy(key) => {
            let Some(ctx) = context.get() else {
                return Done::Hierarchy(key, Err("no metadata".into()));
            };
            let file = format!("ept-hierarchy-{key}.json");
            let result = fetch(
                client,
                &ctx.ept.hierarchy_url(key),
                cache_path(&ctx.ept, &file),
            )
            .and_then(|b| parse_hierarchy(&String::from_utf8_lossy(&b)));
            Done::Hierarchy(key, result)
        }
        Job::Data(key) => {
            let Some(ctx) = context.get() else {
                return Done::Data(key, Err("no metadata".into()));
            };
            let file = format!("{key}.laz");
            let result = fetch(client, &ctx.ept.data_url(key), cache_path(&ctx.ept, &file))
                .and_then(|b| decode_node(b, &ctx.ground, ctx.origin, ctx.ept.spacing(key)));
            Done::Data(key, result)
        }
    }
}

/// Where a file of `ept` is kept on disk, if anywhere.
fn cache_path(ept: &Ept, file: &str) -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    let dir = dirs::cache_dir()?.join("osm-gpui").join("lidar");
    // Datasets are named after the survey and do not change once published.
    let name: String = ept
        .name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    Some(dir.join(name).join(file))
}

/// `url`'s body, from `cache` when it is there, else downloaded (and kept
/// in `cache`).
fn fetch(client: &dyn HttpClient, url: &str, cache: Option<PathBuf>) -> Result<Vec<u8>, String> {
    if let Some(bytes) = cache.as_ref().and_then(|p| std::fs::read(p).ok()) {
        return Ok(bytes);
    }
    let body = client
        .request(HttpRequest::get(url))
        .map_err(|e| format!("{url}: {e}"))?
        .body;
    if let Some(path) = cache {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("part");
        if std::fs::write(&tmp, &body).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
    Ok(body)
}

/// What to draw this frame.
pub struct Drawn {
    /// The points' origin (Mercator metres): their view's offset is this
    /// minus the view centre.
    pub origin: (f64, f64),
    /// GPU keys of the point clouds to draw.
    pub keys: Vec<u64>,
    /// Whether more is still loading: keep drawing frames.
    pub busy: bool,
}

/// Pick the nodes a `size` (logical pixels) view through `proj` needs,
/// queue the missing ones, and put any that arrived on the GPU. Call on the
/// main thread, while painting.
pub fn frame(proj: &MercatorProjector, size: (f64, f64)) -> Drawn {
    let loader = loader();
    let (lock, cv) = &*loader.queue;
    let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
    q.active = true;
    let mut state = loader.state.lock().unwrap_or_else(|e| e.into_inner());
    state.frame += 1;
    let frame_no = state.frame;

    // Take what has arrived.
    let mut uploads: Vec<(Key, Vec<PointVertex>)> = Vec::new();
    for done in q.done.drain(..) {
        match done {
            Done::Meta(Ok(())) => {}
            Done::Meta(Err(e)) => {
                eprintln!("LIDAR {}: {e}", loader.url);
                state.meta_error = Some(e);
            }
            Done::Hierarchy(_, Ok(page)) => state.hierarchy.extend(page),
            Done::Hierarchy(key, Err(e)) => {
                eprintln!("LIDAR hierarchy {key}: {e}");
                state.failed.insert(Job::Hierarchy(key));
            }
            Done::Data(key, Ok(points)) => uploads.push((key, points)),
            Done::Data(key, Err(e)) => {
                eprintln!("LIDAR node {key}: {e}");
                state.failed.insert(Job::Data(key));
            }
        }
    }
    for (key, points) in uploads {
        let gpu_key = gpu_key(&loader.url, key);
        let n = points.len() as u64;
        super::with_renderer(|r| r.upload_points(gpu_key, &points));
        state.resident.insert(
            key,
            Resident {
                gpu_key,
                points: n,
                last_drawn: frame_no,
            },
        );
    }

    let Some(ctx) = loader.context.get() else {
        if state.meta_error.is_none() && !q.in_flight.contains(&Job::Meta) {
            q.waiting = VecDeque::from([Job::Meta]);
            cv.notify_one();
        }
        q.sync_idle();
        return Drawn {
            origin: (0.0, 0.0),
            keys: Vec::new(),
            busy: q.busy(),
        };
    };

    let st = &mut *state;
    let selection = select(&ctx.ept, &st.hierarchy, proj, size, POINT_BUDGET);
    let in_flight = &q.in_flight;
    let failed = &st.failed;
    let wanted = |job: &Job| !in_flight.contains(job) && !failed.contains(job);
    let mut waiting: VecDeque<Job> = selection
        .hierarchy
        .iter()
        .map(|&k| Job::Hierarchy(k))
        .filter(&wanted)
        .collect();
    let mut keys = Vec::new();
    for &key in &selection.draw {
        match st.resident.get_mut(&key) {
            Some(r) => {
                r.last_drawn = frame_no;
                keys.push(r.gpu_key);
            }
            None => {
                let job = Job::Data(key);
                if wanted(&job) {
                    waiting.push_back(job);
                }
            }
        }
    }
    q.waiting = waiting;
    if !q.waiting.is_empty() {
        cv.notify_all();
    }

    // Past the budget, the nodes drawn longest ago leave the GPU.
    let mut resident: u64 = state.resident.values().map(|r| r.points).sum();
    if resident > RESIDENT_BUDGET {
        let mut by_age: Vec<(u64, Key)> = state
            .resident
            .iter()
            .filter(|(_, r)| r.last_drawn != frame_no)
            .map(|(k, r)| (r.last_drawn, *k))
            .collect();
        by_age.sort_unstable();
        for (_, key) in by_age {
            if resident <= RESIDENT_BUDGET {
                break;
            }
            if let Some(r) = state.resident.remove(&key) {
                resident -= r.points;
                super::with_renderer(|g| g.remove_points(r.gpu_key));
            }
        }
    }

    q.sync_idle();
    Drawn {
        origin: ctx.origin,
        keys,
        busy: q.busy(),
    }
}

/// Stop loading (the points are off or out of view): drop the queue and
/// whatever arrives. Nodes already on the GPU stay for when they are back.
pub fn pause() {
    let Some(loader) = LOADER.get() else {
        return;
    };
    let mut q = loader.queue.0.lock().unwrap_or_else(|e| e.into_inner());
    q.active = false;
    q.waiting.clear();
    q.done.clear();
    q.sync_idle();
}

fn gpu_key(url: &str, key: Key) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (url, key).hash(&mut h);
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinates::{lat_lon_to_mercator, LatLon};
    use crate::viewport::Viewport;
    use gpui::{px, size};

    const EPT_JSON: &str = r#"{
        "bounds": [-10489935, 5586056, -62690, -10363617, 5712374, 63628],
        "dataType": "laszip",
        "hierarchyType": "json",
        "points": 215065503920,
        "span": 128,
        "srs": {"authority": "EPSG", "horizontal": "3857"},
        "version": "1.0.0"
    }"#;
    const URL: &str = "https://example.com/data/MN_Test/ept.json";

    fn ept() -> Ept {
        Ept::parse(URL, EPT_JSON).unwrap()
    }

    #[test]
    fn keys_parse_print_and_split() {
        let k = Key::parse("11-1747-519-1021").unwrap();
        assert_eq!(
            k,
            Key {
                d: 11,
                x: 1747,
                y: 519,
                z: 1021
            }
        );
        assert_eq!(k.to_string(), "11-1747-519-1021");
        assert!(Key::parse("1-2-3").is_none());
        assert!(Key::parse("1-2-3-4-5").is_none());
        assert!(Key::parse("a-2-3-4").is_none());
        let kids = Key::ROOT.children();
        assert_eq!(kids.len(), 8);
        assert!(kids.iter().all(|c| c.d == 1));
        let set: HashSet<Key> = kids.iter().copied().collect();
        assert_eq!(set.len(), 8);
    }

    #[test]
    fn ept_metadata_names_urls_and_places_nodes() {
        let e = ept();
        assert_eq!(e.base, "https://example.com/data/MN_Test/");
        assert_eq!(e.name, "MN_Test");
        assert_eq!(
            e.data_url(Key::ROOT),
            "https://example.com/data/MN_Test/ept-data/0-0-0-0.laz"
        );
        assert_eq!(
            e.hierarchy_url(Key::ROOT),
            "https://example.com/data/MN_Test/ept-hierarchy/0-0-0-0.json"
        );
        assert_eq!(e.node_bounds(Key::ROOT), e.bounds);
        // The children tile the parent.
        let mut area = 0.0;
        for c in Key::ROOT.children() {
            let b = e.node_bounds(c);
            area += (b[3] - b[0]) * (b[4] - b[1]);
        }
        let r = e.bounds;
        let whole = (r[3] - r[0]) * (r[4] - r[1]);
        assert!((area / 2.0 - whole).abs() < 1e-3, "{area} vs {whole}");
        // The node the sample file came from covers its points.
        let b = e.node_bounds(Key::parse("11-1747-519-1021").unwrap());
        assert!(b[0] <= -10382182.29 && b[3] >= -10382120.62, "{b:?}");
        assert!(b[2] <= 283.97 && b[5] >= 345.47, "{b:?}");
        assert!(b[1] <= 5618073.7 && b[4] >= 5618128.9, "{b:?}");
        assert!((e.spacing(Key::ROOT) - 126318.0 / 128.0).abs() < 1e-6);
    }

    #[test]
    fn ept_in_another_projection_or_format_is_refused() {
        let other_srs = EPT_JSON.replace("\"3857\"", "\"26915\"");
        assert!(Ept::parse(URL, &other_srs).is_err());
        let binary = EPT_JSON.replace("laszip", "binary");
        assert!(Ept::parse(URL, &binary).is_err());
    }

    #[test]
    fn hierarchy_pages_parse() {
        let h = parse_hierarchy(r#"{"0-0-0-0": 6705, "1-0-0-0": -1, "bad": 3}"#).unwrap();
        assert_eq!(h.len(), 2);
        assert_eq!(h[&Key::ROOT], 6705);
        assert_eq!(h[&Key::parse("1-0-0-0").unwrap()], -1);
    }

    /// A tilted view over downtown Minneapolis.
    fn view(zoom: f64, pitch: f64) -> Viewport {
        let mut v = Viewport::new(
            LatLon::new(44.9778, -93.2650),
            zoom,
            size(px(1400.0), px(900.0)),
        );
        v.set_camera(pitch, 20.0);
        v
    }

    /// An octree down to `depth` around the view's centre, with 50k points
    /// in each node. Like a real one, it only has nodes where there are
    /// points: those holding the ground (250 m up) and up to 40 m above it.
    fn hierarchy_to(e: &Ept, depth: u32) -> HashMap<Key, i64> {
        let mut h = HashMap::new();
        let mut frontier = vec![Key::ROOT];
        for _ in 0..=depth {
            let mut next = Vec::new();
            for k in frontier {
                h.insert(k, 50_000);
                if k.d < depth {
                    next.extend(k.children());
                }
            }
            // Keep the tree small: only expand the nodes near the centre.
            let c = lat_lon_to_mercator(LatLon::new(44.9778, -93.2650));
            next.retain(|k| {
                let b = e.node_bounds(*k);
                let pad = (b[3] - b[0]) * 1.5;
                c.x > b[0] - pad
                    && c.x < b[3] + pad
                    && c.y > b[1] - pad
                    && c.y < b[4] + pad
                    && b[2] < 290.0
                    && b[5] > 250.0
            });
            frontier = next;
        }
        h
    }

    #[test]
    fn without_the_root_page_only_the_root_page_is_asked_for() {
        let s = select(
            &ept(),
            &HashMap::new(),
            &view(18.0, 55.0).projector(),
            (1400.0, 900.0),
            POINT_BUDGET,
        );
        assert!(s.draw.is_empty());
        assert_eq!(s.hierarchy, vec![Key::ROOT]);
    }

    #[test]
    fn a_page_left_to_fetch_is_asked_for_instead_of_drawn() {
        let mut h = HashMap::new();
        h.insert(Key::ROOT, 1000);
        for c in Key::ROOT.children() {
            h.insert(c, -1);
        }
        let s = select(
            &ept(),
            &h,
            &view(18.0, 55.0).projector(),
            (1400.0, 900.0),
            POINT_BUDGET,
        );
        assert_eq!(s.draw, vec![Key::ROOT]);
        assert!(!s.hierarchy.is_empty());
        assert!(s.hierarchy.iter().all(|k| k.d == 1));
    }

    #[test]
    fn a_close_view_goes_deep_near_the_eye_and_keeps_to_the_budget() {
        let e = ept();
        let h = hierarchy_to(&e, 13);
        let v = view(18.5, 55.0);
        let s = select(&e, &h, &v.projector(), (1400.0, 900.0), POINT_BUDGET);
        let deepest = s.draw.iter().map(|k| k.d).max().unwrap();
        let mut per_level = std::collections::BTreeMap::new();
        for k in &s.draw {
            *per_level.entry(k.d).or_insert(0) += 1;
        }
        assert!(deepest >= 11, "deepest {deepest}: {per_level:?}");
        assert!(s.draw.len() as u64 * 50_000 <= POINT_BUDGET);
        // Parents come before their children.
        for (i, k) in s.draw.iter().enumerate() {
            if k.d > 0 {
                let parent = Key {
                    d: k.d - 1,
                    x: k.x / 2,
                    y: k.y / 2,
                    z: k.z / 2,
                };
                let at = s.draw.iter().position(|p| *p == parent);
                assert!(at.is_some_and(|p| p < i), "{k} drawn before its parent");
            }
        }
        // A tight budget stops early.
        let small = select(&e, &h, &v.projector(), (1400.0, 900.0), 200_000);
        assert!(small.draw.len() <= 4);
    }

    #[test]
    fn ground_falls_back_to_coarser_cells() {
        let mut g = Ground::default();
        assert_eq!(g.at(0.0, 0.0), None);
        g.add(1.0, 1.0, 250.0);
        g.add(2.0, 2.0, 252.0);
        assert_eq!(g.at(3.0, 3.0), Some(251.0));
        // A neighbouring fine cell.
        assert_eq!(g.at(5.0, 1.0), Some(251.0));
        // Far from any fine cell, the 32 m cell is used.
        assert_eq!(g.at(20.0, 20.0), Some(251.0));
        // Further still, the 256 m one.
        assert_eq!(g.at(200.0, 200.0), Some(251.0));
    }

    #[test]
    fn colours_tell_classes_and_heights_apart() {
        let low = point_colour(BUILDING, 2.0);
        let high = point_colour(BUILDING, 40.0);
        assert_ne!(low, high);
        // Higher roofs are redder: less green.
        assert!(high[1] < low[1]);
        // Unclassified points (buildings, in many surveys) share the ramp.
        assert_eq!(point_colour(UNCLASSIFIED, 40.0), high);
        let tree = point_colour(HIGH_VEGETATION, 10.0);
        assert!(tree[1] > tree[0] && tree[1] > tree[2]);
        assert!(drawn_class(BUILDING) && drawn_class(UNCLASSIFIED) && drawn_class(HIGH_NOISE));
        assert!(!drawn_class(GROUND) && !drawn_class(LOW_NOISE) && !drawn_class(WATER));
    }

    #[test]
    fn a_laz_node_decodes_leveled_on_its_ground() {
        // A small LAS file: four ground points at 250 m and a building
        // point 12 m above them, compressed as LAZ.
        let mut header = las::Builder::from((1, 2));
        header.point_format = las::point::Format::new(1).unwrap();
        header.point_format.is_compressed = true;
        let t = |offset| las::Transform {
            scale: 0.01,
            offset,
        };
        header.transforms = las::Vector {
            x: t(-10382000.0),
            y: t(5618000.0),
            z: t(0.0),
        };
        let header = header.into_header().unwrap();
        let bytes = {
            let mut w = las::Writer::new(std::io::Cursor::new(Vec::new()), header).unwrap();
            let pt = |x: f64, y: f64, z: f64, c: u8| las::Point {
                x,
                y,
                z,
                classification: las::point::Classification::new(c).unwrap(),
                gps_time: Some(0.0),
                ..Default::default()
            };
            for (x, y) in [(0.0, 0.0), (3.0, 0.0), (0.0, 3.0), (3.0, 3.0)] {
                w.write_point(pt(-10382150.0 + x, 5618100.0 + y, 250.0, GROUND))
                    .unwrap();
            }
            w.write_point(pt(-10382148.5, 5618101.5, 262.0, BUILDING))
                .unwrap();
            // Unclassified, but on the ground: not drawn.
            w.write_point(pt(-10382149.0, 5618101.0, 250.2, UNCLASSIFIED))
                .unwrap();
            w.into_inner().unwrap().into_inner()
        };
        let ground = Mutex::new(Ground::default());
        let origin = (-10382000.0, 5618000.0);
        let pts = decode_node(bytes, &ground, origin, 0.5).unwrap();
        assert_eq!(pts.len(), 1, "ground points are not drawn");
        let p = pts[0];
        assert!((f64::from(p.pos[0]) - -148.5).abs() < 0.02, "{p:?}");
        assert!((f64::from(p.pos[1]) - 101.5).abs() < 0.02, "{p:?}");
        let merc = (5618101.5f64 / MERCATOR_R).cosh();
        assert!((f64::from(p.pos[2]) - 12.0 * merc).abs() < 0.05, "{p:?}");
        assert_eq!(p.pos[3], 0.25);
        assert_eq!(p.color, point_colour(BUILDING, 12.0));
    }
}
