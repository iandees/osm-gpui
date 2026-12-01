//! A minimal PBF encoder for tests: turns an [`OsmData`] into the bytes of a
//! `.osm.pbf` file (zlib blobs, dense nodes), so the reader can be checked
//! against the equivalent `.osm` document without a binary tool.

use crate::osm::{MemberType, OsmData};
use std::io::Write;

fn varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let byte = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn zigzag(v: i64) -> u64 {
    ((v << 1) ^ (v >> 63)) as u64
}

fn key(out: &mut Vec<u8>, field: u32, wire: u32) {
    varint(out, u64::from(field << 3 | wire));
}

fn field_varint(out: &mut Vec<u8>, field: u32, v: u64) {
    key(out, field, 0);
    varint(out, v);
}

fn field_bytes(out: &mut Vec<u8>, field: u32, bytes: &[u8]) {
    key(out, field, 2);
    varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

fn packed(out: &mut Vec<u8>, field: u32, values: impl IntoIterator<Item = u64>) {
    let mut body = Vec::new();
    for v in values {
        varint(&mut body, v);
    }
    field_bytes(out, field, &body);
}

fn packed_signed(out: &mut Vec<u8>, field: u32, values: impl IntoIterator<Item = i64>) {
    packed(out, field, values.into_iter().map(zigzag));
}

fn deltas(values: &[i64]) -> Vec<i64> {
    let mut prev = 0;
    values
        .iter()
        .map(|&v| {
            let d = v - prev;
            prev = v;
            d
        })
        .collect()
}

/// String table shared by one block; index 0 is the required empty string.
#[derive(Default)]
struct Strings {
    list: Vec<String>,
}

impl Strings {
    fn new() -> Self {
        Strings {
            list: vec![String::new()],
        }
    }
    fn id(&mut self, s: &str) -> u64 {
        if let Some(i) = self.list.iter().position(|x| x == s) {
            return i as u64;
        }
        self.list.push(s.to_string());
        (self.list.len() - 1) as u64
    }
    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for s in &self.list {
            field_bytes(&mut out, 1, s.as_bytes());
        }
        out
    }
}

fn blob(kind: &str, payload: &[u8]) -> Vec<u8> {
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    z.write_all(payload).unwrap();
    let compressed = z.finish().unwrap();
    let mut b = Vec::new();
    field_varint(&mut b, 2, payload.len() as u64);
    field_bytes(&mut b, 3, &compressed);
    let mut header = Vec::new();
    field_bytes(&mut header, 1, kind.as_bytes());
    field_varint(&mut header, 3, b.len() as u64);
    let mut out = (header.len() as u32).to_be_bytes().to_vec();
    out.extend(header);
    out.extend(b);
    out
}

/// What to put in the file.
#[derive(Clone, Copy)]
pub struct Options {
    /// Write version/timestamp/changeset/uid/user (else no `Info` at all).
    pub metadata: bool,
    /// Nodes as `DenseNodes` (else plain `Node`s).
    pub dense: bool,
    /// Mark the header as a full-history file.
    pub history: bool,
    /// Header bounding box in degrees: (min_lon, min_lat, max_lon, max_lat).
    pub bbox: Option<(f64, f64, f64, f64)>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            metadata: true,
            dense: true,
            history: false,
            bbox: None,
        }
    }
}

fn nano(deg: f64) -> i64 {
    (deg * 1e9).round() as i64
}

