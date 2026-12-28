//! Opening OSM data files: `.osm` XML, `.osm.pbf` (protobuf), and either
//! of those inside a `.bz2` or `.gz` wrapper.
//!
//! The container is recognised from the file's first bytes (`BZh` for bzip2,
//! `1f 8b` for gzip), then the payload from its first byte (`<` or
//! whitespace for XML, anything else is read as PBF), so a misnamed file
//! still opens. Everything ends up as the same [`OsmData`] the XML parser
//! produces.
//!
//! # Files without version numbers
//!
//! PBF files may omit element metadata (extracts made with `osmium
//! --no-metadata`, some tile-oriented tools). The server needs the version an
//! edit is based on, so such objects get version `0` ("unknown"). They can be
//! viewed and edited locally, but an upload that contains one is refused with
//! a message naming it (see `limits::check_upload`). Objects marked
//! `visible=false` (history files) are skipped; full-history files
//! (`.osh.pbf`) are refused outright.
//!
//! # Size
//!
//! The editor builds per-object caches and draws every object in view, so
//! very large files are refused rather than opened into a sluggish map; see
//! [`max_nodes`].

use crate::coordinates::GeoBounds;
use crate::edit_meta::ElementEdit;
use crate::ids::{NodeId, RelationId, WayId};
use crate::osm::{
    FileEdits, MemberType, OsmData, OsmMember, OsmNode, OsmParser, OsmRelation, OsmWay,
};
use crate::selection::FeatureKind;
use crate::tags::Tags;
use crate::tr;
use crate::transfer::{CountingReader, Throttle, TransferHandle, REPORT_INTERVAL};
use osmpbf::{BlobDecode, BlobReader, Element, RelMemberType};
use rayon::prelude::*;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::time::Instant;

/// Most nodes a file may hold to be opened. The editor keeps every object in
/// memory with per-object caches and paints per frame in proportion to the
/// object count. Measured with `--release` on Luxembourg (4.26M nodes, 615k
/// ways): building the layer took 6.2 s, memory peaked near 5.7 GB, and the
/// map ran at 90-125 ms per frame at every zoom from 12 to 18. The 290k-node
/// dataset in `docs/perf/2026-11-render-measurement.md` is usable; this limit
/// sits between the two, where the cost extrapolates to a workable map.
/// `OSM_GPUI_MAX_OPEN_NODES` overrides it.
pub const DEFAULT_MAX_NODES: usize = 1_000_000;

/// The node limit in force.
pub fn max_nodes() -> usize {
    std::env::var("OSM_GPUI_MAX_OPEN_NODES")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(DEFAULT_MAX_NODES)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compression {
    None,
    Gzip,
    Bzip2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Xml,
    Pbf,
}

/// What was in a file, for the status line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoadReport {
    pub format: Format,
    pub compression: Compression,
    pub nodes: usize,
    pub ways: usize,
    pub relations: usize,
    /// Objects without a version number (see the module docs).
    pub unversioned: usize,
    /// Objects skipped because they were marked not visible.
    pub skipped_invisible: usize,
}

/// A file read in full.
pub struct LoadedFile {
    pub data: OsmData,
    pub edits: FileEdits,
    pub report: LoadReport,
}

#[derive(Debug)]
pub enum OpenError {
    Io(std::io::Error),
    Xml(crate::osm::OsmParseError),
    Pbf(String),
    /// A full-history file or other feature this reader does not handle.
    Unsupported(String),
    TooLarge {
        nodes: usize,
        max: usize,
    },
    Cancelled,
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpenError::Io(e) => write!(f, "{e}"),
            OpenError::Xml(e) => write!(f, "{e}"),
            OpenError::Pbf(e) => write!(f, "PBF error: {e}"),
            OpenError::Unsupported(e) => write!(f, "{e}"),
            OpenError::TooLarge { nodes, max } => write!(
                f,
                "{}",
                tr!(
                    "open_file.too_large",
                    nodes = crate::limits::group_digits(*nodes),
                    max = crate::limits::group_digits(*max)
                )
            ),
            OpenError::Cancelled => write!(f, "{}", tr!("open_file.cancelled")),
        }
    }
}