/// Encode `data`, with `invisible` extra nodes (id, lat, lon) that carry
/// `visible=false` (needs `metadata`).
pub fn encode(data: &OsmData, opts: Options, invisible: &[(i64, f64, f64)]) -> Vec<u8> {
    let mut file = Vec::new();

    let mut header = Vec::new();
    if let Some((l, b, r, t)) = opts.bbox {
        let mut bb = Vec::new();
        field_varint(&mut bb, 1, zigzag(nano(l)));
        field_varint(&mut bb, 2, zigzag(nano(r)));
        field_varint(&mut bb, 3, zigzag(nano(t)));
        field_varint(&mut bb, 4, zigzag(nano(b)));
        field_bytes(&mut header, 1, &bb);
    }
    field_bytes(&mut header, 4, b"OsmSchema-V0.6");
    if opts.dense {
        field_bytes(&mut header, 4, b"DenseNodes");
    }
    if opts.history {
        field_bytes(&mut header, 4, b"HistoricalInformation");
    }
    field_bytes(&mut header, 16, b"osm-gpui-test");
    file.extend(blob("OSMHeader", &header));

    let mut strings = Strings::new();
    let mut group = Vec::new();

    let mut nodes: Vec<_> = data.nodes.values().collect();
    nodes.sort_by_key(|n| n.id);
    let hidden: Vec<(i64, f64, f64)> = invisible.to_vec();

    // Node ids, in file order; invisible ones are written after the rest.
    struct N<'a> {
        id: i64,
        lat: f64,
        lon: f64,
        version: i32,
        visible: bool,
        tags: Vec<(&'a str, &'a str)>,
    }
    let mut list: Vec<N> = nodes
        .iter()
        .map(|n| N {
            id: n.id.get(),
            lat: n.lat,
            lon: n.lon,
            version: n.version,
            visible: true,
            tags: n
                .tags
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect(),
        })
        .collect();
    for (id, lat, lon) in &hidden {
        list.push(N {
            id: *id,
            lat: *lat,
            lon: *lon,
            version: 1,
            visible: false,
            tags: vec![],
        });
    }

    let info_for = |v: i32, visible: bool, strings: &mut Strings| {
        let mut info = Vec::new();
        field_varint(&mut info, 1, v as u64);
        field_varint(&mut info, 2, 1_700_000_000);
        field_varint(&mut info, 3, 12345);
        field_varint(&mut info, 4, 7);
        field_varint(&mut info, 5, strings.id("tester"));
        if !visible {
            field_varint(&mut info, 6, 0);
        }
        info
    };

    if opts.dense && !list.is_empty() {
        let mut dense = Vec::new();
        packed_signed(
            &mut dense,
            1,
            deltas(&list.iter().map(|n| n.id).collect::<Vec<_>>()),
        );
        if opts.metadata {
            let mut di = Vec::new();
            packed(&mut di, 1, list.iter().map(|n| n.version as u64));
            packed_signed(
                &mut di,
                2,
                deltas(&list.iter().map(|_| 1_700_000_000i64).collect::<Vec<_>>()),
            );
            packed_signed(
                &mut di,
                3,
                deltas(&list.iter().map(|_| 12345i64).collect::<Vec<_>>()),
            );
            packed_signed(
                &mut di,
                4,
                deltas(&list.iter().map(|_| 7i64).collect::<Vec<_>>()),
            );
            let tester = strings.id("tester") as i64;
            packed_signed(
                &mut di,
                5,
                deltas(&list.iter().map(|_| tester).collect::<Vec<_>>()),
            );
            packed(&mut di, 6, list.iter().map(|n| n.visible as u64));
            field_bytes(&mut dense, 5, &di);
        }
        let granularity = 100;
        packed_signed(
            &mut dense,
            8,
            deltas(
                &list
                    .iter()
                    .map(|n| nano(n.lat) / granularity)
                    .collect::<Vec<_>>(),
            ),
        );
        packed_signed(
            &mut dense,
            9,
            deltas(
                &list
                    .iter()
                    .map(|n| nano(n.lon) / granularity)
                    .collect::<Vec<_>>(),
            ),
        );
        let mut kv = Vec::new();
        for n in &list {
            for (k, v) in &n.tags {
                kv.push(strings.id(k));
                kv.push(strings.id(v));
            }
            kv.push(0);
        }
        packed(&mut dense, 10, kv);
        field_bytes(&mut group, 2, &dense);
    } else {
        for n in &list {
            let mut node = Vec::new();
            field_varint(&mut node, 1, zigzag(n.id));
            let ks: Vec<u64> = n.tags.iter().map(|(k, _)| strings.id(k)).collect();
            let vs: Vec<u64> = n.tags.iter().map(|(_, v)| strings.id(v)).collect();
            if !ks.is_empty() {
                packed(&mut node, 2, ks);
                packed(&mut node, 3, vs);
            }
            if opts.metadata {
                let info = info_for(n.version, n.visible, &mut strings);
                field_bytes(&mut node, 4, &info);
            }
            field_varint(&mut node, 8, zigzag(nano(n.lat) / 100));
            field_varint(&mut node, 9, zigzag(nano(n.lon) / 100));
            field_bytes(&mut group, 1, &node);
        }
    }

    let mut ways: Vec<_> = data.ways.values().collect();
    ways.sort_by_key(|w| w.id);
    for w in ways {
        let mut way = Vec::new();
        field_varint(&mut way, 1, w.id.get() as u64);
        let tags: Vec<_> = w.tags.iter().collect();
        if !tags.is_empty() {
            packed(&mut way, 2, tags.iter().map(|(k, _)| strings.id(k)));
            packed(&mut way, 3, tags.iter().map(|(_, v)| strings.id(v)));
        }
        if opts.metadata {
            let info = info_for(w.version, true, &mut strings);
            field_bytes(&mut way, 4, &info);
        }
        packed_signed(
            &mut way,
            8,
            deltas(&w.nodes.iter().map(|n| n.get()).collect::<Vec<_>>()),
        );
        field_bytes(&mut group, 3, &way);
    }

    for r in &data.relations {
        let mut rel = Vec::new();
        field_varint(&mut rel, 1, r.id.get() as u64);
        let tags: Vec<_> = r.tags.iter().collect();
        if !tags.is_empty() {
            packed(&mut rel, 2, tags.iter().map(|(k, _)| strings.id(k)));
            packed(&mut rel, 3, tags.iter().map(|(_, v)| strings.id(v)));
        }
        if opts.metadata {
            let info = info_for(r.version, true, &mut strings);
            field_bytes(&mut rel, 4, &info);
        }
        packed(&mut rel, 8, r.members.iter().map(|m| strings.id(&m.role)));
        packed_signed(
            &mut rel,
            9,
            deltas(&r.members.iter().map(|m| m.reference).collect::<Vec<_>>()),
        );
        packed(
            &mut rel,
            10,
            r.members.iter().map(|m| match m.member_type {
                MemberType::Node => 0,
                MemberType::Way => 1,
                MemberType::Relation => 2,
            }),
        );
        field_bytes(&mut group, 4, &rel);
    }

    let mut block = Vec::new();
    field_bytes(&mut block, 1, &strings.encode());
    field_bytes(&mut block, 2, &group);
    file.extend(blob("OSMData", &block));
    file
}