impl std::error::Error for OpenError {}

impl From<std::io::Error> for OpenError {
    fn from(e: std::io::Error) -> Self {
        OpenError::Io(e)
    }
}

/// Whether the file name says this is a container the OSM reader should take
/// (so GPX/GeoJSON sniffing is skipped): `.pbf`, `.bz2`, `.gz`.
pub fn is_osm_container_name(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref(),
        Some("pbf" | "bz2" | "gz")
    )
}

/// The wrapper named by a file's first bytes.
pub fn sniff_compression(head: &[u8]) -> Compression {
    if head.starts_with(b"BZh") {
        Compression::Bzip2
    } else if head.starts_with(&[0x1f, 0x8b]) {
        Compression::Gzip
    } else {
        Compression::None
    }
}

/// XML if the payload starts like a document, otherwise PBF (whose first
/// byte is the high byte of a small big-endian length, i.e. 0).
fn sniff_format(head: &[u8]) -> Format {
    match head.first() {
        Some(b'<' | b' ' | b'\t' | b'\r' | b'\n' | 0xEF) => Format::Xml,
        _ => Format::Pbf,
    }
}

/// Read the file at `path`. Blocking: run it off the UI thread. `progress`
/// is fed the bytes of the file consumed so far and is polled for
/// cancellation.
pub fn load(path: &Path, progress: Option<&TransferHandle>) -> Result<LoadedFile, OpenError> {
    let file = std::fs::File::open(path)?;
    let total = file.metadata().map(|m| m.len()).ok();
    load_reader(file, total, progress)
}

/// [`load`] for any byte source of known (or unknown) length.
pub fn load_reader<R: Read + Send + 'static>(
    source: R,
    total: Option<u64>,
    progress: Option<&TransferHandle>,
) -> Result<LoadedFile, OpenError> {
    let handle = progress.cloned();
    let mut throttle = Throttle::new(REPORT_INTERVAL);
    let counting = CountingReader::new(source, {
        let handle = handle.clone();
        move |n| match &handle {
            Some(h) => {
                if throttle.ready(Instant::now()) {
                    h.set_bytes(n, total);
                }
                !h.is_cancelled()
            }
            None => true,
        }
    });
    let cancelled = || handle.as_ref().is_some_and(|h| h.is_cancelled());
    let result = load_counted(counting, max_nodes());
    match result {
        Err(_) if cancelled() => Err(OpenError::Cancelled),
        other => other,
    }
}

fn load_counted<R: Read + Send + 'static>(source: R, max: usize) -> Result<LoadedFile, OpenError> {
    let mut buffered = BufReader::with_capacity(256 * 1024, source);
    let compression = sniff_compression(buffered.fill_buf()?);
    let mut payload: BufReader<Box<dyn Read + Send>> = match compression {
        Compression::None => BufReader::with_capacity(256 * 1024, Box::new(buffered)),
        Compression::Gzip => BufReader::with_capacity(
            256 * 1024,
            Box::new(flate2::read::MultiGzDecoder::new(buffered)),
        ),
        Compression::Bzip2 => BufReader::with_capacity(
            256 * 1024,
            Box::new(bzip2::read::MultiBzDecoder::new(buffered)),
        ),
    };
    let format = sniff_format(payload.fill_buf()?);
    let loaded = match format {
        Format::Xml => {
            let (data, edits) =
                OsmParser::parse_reader_with_edits(payload).map_err(OpenError::Xml)?;
            let report = LoadReport {
                format,
                compression,
                nodes: data.nodes.len(),
                ways: data.ways.len(),
                relations: data.relations.len(),
                unversioned: 0,
                skipped_invisible: 0,
            };
            LoadedFile {
                data,
                edits,
                report,
            }
        }
        Format::Pbf => {
            let (data, mut report) = read_pbf(payload, max)?;
            report.compression = compression;
            LoadedFile {
                data,
                edits: FileEdits::default(),
                report,
            }
        }
    };
    if loaded.data.nodes.len() > max {
        return Err(OpenError::TooLarge {
            nodes: loaded.data.nodes.len(),
            max,
        });
    }
    Ok(loaded)
}

/// Blobs decoded together before their results are merged in file order.
const BATCH: usize = 64;

/// The objects of one blob, in file order.
#[derive(Default)]
struct Block {
    bbox: Option<GeoBounds>,
    history: bool,
    nodes: Vec<OsmNode>,
    ways: Vec<OsmWay>,
    relations: Vec<OsmRelation>,
    unversioned: usize,
    invisible: usize,
    /// Who made each object's version, for `edit_meta`.
    metas: Vec<(FeatureKind, i64, i64, ElementEdit)>,
}

impl Block {
    fn note_edit(&mut self, kind: FeatureKind, id: i64, version: i32, info: &osmpbf::Info) {
        self.metas.push((
            kind,
            id,
            version as i64,
            ElementEdit {
                user: info
                    .user()
                    .and_then(Result::ok)
                    .filter(|u| !u.is_empty())
                    .map(Into::into),
                uid: info.uid().map(i64::from),
                changeset: info.changeset(),
                timestamp: info.milli_timestamp().map(|ms| ms / 1000),
            },
        ));
    }
}

fn pbf_err(e: osmpbf::Error) -> OpenError {
    OpenError::Pbf(e.to_string())
}

fn degrees(nano: i64) -> f64 {
    nano as f64 / 1e9
}

fn tags_of<'a>(iter: impl Iterator<Item = (&'a str, &'a str)>) -> Tags {
    let mut tags = Tags::new();
    for (k, v) in iter {
        tags.insert(k, v);
    }
    tags
}

fn decode_blob(blob: &osmpbf::Blob) -> Result<Block, OpenError> {
    let mut out = Block::default();
    match blob.decode().map_err(pbf_err)? {
        BlobDecode::OsmHeader(header) => {
            out.history = header
                .required_features()
                .iter()
                .any(|f| f == "HistoricalInformation");
            if let Some(b) = header.bbox() {
                let (min_lat, max_lat) = (b.top.min(b.bottom), b.top.max(b.bottom));
                out.bbox = Some(GeoBounds {
                    min_lat,
                    max_lat,
                    min_lon: b.left.min(b.right),
                    max_lon: b.left.max(b.right),
                });
            }
        }
        BlobDecode::OsmData(block) => {
            block.for_each_element(|element| match element {
                Element::Node(n) => {
                    let info = n.info();
                    if !info.visible() {
                        out.invisible += 1;
                        return;
                    }
                    let version = info.version().unwrap_or(0);
                    out.unversioned += (version <= 0) as usize;
                    out.note_edit(FeatureKind::Node, n.id(), version, &info);
                    out.nodes.push(OsmNode {
                        id: NodeId(n.id()),
                        lat: degrees(n.nano_lat()),
                        lon: degrees(n.nano_lon()),
                        version,
                        tags: tags_of(n.tags()),
                    });
                }
                Element::DenseNode(n) => {
                    let info = n.info();
                    if info.is_some_and(|i| !i.visible()) {
                        out.invisible += 1;
                        return;
                    }
                    let version = info.map_or(0, |i| i.version());
                    out.unversioned += (version <= 0) as usize;
                    if let Some(i) = info {
                        out.metas.push((
                            FeatureKind::Node,
                            n.id(),
                            version as i64,
                            ElementEdit {
                                user: i.user().ok().filter(|u| !u.is_empty()).map(Into::into),
                                uid: Some(i64::from(i.uid())),
                                changeset: Some(i.changeset()),
                                timestamp: Some(i.milli_timestamp() / 1000),
                            },
                        ));
                    }
                    out.nodes.push(OsmNode {
                        id: NodeId(n.id()),
                        lat: degrees(n.nano_lat()),
                        lon: degrees(n.nano_lon()),
                        version,
                        tags: tags_of(n.tags()),
                    });
                }
                Element::Way(w) => {
                    let info = w.info();
                    if !info.visible() {
                        out.invisible += 1;
                        return;
                    }
                    let version = info.version().unwrap_or(0);
                    out.unversioned += (version <= 0) as usize;
                    out.note_edit(FeatureKind::Way, w.id(), version, &info);
                    out.ways.push(OsmWay {
                        id: WayId(w.id()),
                        nodes: w.refs().map(NodeId).collect(),
                        version,
                        tags: tags_of(w.tags()),
                    });
                }
                Element::Relation(r) => {
                    let info = r.info();
                    if !info.visible() {
                        out.invisible += 1;
                        return;
                    }
                    let version = info.version().unwrap_or(0);
                    out.unversioned += (version <= 0) as usize;
                    out.note_edit(FeatureKind::Relation, r.id(), version, &info);
                    out.relations.push(OsmRelation {
                        id: RelationId(r.id()),
                        members: r
                            .members()
                            .map(|m| OsmMember {
                                member_type: match m.member_type {
                                    RelMemberType::Node => MemberType::Node,
                                    RelMemberType::Way => MemberType::Way,
                                    RelMemberType::Relation => MemberType::Relation,
                                },
                                reference: m.member_id,
                                role: m.role().unwrap_or("").to_string(),
                            })
                            .collect(),
                        version,
                        tags: tags_of(r.tags()),
                    });
                }
            });
        }
        BlobDecode::Unknown(_) => {}
    }
    Ok(out)
}

/// Read a PBF stream. Blobs are read in order on this thread and decoded
/// (decompressed and unpacked) in parallel in batches on a pool that leaves
/// one core for the UI; each batch is merged in file order before the next
/// is read, so memory stays near the size of the result.
fn read_pbf<R: Read + Send>(reader: R, max: usize) -> Result<(OsmData, LoadReport), OpenError> {
    let threads = std::thread::available_parallelism()
        .map_or(2, |n| n.get())
        .saturating_sub(1)
        .max(1);
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()
        .map_err(|e| OpenError::Pbf(e.to_string()))?;

    let mut blobs = BlobReader::new(reader);
    let mut data = OsmData::default();
    let mut unversioned = 0;
    let mut invisible = 0;
    let server = crate::settings_store::api_base_url();
    let mut batch = Vec::with_capacity(BATCH);
    loop {
        batch.clear();
        while batch.len() < BATCH {
            match blobs.next() {
                Some(blob) => batch.push(blob.map_err(pbf_err)?),
                None => break,
            }
        }
        if batch.is_empty() {
            break;
        }
        let decoded: Vec<Result<Block, OpenError>> =
            pool.install(|| batch.par_iter().map(decode_blob).collect());
        for block in decoded {
            let block = block?;
            if block.history {
                return Err(OpenError::Unsupported(tr!("open_file.history").to_string()));
            }
            data.bounds.extend(block.bbox);
            data.nodes.reserve(block.nodes.len());
            for n in block.nodes {
                data.nodes.insert(n.id, n);
            }
            for w in block.ways {
                data.ways.insert(w.id, w);
            }
            data.relations.extend(block.relations);
            crate::edit_meta::record_all(&server, block.metas);
            unversioned += block.unversioned;
            invisible += block.invisible;
        }
        if data.nodes.len() > max {
            return Err(OpenError::TooLarge {
                nodes: data.nodes.len(),
                max,
            });
        }
    }
    let report = LoadReport {
        format: Format::Pbf,
        compression: Compression::None,
        nodes: data.nodes.len(),
        ways: data.ways.len(),
        relations: data.relations.len(),
        unversioned,
        skipped_invisible: invisible,
    };
    Ok((data, report))
}

#[cfg(test)]
mod pbf_test_writer;
#[cfg(test)]
mod tests;
