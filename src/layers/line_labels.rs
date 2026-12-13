//! Street-name labels laid out along ways, with rotated glyphs.
//!
//! GPUI cannot rotate text (`paint_glyph` and `ShapedLine::paint` hard-code an
//! identity transform), so this module bypasses its text pipeline: it shapes
//! the label with rustybuzz (kerning included) using a bundled font, pulls the
//! glyph outlines out of the font file, flattens and triangulates them once
//! per (glyph, size), and per frame only transforms those cached triangles
//! onto the way and appends them to a raw-triangle batch, the same way the way
//! pass batches strokes. A halo is a stroked copy of the outline, also cached.
//!
//! Two caches keep per-frame work small:
//! - glyph meshes, keyed by (glyph id, size), in pixel units with the origin
//!   on the glyph's baseline-left;
//! - per-label layouts, keyed by way id (and checked against the label text
//!   and the way's geometry), stored relative to the way's first vertex's
//!   screen position at one zoom level. At a fixed zoom, panning is a pure
//!   translation, so a pan frame never re-lays-out anything. The cache is
//!   dropped when the zoom changes.
//!
//! Collision against already-placed labels is redone per frame; it is a
//! handful of rectangle tests.
//!
//! On the tilted map (see [`Tilt`]) the same meshes are laid along the
//! road's projected path: each glyph is placed along the path on screen and
//! turned to its direction there, and each label is scaled by its distance
//! (half the perspective, [`tilt_label_scale`]); names too small or on a
//! road receding too steeply are left out. Glyphs are not foreshortened (the
//! text stays readable at 60 degrees, where painting it flat would halve its
//! height). A placed label keeps the stretch of road under it in Mercator
//! ([`GroundPath`]) and is re-laid along it every frame, so it stays on its
//! road while the camera pans, turns or tilts until the next placement.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use crate::coordinates::MercatorProjector;
use crate::ids::NodeId;
use crate::layers::area_labels::Fingerprint;
use crate::layers::labels::{
    CollisionGrid, FadeSet, LabelPriority, Rect, TextLook, GRID_CELL, NO_OWNER,
};
use crate::layers::way_stroke::{Polyline, Shape};
use crate::style::TextStyle;

/// A screen-space point in pixels.
pub type Pt = (f32, f32);

/// Bundled label font (IBM Plex Sans SemiBold, SIL OFL 1.1; see
/// `assets/fonts/IBMPlexSans-LICENSE.txt`).
static FONT_BYTES: &[u8] = include_bytes!("../../assets/fonts/IBMPlexSans-SemiBold.ttf");

/// Maximum turn at any single vertex inside a label window, in degrees.
pub const MAX_VERTEX_TURN_DEG: f32 = 25.0;
/// Maximum summed absolute turn inside a label window, in degrees.
pub const MAX_TOTAL_TURN_DEG: f32 = 45.0;
/// The way must be at least this much longer than the label.
pub const FIT_FACTOR: f32 = 1.2;
/// Smallest zoom at which line labels are placed: street names come with the
/// other labels.
pub const MIN_ZOOM: f64 = crate::layers::labels::LABEL_MIN_ZOOM;

/// Style of one label, resolved from MapCSS (`font-size`, `text-color`,
/// `text-halo-color`, `text-halo-radius`, `text-offset`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LabelStyle {
    /// Size, colours and halo (thickness outside the glyph outline, pixels).
    pub look: TextLook,
    /// Perpendicular shift of the text from the way, in pixels, measured in
    /// the text's own frame: positive is toward the top of the glyphs, so it
    /// stays "above" the text when the reading direction flips. 0 centres the
    /// x-height on the way. MapCSS `text-offset` maps onto this (see
    /// [`clear_offset`] for wide roads).
    pub offset_px: f32,
}

impl LabelStyle {
    /// The stylesheet's `text-offset` when it gives none: half the x-height
    /// plus about a 2 px road half-width.
    fn default_offset(size_px: f32) -> f32 {
        0.35 * size_px + 2.0
    }

    /// The style of a street name from its MapCSS text style, for a road
    /// drawn `half_width` pixels from its centre line to its outer edge.
    pub fn resolve(st: &TextStyle, half_width: f32) -> Self {
        let look = TextLook::resolve(st, TextLook::LINE);
        let offset_px = clear_offset(
            st.offset
                .unwrap_or_else(|| Self::default_offset(look.font_px)),
            look.font_px,
            half_width,
        );
        Self { look, offset_px }
    }
}

impl Default for LabelStyle {
    fn default() -> Self {
        let look = TextLook::LINE;
        Self {
            look,
            offset_px: Self::default_offset(look.font_px),
        }
    }
}

/// Shared tuning of the geometry builders.
#[derive(Debug, Clone, Copy)]
pub struct Tuning {
    /// Flatten tolerance for the fill outline, pixels.
    pub fill_tol: f32,
    /// Simplification tolerance for the halo outline, pixels.
    pub halo_tol: f32,
    /// Padding added to each end of the label window, pixels.
    pub pad_px: f32,
    /// Distance between repeated labels along a long way, pixels.
    pub spacing_px: f32,
    /// Most labels one way can get.
    pub max_per_way: usize,
    /// How the halo is built (`StrokeCoarse` by default, see [`MeshHalo`]).
    pub halo_mode: MeshHalo,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            fill_tol: 0.1,
            halo_tol: 0.2,
            pad_px: 4.0,
            spacing_px: 300.0,
            max_per_way: 40,
            halo_mode: MeshHalo::StrokeCoarse,
        }
    }
}

/// How a street name's halo mesh is built. This is not the point labels'
/// `labels::HaloMode`: those repaint text at paint time, these are meshes
/// built once per glyph and cached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MeshHalo {
    /// Fully joined stroke around every contour.
    Stroke,
    /// Unjoined stroke segments around a coarser outline: noticeably fewer
    /// vertices than `Stroke`. The default.
    #[default]
    StrokeCoarse,
    /// The fill mesh repeated at four offsets.
    Offset4,
    /// No halo.
    None,
}

/// Benchmark knobs, settable from a script (`action LabelBench ...`); they
/// live in [`crate::layers::labels::LabelTuning`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BenchKnobs {
    pub labels: bool,
    pub halo: MeshHalo,
    /// Paint the label batches this many times (GPU load multiplier).
    pub repeat: u32,
    /// Text offset override in whole pixels (`None` = the style default).
    pub offset: Option<u8>,
}

impl Default for BenchKnobs {
    /// Labels on, coarse halo, painted once, the style's own offset.
    fn default() -> Self {
        Self {
            labels: true,
            halo: MeshHalo::StrokeCoarse,
            repeat: 1,
            offset: None,
        }
    }
}

impl BenchKnobs {
    /// Differs between any two distinct knob settings, so a cache keyed on it
    /// is invalidated when a knob changes.
    pub fn stamp(&self) -> u32 {
        (self.labels as u32)
            | ((self.halo as u32) << 1)
            | (self.repeat.min(255) << 8)
            | (self.offset.map_or(0, |o| o as u32 + 1) << 16)
    }
}

/// Parse `off` | `on` plus optional `halo=stroke|coarse|offset4|none`,
/// `offset=N` and `repeat=N` tokens, e.g. `on halo=none repeat=4`.
pub fn parse_bench(spec: &str) -> Result<BenchKnobs, String> {
    let mut k = BenchKnobs::default();
    for tok in spec.split_whitespace() {
        match tok {
            "on" => k.labels = true,
            "off" => k.labels = false,
            _ => {
                let (key, val) = tok.split_once('=').ok_or(format!("bad token {tok}"))?;
                match (key, val) {
                    ("halo", "stroke") => k.halo = MeshHalo::Stroke,
                    ("halo", "coarse") => k.halo = MeshHalo::StrokeCoarse,
                    ("halo", "offset4") => k.halo = MeshHalo::Offset4,
                    ("halo", "none") => k.halo = MeshHalo::None,
                    ("offset", n) => {
                        k.offset = Some(n.parse().map_err(|_| format!("bad offset {n}"))?)
                    }
                    ("repeat", n) => k.repeat = n.parse().map_err(|_| format!("bad repeat {n}"))?,
                    _ => return Err(format!("bad token {tok}")),
                }
            }
        }
    }
    Ok(k)
}

/// Number of segments needed to keep a quadratic Bezier within `tol` of its
/// flattened form.
pub fn quad_segments(p0: Pt, p1: Pt, p2: Pt, tol: f32) -> usize {
    let dx = p0.0 - 2.0 * p1.0 + p2.0;
    let dy = p0.1 - 2.0 * p1.1 + p2.1;
    let dd = (dx * dx + dy * dy).sqrt();
    ((dd / (4.0 * tol.max(1e-4))).sqrt().ceil() as usize).clamp(1, 64)
}

/// Append the flattened quadratic (excluding `p0`, including `p2`).
pub fn flatten_quad(p0: Pt, p1: Pt, p2: Pt, tol: f32, out: &mut Vec<Pt>) {
    let n = quad_segments(p0, p1, p2, tol);
    for i in 1..=n {
        let t = i as f32 / n as f32;
        let u = 1.0 - t;
        out.push((
            u * u * p0.0 + 2.0 * u * t * p1.0 + t * t * p2.0,
            u * u * p0.1 + 2.0 * u * t * p1.1 + t * t * p2.1,
        ));
    }
}

/// Append the flattened cubic (excluding `p0`, including `p3`).
pub fn flatten_cubic(p0: Pt, p1: Pt, p2: Pt, p3: Pt, tol: f32, out: &mut Vec<Pt>) {
    let d1 = (p0.0 - 2.0 * p1.0 + p2.0, p0.1 - 2.0 * p1.1 + p2.1);
    let d2 = (p1.0 - 2.0 * p2.0 + p3.0, p1.1 - 2.0 * p2.1 + p3.1);
    let m = (d1.0 * d1.0 + d1.1 * d1.1)
        .sqrt()
        .max((d2.0 * d2.0 + d2.1 * d2.1).sqrt());
    let n = ((3.0 * m / (4.0 * tol.max(1e-4))).sqrt().ceil() as usize).clamp(1, 64);
    for i in 1..=n {
        let t = i as f32 / n as f32;
        let u = 1.0 - t;
        let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
        out.push((
            a * p0.0 + b * p1.0 + c * p2.0 + d * p3.0,
            a * p0.1 + b * p1.1 + c * p2.1 + d * p3.1,
        ));
    }
}

/// Shoelace area (signed).
pub fn signed_area(c: &[Pt]) -> f32 {
    let mut a = 0.0;
    for i in 0..c.len() {
        let (x0, y0) = c[i];
        let (x1, y1) = c[(i + 1) % c.len()];
        a += x0 * y1 - x1 * y0;
    }
    a * 0.5
}

fn point_in_poly(p: Pt, poly: &[Pt]) -> bool {
    let mut inside = false;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        let (xi, yi) = poly[i];
        let (xj, yj) = poly[j];
        if (yi > p.1) != (yj > p.1) && p.0 < (xj - xi) * (p.1 - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Ramer-Douglas-Peucker on a closed contour (kept closed: the first point is
/// the anchor and the farthest point from it is the second anchor).
pub fn simplify_closed(c: &[Pt], tol: f32) -> Vec<Pt> {
    if c.len() <= 4 {
        return c.to_vec();
    }
    let far = (1..c.len())
        .max_by(|&a, &b| {
            let da = dist2(c[0], c[a]);
            let db = dist2(c[0], c[b]);
            da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
        })
        .unwrap_or(1);
    let mut out = Vec::with_capacity(c.len());
    rdp(&c[..=far], tol, &mut out);
    let mut second: Vec<Pt> = c[far..].to_vec();
    second.push(c[0]);
    rdp(&second, tol, &mut out);
    out
}

fn dist2(a: Pt, b: Pt) -> f32 {
    (a.0 - b.0) * (a.0 - b.0) + (a.1 - b.1) * (a.1 - b.1)
}

/// Pushes every kept point of `pts` except the last one.
fn rdp(pts: &[Pt], tol: f32, out: &mut Vec<Pt>) {
    let n = pts.len();
    if n < 2 {
        return;
    }
    let (a, b) = (pts[0], pts[n - 1]);
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    let mut worst = 0.0f32;
    let mut at = 0;
    for (i, &p) in pts.iter().enumerate().take(n - 1).skip(1) {
        let d = if len2 < 1e-12 {
            dist2(a, p).sqrt()
        } else {
            ((p.0 - a.0) * dy - (p.1 - a.1) * dx).abs() / len2.sqrt()
        };
        if d > worst {
            worst = d;
            at = i;
        }
    }
    if worst > tol {
        rdp(&pts[..=at], tol, out);
        rdp(&pts[at..], tol, out);
    } else {
        out.push(a);
    }
}

/// Triangulate glyph contours (any winding convention) into a flat list of
/// triangle vertices (3 per triangle). Holes are the contours whose winding
/// is opposite to the largest contour's.
pub fn triangulate_contours(contours: &[Vec<Pt>]) -> Vec<Pt> {
    let cs: Vec<&Vec<Pt>> = contours
        .iter()
        .filter(|c| c.len() >= 3 && signed_area(c).abs() > 1e-6)
        .collect();
    let Some(biggest) = cs.iter().max_by(|a, b| {
        signed_area(a)
            .abs()
            .partial_cmp(&signed_area(b).abs())
            .unwrap_or(std::cmp::Ordering::Equal)
    }) else {
        return Vec::new();
    };
    let outer_sign = signed_area(biggest) > 0.0;
    let outers: Vec<&Vec<Pt>> = cs
        .iter()
        .copied()
        .filter(|c| (signed_area(c) > 0.0) == outer_sign)
        .collect();
    let mut holes_of: Vec<Vec<&Vec<Pt>>> = vec![Vec::new(); outers.len()];
    for h in cs
        .iter()
        .copied()
        .filter(|c| (signed_area(c) > 0.0) != outer_sign)
    {
        // Smallest outer containing the hole's first point.
        let owner = outers
            .iter()
            .enumerate()
            .filter(|(_, o)| point_in_poly(h[0], o))
            .min_by(|(_, a), (_, b)| {
                signed_area(a)
                    .abs()
                    .partial_cmp(&signed_area(b).abs())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(i, _)| i);
        if let Some(i) = owner {
            holes_of[i].push(h);
        }
    }
    let mut tris = Vec::new();
    for (o, holes) in outers.iter().zip(holes_of) {
        let mut flat: Vec<f64> = Vec::new();
        let mut verts: Vec<Pt> = Vec::new();
        let mut hole_idx = Vec::new();
        for &p in o.iter() {
            flat.extend([p.0 as f64, p.1 as f64]);
            verts.push(p);
        }
        for h in holes {
            hole_idx.push(verts.len());
            for &p in h.iter() {
                flat.extend([p.0 as f64, p.1 as f64]);
                verts.push(p);
            }
        }
        if let Ok(idx) = earcutr::earcut(&flat, &hole_idx, 2) {
            for i in idx {
                tris.push(verts[i]);
            }
        }
    }
    tris
}

/// Triangles for one glyph at one size: `fill` is the glyph, `halo` the
/// stroked outline. Pixel units, y down, origin on the baseline-left.
#[derive(Debug, Default)]
pub struct GlyphMesh {
    pub fill: Vec<Pt>,
    pub halo: Vec<Pt>,
}

struct OutlineCollector {
    scale: f32,
    tol: f32,
    contours: Vec<Vec<Pt>>,
    cur: Vec<Pt>,
}

impl OutlineCollector {
    fn p(&self, x: f32, y: f32) -> Pt {
        (x * self.scale, -y * self.scale)
    }
}

impl rustybuzz::ttf_parser::OutlineBuilder for OutlineCollector {
    fn move_to(&mut self, x: f32, y: f32) {
        self.cur.clear();
        let p = self.p(x, y);
        self.cur.push(p);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.p(x, y);
        self.cur.push(p);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let p0 = *self.cur.last().unwrap_or(&(0.0, 0.0));
        let (p1, p2) = (self.p(x1, y1), self.p(x, y));
        flatten_quad(p0, p1, p2, self.tol, &mut self.cur);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let p0 = *self.cur.last().unwrap_or(&(0.0, 0.0));
        let (p1, p2, p3) = (self.p(x1, y1), self.p(x2, y2), self.p(x, y));
        flatten_cubic(p0, p1, p2, p3, self.tol, &mut self.cur);
    }
    fn close(&mut self) {
        let mut c = std::mem::take(&mut self.cur);
        if c.len() > 1 && dist2(c[0], c[c.len() - 1]) < 1e-8 {
            c.pop();
        }
        if c.len() >= 3 {
            self.contours.push(c);
        }
    }
}

/// Build the mesh for one glyph.
fn build_mesh(
    face: &rustybuzz::Face<'_>,
    glyph: u16,
    style: &LabelStyle,
    tuning: &Tuning,
) -> GlyphMesh {
    let upem = face.units_per_em() as f32;
    let mut oc = OutlineCollector {
        scale: style.look.font_px / upem,
        tol: tuning.fill_tol,
        contours: Vec::new(),
        cur: Vec::new(),
    };
    if face
        .outline_glyph(rustybuzz::ttf_parser::GlyphId(glyph), &mut oc)
        .is_none()
    {
        return GlyphMesh::default();
    }
    let fill = triangulate_contours(&oc.contours);
    let mut halo = Vec::new();
    let (tol, shape) = match tuning.halo_mode {
        MeshHalo::StrokeCoarse => (tuning.halo_tol.max(0.5), Shape::PLAIN),
        _ => (tuning.halo_tol, Shape::FULL),
    };
    match tuning.halo_mode {
        MeshHalo::None => {}
        _ if style.look.halo_radius <= 0.0 => {}
        MeshHalo::Offset4 => {
            let r = style.look.halo_radius;
            for (dx, dy) in [(r, 0.0), (-r, 0.0), (0.0, r), (0.0, -r)] {
                halo.extend(fill.iter().map(|&(x, y)| (x + dx, y + dy)));
            }
        }
        _ => {
            let mut pl = Polyline::default();
            for c in &oc.contours {
                let s = simplify_closed(c, tol);
                if s.len() < 3 {
                    continue;
                }
                pl.set(s.iter().copied().chain(std::iter::once(s[0])));
                let mut tris: Vec<[Pt; 3]> = Vec::new();
                pl.emit(&mut tris, style.look.halo_radius, shape);
                for t in tris {
                    halo.extend(t);
                }
            }
        }
    }
    GlyphMesh { fill, halo }
}

/// One shaped glyph: id, pen offset from the label start, advance (pixels).
#[derive(Debug, Clone, Copy)]
pub struct ShapedGlyph {
    pub id: u16,
    pub x: f32,
    pub advance: f32,
}

/// Text shaped with kerning. Returns `None` when a character is missing from
/// the font (the label is then skipped rather than drawn with a notdef box).
fn shape(face: &rustybuzz::Face<'_>, text: &str, size_px: f32) -> Option<(Vec<ShapedGlyph>, f32)> {
    let mut buf = rustybuzz::UnicodeBuffer::new();
    buf.push_str(text);
    buf.guess_segment_properties();
    let out = rustybuzz::shape(face, &[], buf);
    let k = size_px / face.units_per_em() as f32;
    let mut pen = 0.0;
    let mut glyphs = Vec::new();
    for (info, pos) in out.glyph_infos().iter().zip(out.glyph_positions()) {
        if info.glyph_id == 0 {
            return None;
        }
        glyphs.push(ShapedGlyph {
            id: info.glyph_id as u16,
            x: pen + pos.x_offset as f32 * k,
            advance: pos.x_advance as f32 * k,
        });
        pen += pos.x_advance as f32 * k;
    }
    Some((glyphs, pen))
}

/// Cumulative arc length and per-vertex absolute turn of a polyline.
#[derive(Debug, Clone)]
pub struct Metrics {
    /// `cum[i]` = arc length from vertex 0 to vertex i.
    pub cum: Vec<f32>,
    /// `turn[i]` = absolute turning angle at vertex i, degrees (0 at ends).
    pub turn: Vec<f32>,
}

/// Drop consecutive duplicate points.
pub fn dedup(pts: &[Pt]) -> Vec<Pt> {
    let mut out: Vec<Pt> = Vec::with_capacity(pts.len());
    for &p in pts {
        if !(p.0.is_finite() && p.1.is_finite()) {
            continue;
        }
        if out.last().is_none_or(|&l| dist2(l, p) > 1e-6) {
            out.push(p);
        }
    }
    out
}

pub fn metrics(pts: &[Pt]) -> Metrics {
    let n = pts.len();
    let mut cum = vec![0.0; n];
    let mut turn = vec![0.0; n];
    for i in 1..n {
        cum[i] = cum[i - 1] + dist2(pts[i - 1], pts[i]).sqrt();
    }
    for i in 1..n.saturating_sub(1) {
        let a = (pts[i].0 - pts[i - 1].0, pts[i].1 - pts[i - 1].1);
        let b = (pts[i + 1].0 - pts[i].0, pts[i + 1].1 - pts[i].1);
        let cross = a.0 * b.1 - a.1 * b.0;
        let dot = a.0 * b.0 + a.1 * b.1;
        turn[i] = cross.atan2(dot).abs().to_degrees();
    }
    Metrics { cum, turn }
}

/// Whether the window `[s0, s1]` (arc lengths) is straight enough: every
/// interior vertex turns at most `max_vertex` degrees and the turns sum to
/// at most `max_total`.
pub fn window_ok(m: &Metrics, s0: f32, s1: f32, max_vertex: f32, max_total: f32) -> bool {
    let lo = m.cum.partition_point(|&c| c <= s0 + 1e-3);
    let hi = m.cum.partition_point(|&c| c < s1 - 1e-3);
    let mut total = 0.0;
    for &turn in m.turn.iter().take(hi).skip(lo) {
        if turn > max_vertex {
            return false;
        }
        total += turn;
        if total > max_total {
            return false;
        }
    }
    true
}

/// Start arc lengths for labels of `length` along a polyline: evenly spread
/// slots (about one per `length + spacing`), each taking the straight window
/// closest to its slot centre. Empty when the way is too short.
pub fn choose_windows(m: &Metrics, length: f32, spacing: f32, max_labels: usize) -> Vec<f32> {
    choose_windows_in(m, f32::INFINITY, length, spacing, max_labels)
}

/// Like [`choose_windows`] for a ring walked twice (so windows can cross the
/// seam): only the first `span` of arc length is the ring, window starts and
/// slots are confined to it. `span` of infinity means an ordinary way.
pub fn choose_windows_in(
    m: &Metrics,
    span: f32,
    length: f32,
    spacing: f32,
    max_labels: usize,
) -> Vec<f32> {
    let end = *m.cum.last().unwrap_or(&0.0);
    let total = span.min(end);
    if length <= 0.0 || total < length * FIT_FACTOR {
        return Vec::new();
    }
    const STEP: f32 = 4.0;
    let mut valid: Vec<f32> = Vec::new();
    let mut s = 0.0;
    while s + length <= end + 1e-3 && s < total {
        if window_ok(m, s, s + length, MAX_VERTEX_TURN_DEG, MAX_TOTAL_TURN_DEG) {
            valid.push(s);
        }
        s += STEP;
    }
    if valid.is_empty() {
        return Vec::new();
    }
    let k = (((total + spacing) / (length + spacing)).floor() as usize).clamp(1, max_labels);
    let slot = total / k as f32;
    let mut out: Vec<f32> = Vec::new();
    for j in 0..k {
        let centre = slot * (j as f32 + 0.5);
        let best = valid
            .iter()
            .copied()
            .filter(|&s| (s + length / 2.0 - centre).abs() <= slot / 2.0)
            .filter(|&s| out.last().is_none_or(|&p| s >= p + length + 10.0))
            .min_by(|&a, &b| {
                (a + length / 2.0 - centre)
                    .abs()
                    .partial_cmp(&(b + length / 2.0 - centre).abs())
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
        if let Some(b) = best {
            out.push(b);
        }
    }
    out
}

/// Whether text running along `(dx, dy)` (screen coords, y down) would be
/// upside down, i.e. its angle is outside (-90, 90].
pub fn needs_flip(dx: f32, dy: f32) -> bool {
    dx < -1e-4 || (dx.abs() <= 1e-4 && dy < 0.0)
}

/// Point and tangent angle (radians) at arc length `s`.
pub fn point_at(pts: &[Pt], m: &Metrics, s: f32) -> (Pt, f32) {
    let n = pts.len();
    let i = m.cum.partition_point(|&c| c <= s).clamp(1, n - 1) - 1;
    let (a, b) = (pts[i], pts[i + 1]);
    let seg = (m.cum[i + 1] - m.cum[i]).max(1e-6);
    let t = ((s - m.cum[i]) / seg).clamp(0.0, 1.0);
    (
        (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t),
        (b.1 - a.1).atan2(b.0 - a.0),
    )
}

/// One glyph placed on the way: offset of its baseline-left origin from the
/// layout reference point and the rotation to apply (`cos`, `sin` carry the
/// label's scale, 1 on the flat map).
#[derive(Debug, Clone)]
pub struct PlacedGlyph {
    pub mesh: Arc<GlyphMesh>,
    pub x: f32,
    pub y: f32,
    pub cos: f32,
    pub sin: f32,
    /// Where the glyph's centre is along the text, from the middle of the
    /// text, unscaled pixels: what the tilted map re-lays it out from.
    pub mid: f32,
    /// Half its advance, unscaled pixels.
    pub half_adv: f32,
}

/// One label occurrence on a way.
#[derive(Debug, Clone)]
pub struct PlacedLabel {
    pub glyphs: Vec<PlacedGlyph>,
    /// Collision boxes `[min_x, min_y, max_x, max_y]`, relative to the
    /// reference point.
    pub boxes: Vec<[f32; 4]>,
    pub bbox: [f32; 4],
    /// The point on the way at the middle of the window, relative to the
    /// reference point: what a placed label is anchored to, so it keeps
    /// following its way while the zoom changes.
    pub anchor: Pt,
    /// Whether the text reads against the way's direction.
    pub flip: bool,
    /// The window's length along the way (text plus padding), pixels.
    pub length: f32,
    /// Font size and perpendicular offset of the style it was laid out
    /// with, unscaled.
    pub size: f32,
    pub offset: f32,
}

/// The perpendicular offset of a label drawn `scale` times its style's size:
/// the baseline keeps its distance from the road's edge (roads are stroked
/// at a fixed width), so only the text's own half x-height scales.
pub fn scaled_offset(offset: f32, size: f32, scale: f32) -> f32 {
    if offset == 0.0 {
        0.0
    } else {
        offset + offset.signum() * 0.35 * size * (scale - 1.0)
    }
}

/// Smallest street-name size placed on the tilted map, pixels: names toward
/// the horizon that would be drawn smaller are left out.
pub const TILT_MIN_FONT_PX: f32 = 8.5;
/// How foreshortened a stretch of road may be along its length on the tilted
/// map (its length on screen over its length seen face-on at that spot) and
/// still carry a name: one receding more steeply is left without.
pub const TILT_MIN_ALONG: f32 = 0.45;

/// Where a label window and its fallbacks sit on the tilted map, as shifts
/// of its middle in label lengths: any two of them overlap, so at most one
/// is placed.
const TILT_WINDOW_SHIFTS: [f32; 5] = [0.0, -0.25, 0.25, -0.45, 0.45];

/// How large a street name is drawn on the tilted map at a spot on the
/// ground drawn `k` times as large as the view centre: half the perspective,
/// so names grow toward the eye and shrink toward the horizon without
/// reaching either extreme.
pub fn tilt_label_scale(k: f64) -> f32 {
    (0.5 + 0.5 * k).clamp(0.5, 1.6) as f32
}

/// The tilted view street names are placed and drawn for. Each label is
/// laid out along its road's projected path, sized by [`tilt_label_scale`]
/// at its middle, and re-laid along the path every frame (see
/// [`emit_frame_with`]), so it stays on its road while the camera moves.
#[derive(Debug, Clone, Copy)]
pub struct Tilt {
    pub proj: MercatorProjector,
}

impl Tilt {
    /// The scale of a label of `font_px` centred at view point `c`, running
    /// along unit vector `dir` on screen, or `None` where it would not read:
    /// too small, or on a road receding too steeply.
    pub fn fit(&self, c: Pt, dir: Pt, font_px: f32) -> Option<f32> {
        const STEP: f32 = 8.0;
        let (mx, my) = self.proj.to_ground(c.0, c.1)?;
        let (ax, ay) = self
            .proj
            .to_ground(c.0 + dir.0 * STEP, c.1 + dir.1 * STEP)?;
        let k = self.proj.scale_at(mx, my);
        let face_on = ((ax - mx).hypot(ay - my) * self.proj.pixels_per_meter().0 * k) as f32;
        if face_on.is_nan() || face_on <= 0.0 || STEP / face_on < TILT_MIN_ALONG {
            return None;
        }
        let s = tilt_label_scale(k);
        (font_px * s >= TILT_MIN_FONT_PX).then_some(s)
    }

    /// Changes whenever the camera does, so layouts made for one view are
    /// not reused for another.
    fn key(&self) -> [u64; 5] {
        let (cx, cy) = self.proj.center();
        let c = self.proj.camera();
        [
            cx.to_bits(),
            cy.to_bits(),
            c.sin_p.to_bits(),
            c.sin_b.to_bits() ^ c.cos_b.to_bits().rotate_left(1),
            c.d.to_bits(),
        ]
    }
}

/// The stretch of a way under a label on the tilted map, in Mercator
/// meters, with the label's anchor on segment `seg`: re-projected each frame
/// to lay the label along the road as it is seen now.
#[derive(Debug, Clone)]
pub struct GroundPath {
    pub pts: Vec<(f64, f64)>,
    pub seg: usize,
}

impl GroundPath {
    /// The part of `verts` within about `reach` meters (along the way) of
    /// the point `at` on it. A closed way is walked across its seam.
    pub fn around(verts: &[(NodeId, f64, f64)], at: (f64, f64), reach: f64) -> Self {
        let n = verts.len();
        let p = |i: usize| (verts[i].1, verts[i].2);
        let d = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).hypot(a.1 - b.1);
        let closed = n >= 4 && verts[0].0 == verts[n - 1].0;
        // The segment nearest `at`.
        let mut j = 0;
        let mut best = f64::INFINITY;
        for i in 0..n.saturating_sub(1) {
            let (a, b) = (p(i), p(i + 1));
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let l2 = dx * dx + dy * dy;
            let t = if l2 > 0.0 {
                (((at.0 - a.0) * dx + (at.1 - a.1) * dy) / l2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let e = d(at, (a.0 + dx * t, a.1 + dy * t));
            if e < best {
                best = e;
                j = i;
            }
        }
        if n < 2 {
            return Self {
                pts: verts.iter().map(|&(_, x, y)| (x, y)).collect(),
                seg: 0,
            };
        }
        let prev = |i: usize| match i {
            0 if closed => Some(n - 2),
            0 => None,
            _ => Some(i - 1),
        };
        let next = |i: usize| {
            if i + 1 < n {
                Some(i + 1)
            } else if closed {
                Some(1)
            } else {
                None
            }
        };
        let mut back = vec![j];
        let mut acc = d(at, p(j));
        while acc < reach && back.len() < n {
            let Some(q) = prev(back[back.len() - 1]) else {
                break;
            };
            acc += d(p(q), p(back[back.len() - 1]));
            back.push(q);
        }
        let mut fwd = vec![j + 1];
        let mut acc = d(at, p(j + 1));
        while acc < reach && fwd.len() < n {
            let Some(q) = next(fwd[fwd.len() - 1]) else {
                break;
            };
            acc += d(p(q), p(fwd[fwd.len() - 1]));
            fwd.push(q);
        }
        let seg = back.len() - 1;
        let pts = back.iter().rev().chain(fwd.iter()).map(|&i| p(i)).collect();
        Self { pts, seg }
    }
}

type LayoutSig = (Fingerprint, [u32; 3]);

struct CacheEntry {
    text: String,
    /// Geometry signature and the style numbers the layout depends on.
    sig: LayoutSig,
    labels: Vec<Arc<PlacedLabel>>,
}

/// Triangle vertex lists (3 per triangle) grouped by colour and opacity
/// (`0xRRGGBBAA`).
pub type ColorBatches = Vec<(u32, Vec<Pt>)>;

/// What `emit_frame` produces: screen-space triangles, halos to be painted
/// first.
#[derive(Debug, Default)]
pub struct FrameOut {
    pub halo: ColorBatches,
    pub fill: ColorBatches,
    pub labels: usize,
    pub layouts_built: usize,
}

impl FrameOut {
    pub fn vertex_counts(&self) -> (usize, usize) {
        let n = |b: &ColorBatches| b.iter().map(|(_, v)| v.len()).sum();
        (n(&self.fill), n(&self.halo))
    }
}

/// `0xRRGGBB` and an opacity (quantised to sixteenths, so a fade-in makes at
/// most sixteen batches) as `0xRRGGBBAA`.
fn rgba(rgb: u32, alpha: f32) -> u32 {
    let a = ((alpha.clamp(0.0, 1.0) * 16.0).round() as u32 * 16).min(255);
    (rgb << 8) | a
}

fn batch(batches: &mut ColorBatches, color: u32) -> &mut Vec<Pt> {
    let i = match batches.iter().position(|(c, _)| *c == color) {
        Some(i) => i,
        None => {
            batches.push((color, Vec::new()));
            batches.len() - 1
        }
    };
    &mut batches[i].1
}

/// A way that wants a label.
pub struct Candidate<'a> {
    pub way_id: i64,
    pub text: String,
    /// `(node id, mercator x, mercator y)`.
    pub verts: &'a [(NodeId, f64, f64)],
    pub style: LabelStyle,
    /// Importance among line labels (higher is placed first).
    pub priority: LabelPriority,
}

/// A label that won placement. Its glyphs are relative to the way's first
/// vertex; `(mx, my)` is the Mercator position of the label's anchor (the
/// middle of its window on the way), so a pan or a zoom in progress only
/// re-projects that one point and the label stays on its way.
#[derive(Debug, Clone)]
pub struct LinePlaced {
    pub way_id: i64,
    /// Which of the way's windows this is (stable across recomputes at one
    /// zoom, used for hysteresis).
    pub slot: usize,
    pub mx: f64,
    pub my: f64,
    pub label: Arc<PlacedLabel>,
    pub look: TextLook,
    /// When it started fading in; `None` once it is fully opaque.
    pub born: Option<Instant>,
    /// Placed on the tilted map: the road under it, to lay it along each
    /// frame. `None` on the flat map, where a pan only translates it.
    pub ground: Option<Arc<GroundPath>>,
}

/// The street labels chosen at the last settle.
#[derive(Debug, Default)]
pub struct LineState {
    pub placed: Vec<LinePlaced>,
    /// When the last fade-in finishes.
    pub fade_end: Option<Instant>,
    /// By `(way, slot)`.
    fade: FadeSet<(i64, usize)>,
    /// The collision boxes of the placed labels as offsets from their
    /// anchor's screen position, with the anchor in Mercator, so a kept
    /// placement can keep claiming its space in the shared label space.
    pub boxes: Vec<(f64, f64, Vec<Rect>)>,
}

impl LineState {
    /// Replace the placement. Labels that were on screen at a comparable
    /// zoom (`keep` zoom levels) stay opaque; new ones fade in from `now`
    /// over `fade`.
    pub fn store(
        &mut self,
        mut placed: Vec<LinePlaced>,
        zoom: f64,
        now: Instant,
        keep: f64,
        fade: std::time::Duration,
    ) {
        self.fade_end = self.fade.replace(
            &mut placed,
            zoom,
            keep,
            now,
            fade,
            |p| (p.way_id, p.slot),
            |p, born| p.born = born,
        );
        self.placed = placed;
    }

    /// The screen boxes of the placed labels for the current camera.
    pub fn occupied(&self, to_screen: impl Fn(f64, f64) -> Pt) -> Vec<Rect> {
        let mut out = Vec::new();
        for (mx, my, offs) in &self.boxes {
            let (ax, ay) = to_screen(*mx, *my);
            out.extend(
                offs.iter()
                    .map(|r| Rect::new(r.x0 + ax, r.y0 + ay, r.x1 + ax, r.y1 + ay)),
            );
        }
        out
    }
}

/// Padding around line-label boxes when colliding, pixels.
pub const COLLIDE_PAD: f32 = 1.0;
/// Most line labels placed in one pass.
pub const MAX_PLACED: usize = 300;

/// The smallest perpendicular offset that keeps the text off a line of
/// `half_width` pixels: the baseline (or, for a negative offset, the cap
/// line) must clear the line's edge. 0 stays 0 (text centred on the way).
pub fn clear_offset(offset: f32, size_px: f32, half_width: f32) -> f32 {
    if offset == 0.0 {
        return 0.0;
    }
    let min = 0.35 * size_px + half_width;
    offset.signum() * offset.abs().max(min)
}

pub struct LineLabelCache {
    face: rustybuzz::Face<'static>,
    pub tuning: Tuning,
    zoom_bits: u64,
    /// The camera the cached layouts were made for, when tilted.
    tilt_key: Option<[u64; 5]>,
    glyphs: HashMap<(u16, u32, u32), Arc<GlyphMesh>>,
    layouts: HashMap<i64, CacheEntry>,
}

impl Default for LineLabelCache {
    fn default() -> Self {
        Self::new(Tuning::default())
    }
}

/// Order-sensitive: the cached layout is relative to the first vertex and
/// follows the way's direction, so a reversed way needs a new layout.
fn geometry_sig(verts: &[(NodeId, f64, f64)]) -> Fingerprint {
    let mut f = Fingerprint::default();
    f.ring(verts.iter().map(|&(_, x, y)| (x, y)));
    f
}

fn style_sig(s: &LabelStyle) -> [u32; 3] {
    [
        (s.look.font_px * 4.0).round() as u32,
        (s.offset_px * 8.0).round() as i32 as u32,
        (s.look.halo_radius * 8.0).round() as u32,
    ]
}

/// One label slot of a candidate, laid out and ready to be ranked: the
/// screen rectangles it would occupy and its priority.
#[derive(Debug, Clone)]
pub struct LineSlot {
    /// Index into the candidates passed to [`LineLabelCache::prepare`].
    pub ci: usize,
    pub slot: usize,
    pub priority: LabelPriority,
    pub rects: Vec<Rect>,
}

impl LineLabelCache {
    pub fn new(tuning: Tuning) -> Self {
        Self {
            face: rustybuzz::Face::from_slice(FONT_BYTES, 0).expect("bundled font parses"),
            tuning,
            zoom_bits: 0,
            tilt_key: None,
            glyphs: HashMap::new(),
            layouts: HashMap::new(),
        }
    }

    pub fn glyph_cache_len(&self) -> usize {
        self.glyphs.len()
    }

    /// Total (fill, halo) vertex counts over all cached glyph meshes.
    pub fn mesh_vertex_totals(&self) -> (usize, usize) {
        self.glyphs
            .values()
            .fold((0, 0), |(f, h), m| (f + m.fill.len(), h + m.halo.len()))
    }

    fn mesh(&mut self, id: u16, style: &LabelStyle) -> Arc<GlyphMesh> {
        let key = (
            id,
            (style.look.font_px * 4.0).round() as u32,
            (style.look.halo_radius * 8.0).round() as u32,
        );
        if let Some(m) = self.glyphs.get(&key) {
            return m.clone();
        }
        let m = Arc::new(build_mesh(&self.face, id, style, &self.tuning));
        self.glyphs.insert(key, m.clone());
        m
    }

    /// Lay `text` out along screen polyline `pts` (relative to its first
    /// point; no reference offset is applied). A closed ring (first point
    /// equal to the last) gets windows that may cross the seam.
    pub fn layout(&mut self, text: &str, pts: &[Pt], style: &LabelStyle) -> Vec<PlacedLabel> {
        self.layout_fit(text, pts, style, None)
    }

    /// [`Self::layout`], with each label's scale chosen by `fit` from the
    /// middle of its window and the unit direction of the way there (both
    /// relative to the polyline's first point): `None` leaves that window
    /// out. A scaled label keeps its window's middle and must still fit a
    /// straight enough stretch. Without `fit` every label has scale 1.
    #[allow(clippy::type_complexity)]
    pub fn layout_fit(
        &mut self,
        text: &str,
        pts: &[Pt],
        style: &LabelStyle,
        fit: Option<&dyn Fn(Pt, Pt) -> Option<f32>>,
    ) -> Vec<PlacedLabel> {
        let mut pts = dedup(pts);
        if pts.len() < 2 {
            return Vec::new();
        }
        let Some((shaped, width)) = shape(&self.face, text, style.look.font_px) else {
            return Vec::new();
        };
        let size = style.look.font_px;
        let pad = self.tuning.pad_px;
        let length = width + 2.0 * pad;
        let closed = pts.len() >= 4 && dist2(pts[0], pts[pts.len() - 1]) < 1e-4;
        let span = *metrics(&pts).cum.last().unwrap_or(&0.0);
        if closed {
            // Walk the ring a second time so a window can run past the seam.
            let again: Vec<Pt> = pts[1..].to_vec();
            pts.extend(again);
        }
        let m = metrics(&pts);
        let starts = choose_windows_in(
            &m,
            if closed { span } else { f32::INFINITY },
            length,
            self.tuning.spacing_px,
            self.tuning.max_per_way,
        );
        let end = *m.cum.last().unwrap_or(&0.0);
        let base_length = length;
        // (scale, start, length) of each window to lay a label in.
        let mut windows: Vec<(f32, f32, f32)> = Vec::new();
        let mut last_end = f32::NEG_INFINITY;
        for s0 in starts {
            let Some(fit) = fit else {
                windows.push((1.0, s0, base_length));
                continue;
            };
            // Scaled about its middle, then the same slid a little either
            // way along the road as fallbacks (each overlaps the others, so
            // placement keeps at most one): the tilted map shows the markers
            // along a road from closer up, and one often sits in the way.
            let mut group_end = last_end;
            for shift in TILT_WINDOW_SHIFTS {
                let middle = s0 + base_length * (0.5 + shift);
                if middle < 0.0 || middle > end {
                    continue;
                }
                let (c, t) = point_at(&pts, &m, middle);
                let Some(scale) = fit(c, (t.cos(), t.sin())) else {
                    continue;
                };
                let len = width * scale + 2.0 * pad;
                let st = (middle - len / 2.0).clamp(0.0, (end - len).max(0.0));
                if st + len > end + 1e-3
                    || st < last_end + 10.0
                    || !window_ok(&m, st, st + len, MAX_VERTEX_TURN_DEG, MAX_TOTAL_TURN_DEG)
                {
                    continue;
                }
                windows.push((scale, st, len));
                group_end = group_end.max(st + len);
            }
            last_end = group_end;
        }
        let group_len = if fit.is_some() { 1 } else { 3 };
        let mut labels = Vec::new();
        for (scale, s0, length) in windows {
            let (a, _) = point_at(&pts, &m, s0 + pad);
            let (b, _) = point_at(&pts, &m, s0 + length - pad);
            let flip = needs_flip(b.0 - a.0, b.1 - a.1);
            // The glyph frame is scaled, so the offset is given in it.
            let ly = 0.35 * size - scaled_offset(style.offset_px, size, scale) / scale;
            let mut glyphs = Vec::with_capacity(shaped.len());
            let mut boxes: Vec<[f32; 4]> = Vec::new();
            let mut group = [
                f32::INFINITY,
                f32::INFINITY,
                f32::NEG_INFINITY,
                f32::NEG_INFINITY,
            ];
            let mut bbox = group;
            for (gi, g) in shaped.iter().enumerate() {
                // Arc length of the glyph's centre along the way.
                let along = (g.x + g.advance / 2.0) * scale;
                let s = if flip {
                    s0 + length - pad - along
                } else {
                    s0 + pad + along
                };
                let ((px_, py_), tangent) = point_at(&pts, &m, s);
                let angle = if flip {
                    tangent + std::f32::consts::PI
                } else {
                    tangent
                };
                let (sin, cos) = angle.sin_cos();
                let (sin, cos) = (sin * scale, cos * scale);
                // Local frame: x along the text, y down. Put the glyph's
                // baseline-left so the x-height centre sits on the way, then
                // lift it by `offset_px` toward the top of the glyphs. The
                // shift lives in the text frame, so it follows the flip: a
                // positive offset is always "above" the text.
                let lx = -g.advance / 2.0;
                let ox = px_ + lx * cos - ly * sin;
                let oy = py_ + lx * sin + ly * cos;
                let mesh = self.mesh(g.id, style);
                // Glyph box in local frame, with halo margin.
                let mg = style.look.halo_radius + 1.0;
                for (cx, cy) in [
                    (-mg, -0.8 * size - mg),
                    (g.advance + mg, -0.8 * size - mg),
                    (g.advance + mg, 0.25 * size + mg),
                    (-mg, 0.25 * size + mg),
                ] {
                    let (x, y) = (ox + cx * cos - cy * sin, oy + cx * sin + cy * cos);
                    group = [
                        group[0].min(x),
                        group[1].min(y),
                        group[2].max(x),
                        group[3].max(y),
                    ];
                }
                if !mesh.fill.is_empty() {
                    glyphs.push(PlacedGlyph {
                        mesh,
                        x: ox,
                        y: oy,
                        cos,
                        sin,
                        mid: g.x + g.advance / 2.0 - width / 2.0,
                        half_adv: g.advance / 2.0,
                    });
                }
                // A box per three glyphs; tilted, where roads run at every
                // angle and markers crowd them, one per glyph, so a slanted
                // name does not claim the corners of a box it never covers.
                if gi % group_len == group_len - 1 || gi + 1 == shaped.len() {
                    boxes.push(group);
                    bbox = [
                        bbox[0].min(group[0]),
                        bbox[1].min(group[1]),
                        bbox[2].max(group[2]),
                        bbox[3].max(group[3]),
                    ];
                    group = [
                        f32::INFINITY,
                        f32::INFINITY,
                        f32::NEG_INFINITY,
                        f32::NEG_INFINITY,
                    ];
                }
            }
            let (anchor, _) = point_at(&pts, &m, s0 + length / 2.0);
            labels.push(PlacedLabel {
                glyphs,
                boxes,
                bbox,
                anchor,
                flip,
                length,
                size,
                offset: style.offset_px,
            });
        }
        labels
    }

    /// Choose the labels to show (the expensive half; run when the camera
    /// settles), ranking slots against `obstacles` only; [`Self::prepare`] and
    /// [`Self::finish`] are the halves for a caller that ranks them itself.
    /// `to_screen` maps mercator meters to screen pixels; `view` is the canvas
    /// size. Line labels yield to every obstacle. `prev` holds the
    /// `(way, slot)` pairs placed last time, which get a hysteresis bonus.
    #[allow(clippy::too_many_arguments)]
    pub fn place(
        &mut self,
        cands: &[Candidate<'_>],
        zoom: f64,
        knobs: &BenchKnobs,
        to_screen: impl Fn(f64, f64) -> Pt,
        view: (f32, f32),
        obstacles: &[Rect],
        prev: &HashSet<(i64, usize)>,
    ) -> (Vec<LinePlaced>, usize) {
        if zoom < MIN_ZOOM || !knobs.labels {
            return (Vec::new(), 0);
        }
        if knobs.halo != self.tuning.halo_mode {
            self.tuning.halo_mode = knobs.halo;
            self.glyphs.clear();
            self.layouts.clear();
        }
        if zoom.to_bits() != self.zoom_bits {
            self.layouts.clear();
            self.zoom_bits = zoom.to_bits();
        }
        let (mut slots, built) = self.prepare(cands, zoom, knobs, &to_screen, prev, None);
        slots.sort_by(|a, b| {
            b.priority
                .cmp(&a.priority)
                .then(cands[a.ci].way_id.cmp(&cands[b.ci].way_id))
                .then(a.slot.cmp(&b.slot))
        });

        let mut grid = CollisionGrid::new(
            Rect::new(0.0, 0.0, view.0, view.1).inflate(GRID_CELL),
            GRID_CELL,
        );
        for r in obstacles {
            grid.insert(*r, NO_OWNER);
        }
        let inner = Rect::new(2.0, 2.0, view.0 - 2.0, view.1 - 2.0);
        let mut out = Vec::new();
        for s in &slots {
            if out.len() >= MAX_PLACED {
                break;
            }
            if s.rects
                .iter()
                .any(|r| !inner.contains(r) || grid.collides(&r.inflate(COLLIDE_PAD), NO_OWNER - 1))
            {
                continue;
            }
            for r in &s.rects {
                grid.insert(*r, out.len() as u32);
            }
            out.push(self.finish(&cands[s.ci], s, &to_screen, None));
        }
        (out, built)
    }

    /// Lay out the candidates (reusing cached layouts) and return one
    /// [`LineSlot`] per label slot, with its screen rectangles and its
    /// priority (hysteresis bonus applied for the `prev` pairs). Unsorted.
    ///
    /// `tilt` is the tilted view `to_screen` projects for, if it is tilted:
    /// labels are then sized by their distance and left out where they would
    /// not read (see [`Tilt::fit`]), and the candidates were already chosen
    /// by their own zoom, so `zoom` (the centre's) does not gate them.
    pub fn prepare(
        &mut self,
        cands: &[Candidate<'_>],
        zoom: f64,
        knobs: &BenchKnobs,
        to_screen: impl Fn(f64, f64) -> Pt,
        prev: &HashSet<(i64, usize)>,
        tilt: Option<&Tilt>,
    ) -> (Vec<LineSlot>, usize) {
        if (zoom < MIN_ZOOM && tilt.is_none()) || !knobs.labels {
            return (Vec::new(), 0);
        }
        if knobs.halo != self.tuning.halo_mode {
            self.tuning.halo_mode = knobs.halo;
            self.glyphs.clear();
            self.layouts.clear();
        }
        if zoom.to_bits() != self.zoom_bits {
            self.layouts.clear();
            self.zoom_bits = zoom.to_bits();
        }
        // Tilted, a pan changes every label's projected path and size.
        let key = tilt.map(Tilt::key);
        if key.is_some() || self.tilt_key.is_some() {
            if key != self.tilt_key {
                self.layouts.clear();
            }
            self.tilt_key = key;
        }
        let mut built = 0;
        let mut order: Vec<LineSlot> = Vec::new();
        for (ci, c) in cands.iter().enumerate() {
            if c.verts.len() < 2 {
                continue;
            }
            let mut style = c.style;
            if let Some(o) = knobs.offset {
                style.offset_px = o as f32;
            }
            let (rx, ry) = to_screen(c.verts[0].1, c.verts[0].2);
            let sig = (geometry_sig(c.verts), style_sig(&style));
            let fresh = self
                .layouts
                .get(&c.way_id)
                .is_some_and(|e| e.sig == sig && e.text == c.text);
            if !fresh {
                let rel: Vec<Pt> = c
                    .verts
                    .iter()
                    .map(|&(_, x, y)| {
                        let (sx, sy) = to_screen(x, y);
                        (sx - rx, sy - ry)
                    })
                    .collect();
                let font_px = style.look.font_px;
                let fit =
                    tilt.map(|t| move |c: Pt, dir: Pt| t.fit((c.0 + rx, c.1 + ry), dir, font_px));
                let labels = self
                    .layout_fit(
                        &c.text,
                        &rel,
                        &style,
                        fit.as_ref().map(|f| f as &dyn Fn(Pt, Pt) -> Option<f32>),
                    )
                    .into_iter()
                    .map(Arc::new)
                    .collect();
                self.layouts.insert(
                    c.way_id,
                    CacheEntry {
                        text: c.text.clone(),
                        sig,
                        labels,
                    },
                );
                built += 1;
            }
            for (slot, label) in self.layouts[&c.way_id].labels.iter().enumerate() {
                let priority = c.priority.with_recent(prev.contains(&(c.way_id, slot)));
                let rects = label
                    .boxes
                    .iter()
                    .map(|b| Rect::new(rx + b[0], ry + b[1], rx + b[2], ry + b[3]))
                    .collect();
                order.push(LineSlot {
                    ci,
                    slot,
                    priority,
                    rects,
                });
            }
        }
        (order, built)
    }

    /// The placed label for an accepted [`LineSlot`] of candidate `c`.
    pub fn finish(
        &self,
        c: &Candidate<'_>,
        s: &LineSlot,
        to_screen: impl Fn(f64, f64) -> Pt,
        tilt: Option<&Tilt>,
    ) -> LinePlaced {
        let slot = s.slot;
        if let Some(t) = tilt {
            let label = self.layouts[&c.way_id].labels[slot].clone();
            let (x0, y0) = to_screen(c.verts[0].1, c.verts[0].2);
            let at = (x0 + label.anchor.0, y0 + label.anchor.1);
            let (mx, my) = t
                .proj
                .to_ground(at.0, at.1)
                .unwrap_or((c.verts[0].1, c.verts[0].2));
            // Enough road either side for the label even where it recedes as
            // steeply as a name may.
            let ppm = t.proj.pixels_per_meter().0 * t.proj.scale_at(mx, my);
            let reach = f64::from(label.length) / (ppm * f64::from(TILT_MIN_ALONG)).max(1e-9);
            let ground = GroundPath::around(c.verts, (mx, my), reach);
            return LinePlaced {
                way_id: c.way_id,
                slot,
                mx,
                my,
                label,
                look: c.style.look,
                born: None,
                ground: Some(Arc::new(ground)),
            };
        }
        {
            let label = self.layouts[&c.way_id].labels[slot].clone();
            // Mercator position of the label's anchor: the way's first vertex
            // plus the anchor's pixel offset (screen y points down).
            let (x0, y0) = (c.verts[0].1, c.verts[0].2);
            let px_per_m = (to_screen(x0 + 1.0, y0).0 - to_screen(x0, y0).0) as f64;
            let (mx, my) = if px_per_m.abs() > 1e-9 {
                (
                    x0 + label.anchor.0 as f64 / px_per_m,
                    y0 - label.anchor.1 as f64 / px_per_m,
                )
            } else {
                (x0, y0)
            };
            LinePlaced {
                way_id: c.way_id,
                slot,
                mx,
                my,
                label,
                look: c.style.look,
                born: None,
                ground: None,
            }
        }
    }

    /// Place and emit in one go, with no obstacles and no hysteresis: what
    /// a bench or a test wants.
    pub fn frame(
        &mut self,
        cands: &[Candidate<'_>],
        zoom: f64,
        to_screen: impl Fn(f64, f64) -> Pt,
        origin: Pt,
        view: (f32, f32),
        out: &mut FrameOut,
    ) {
        let (placed, built) = self.place(
            cands,
            zoom,
            &BenchKnobs::default(),
            &to_screen,
            view,
            &[],
            &HashSet::new(),
        );
        out.layouts_built += built;
        emit_frame(&placed, to_screen, origin, view, Instant::now(), out);
    }
}

/// Transform the placed labels' cached triangles onto the screen: the only
/// per-frame work. Labels outside the view are skipped; a label still
/// fading in (`born`) is drawn at the matching opacity.
pub fn emit_frame(
    placed: &[LinePlaced],
    to_screen: impl Fn(f64, f64) -> Pt,
    origin: Pt,
    view: (f32, f32),
    now: Instant,
    out: &mut FrameOut,
) {
    emit_frame_with(placed, to_screen, None, origin, view, now, out);
}

/// [`emit_frame`] for a view `proj` projects: labels placed on the tilted
/// map (with a [`GroundPath`]) are laid along their road as `proj` sees it,
/// glyph by glyph, each turned to the road's direction on screen there and
/// the whole label sized by its distance; the others are moved with their
/// anchor as on the flat map.
pub fn emit_frame_with(
    placed: &[LinePlaced],
    to_screen: impl Fn(f64, f64) -> Pt,
    proj: Option<&MercatorProjector>,
    origin: Pt,
    view: (f32, f32),
    now: Instant,
    out: &mut FrameOut,
) {
    let mut path: Vec<Pt> = Vec::new();
    for p in placed {
        if let (Some(g), Some(proj)) = (&p.ground, proj) {
            emit_on_ground(p, g, proj, origin, view, now, &mut path, out);
            continue;
        }
        let (sx, sy) = to_screen(p.mx, p.my);
        // The reference point (the way's first vertex) at today's scale
        // relative to the anchor.
        let (rx, ry) = (sx - p.label.anchor.0, sy - p.label.anchor.1);
        let b = p.label.bbox;
        if rx + b[2] < 0.0 || ry + b[3] < 0.0 || rx + b[0] > view.0 || ry + b[1] > view.1 {
            continue;
        }
        out.labels += 1;
        let (ax, ay) = (rx + origin.0, ry + origin.1);
        let fade = crate::layers::labels::fade_alpha(p.born, now);
        let look = &p.look;
        let (fill_c, halo_c) = (
            rgba(look.color, fade),
            rgba(look.halo_color, look.halo_alpha * fade),
        );
        for g in &p.label.glyphs {
            let (gx, gy) = (ax + g.x, ay + g.y);
            let xf = |&(vx, vy): &Pt| (gx + vx * g.cos - vy * g.sin, gy + vx * g.sin + vy * g.cos);
            batch(&mut out.halo, halo_c).extend(g.mesh.halo.iter().map(xf));
            batch(&mut out.fill, fill_c).extend(g.mesh.fill.iter().map(xf));
        }
    }
}

/// One tilted-map label laid along its road as `proj` sees it now (see
/// [`emit_frame_with`]). `path` is scratch space.
#[allow(clippy::too_many_arguments)]
fn emit_on_ground(
    p: &LinePlaced,
    g: &GroundPath,
    proj: &MercatorProjector,
    origin: Pt,
    view: (f32, f32),
    now: Instant,
    path: &mut Vec<Pt>,
    out: &mut FrameOut,
) {
    let label = &p.label;
    let a = proj.to_screen(p.mx, p.my);
    let scale = tilt_label_scale(proj.scale_at(p.mx, p.my));
    let reach = label.length * scale;
    if !(a.0.is_finite() && a.1.is_finite())
        || a.0 + reach < 0.0
        || a.1 + reach < 0.0
        || a.0 - reach > view.0
        || a.1 - reach > view.1
        || g.pts.len() < 2
    {
        return;
    }
    path.clear();
    path.extend(g.pts.iter().map(|&(x, y)| proj.to_screen(x, y)));
    if path.iter().any(|q| !(q.0.is_finite() && q.1.is_finite())) {
        return;
    }
    let m = metrics(path);
    let seg = g.seg.min(path.len() - 2);
    // Arc length of the anchor along the path on screen.
    let at = m.cum[seg] + dist2(path[seg], a).sqrt();
    out.labels += 1;
    let fade = crate::layers::labels::fade_alpha(p.born, now);
    let look = &p.look;
    let (fill_c, halo_c) = (
        rgba(look.color, fade),
        rgba(look.halo_color, look.halo_alpha * fade),
    );
    let ly = 0.35 * label.size - scaled_offset(label.offset, label.size, scale) / scale;
    for gl in &label.glyphs {
        let s = if label.flip {
            at - gl.mid * scale
        } else {
            at + gl.mid * scale
        };
        let ((x, y), tangent) = point_at(path, &m, s);
        let angle = if label.flip {
            tangent + std::f32::consts::PI
        } else {
            tangent
        };
        let (sin, cos) = angle.sin_cos();
        let (sin, cos) = (sin * scale, cos * scale);
        let lx = -gl.half_adv;
        let gx = origin.0 + x + lx * cos - ly * sin;
        let gy = origin.1 + y + lx * sin + ly * cos;
        let xf = |&(vx, vy): &Pt| (gx + vx * cos - vy * sin, gy + vx * sin + vy * cos);
        batch(&mut out.halo, halo_c).extend(gl.mesh.halo.iter().map(xf));
        batch(&mut out.fill, fill_c).extend(gl.mesh.fill.iter().map(xf));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tags::Tags;

    fn way(pts: &[(f64, f64)]) -> Vec<(NodeId, f64, f64)> {
        pts.iter()
            .enumerate()
            .map(|(i, &(x, y))| (NodeId(i as i64), x, y))
            .collect()
    }

    #[test]
    fn geometry_sig_is_order_sensitive() {
        let pts = [(0.0, 0.0), (10.0, 5.0), (20.0, 0.0), (30.0, 7.0)];
        let fwd = way(&pts);
        let mut rev_pts = pts;
        rev_pts.reverse();
        let rev = way(&rev_pts);
        assert_ne!(geometry_sig(&fwd), geometry_sig(&rev));
        assert_eq!(geometry_sig(&fwd), geometry_sig(&way(&pts)));

        let mut moved = pts;
        moved[2].1 += 0.5;
        assert_ne!(geometry_sig(&fwd), geometry_sig(&way(&moved)));

        // Same vertex count and same coordinate sums, different shape.
        let a = way(&[(0.0, 0.0), (4.0, 1.0), (2.0, 5.0)]);
        let b = way(&[(1.0, 2.0), (2.0, 2.0), (3.0, 2.0)]);
        assert_ne!(geometry_sig(&a), geometry_sig(&b));
    }

    fn straight(len: f32) -> Vec<Pt> {
        vec![(0.0, 0.0), (len / 2.0, 0.0), (len, 0.0)]
    }

    #[test]
    fn flip_keeps_text_upright() {
        assert!(!needs_flip(1.0, 0.0));
        assert!(needs_flip(-1.0, 0.0));
        assert!(!needs_flip(1.0, 5.0));
        assert!(!needs_flip(-0.0, 1.0)); // N-S reading downward
        assert!(needs_flip(0.0, -1.0)); // reading upward is flipped
        assert!(needs_flip(-1.0, -1.0));
        assert!(!needs_flip(-0.00001, 1.0));
    }

    #[test]
    fn flatten_quad_hits_endpoint_and_tolerance() {
        let (p0, p1, p2) = ((0.0, 0.0), (5.0, 10.0), (10.0, 0.0));
        let mut out = Vec::new();
        flatten_quad(p0, p1, p2, 0.05, &mut out);
        assert_eq!(*out.last().unwrap(), p2);
        // Midpoint of the true curve is (5, 5); the polyline must be within
        // tolerance of it.
        let mut prev = p0;
        let mut best = f32::MAX;
        for &p in &out {
            // Distance from (5,5) to segment prev-p.
            let (dx, dy) = (p.0 - prev.0, p.1 - prev.1);
            let t =
                (((5.0 - prev.0) * dx + (5.0 - prev.1) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
            let q = (prev.0 + t * dx, prev.1 + t * dy);
            best = best.min(dist2(q, (5.0, 5.0)).sqrt());
            prev = p;
        }
        assert!(best <= 0.05 + 1e-3, "deviation {best}");
        // Looser tolerance, fewer points.
        let mut coarse = Vec::new();
        flatten_quad(p0, p1, p2, 1.0, &mut coarse);
        assert!(coarse.len() < out.len());
    }

    #[test]
    fn flatten_cubic_hits_endpoint() {
        let mut out = Vec::new();
        flatten_cubic(
            (0.0, 0.0),
            (0.0, 10.0),
            (10.0, 10.0),
            (10.0, 0.0),
            0.1,
            &mut out,
        );
        assert_eq!(*out.last().unwrap(), (10.0, 0.0));
        assert!(out.len() > 3);
        let mut line = Vec::new();
        flatten_cubic(
            (0.0, 0.0),
            (1.0, 0.0),
            (2.0, 0.0),
            (3.0, 0.0),
            0.1,
            &mut line,
        );
        assert_eq!(line.len(), 1);
    }

    #[test]
    fn triangulate_square_with_hole() {
        let outer = vec![(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)];
        let hole = vec![(3.0, 3.0), (3.0, 7.0), (7.0, 7.0), (7.0, 3.0)];
        let tris = triangulate_contours(&[outer, hole]);
        assert_eq!(tris.len() % 3, 0);
        let area: f32 = tris.chunks(3).map(|t| signed_area(t).abs()).sum();
        assert!((area - (100.0 - 16.0)).abs() < 1e-3, "area {area}");
    }

    #[test]
    fn straight_way_gets_a_centred_window() {
        let pts = straight(200.0);
        let m = metrics(&pts);
        let w = choose_windows(&m, 60.0, 300.0, 10);
        assert_eq!(w.len(), 1);
        assert!((w[0] + 30.0 - 100.0).abs() <= 4.0);
    }

    #[test]
    fn too_short_way_gets_nothing() {
        let m = metrics(&straight(60.0));
        assert!(choose_windows(&m, 60.0, 300.0, 10).is_empty());
        assert!(choose_windows(&m, 50.0, 300.0, 10).is_empty()); // 50 * 1.2 = 60 fits
    }

    #[test]
    fn long_way_repeats_labels_without_overlap() {
        let m = metrics(&straight(1500.0));
        let w = choose_windows(&m, 80.0, 300.0, 10);
        assert!(w.len() >= 3);
        for pair in w.windows(2) {
            assert!(pair[1] >= pair[0] + 80.0);
        }
    }

    #[test]
    fn sharp_corner_blocks_window_but_leaves_straight_part() {
        // 100 px east, then a 90 degree turn, then 100 px south.
        let pts = vec![(0.0, 0.0), (100.0, 0.0), (100.0, 100.0)];
        let m = metrics(&pts);
        assert!((m.turn[1] - 90.0).abs() < 1e-3);
        assert!(!window_ok(&m, 70.0, 130.0, 25.0, 45.0));
        assert!(window_ok(&m, 0.0, 90.0, 25.0, 45.0));
        let w = choose_windows(&m, 60.0, 300.0, 10);
        assert_eq!(w.len(), 1);
        assert!(w[0] + 60.0 <= 100.0 + 1e-3 || w[0] >= 100.0 - 1e-3);
    }

    #[test]
    fn total_turn_limit_applies() {
        // Three 20 degree bends: each under 25, sum 60 over 45.
        let mut pts = vec![(0.0, 0.0)];
        let mut ang = 0.0f32;
        let mut p = (0.0f32, 0.0f32);
        for _ in 0..4 {
            p = (p.0 + 30.0 * ang.cos(), p.1 + 30.0 * ang.sin());
            pts.push(p);
            ang += 20.0f32.to_radians();
        }
        let m = metrics(&pts);
        assert!(window_ok(&m, 0.0, 120.0, 25.0, 100.0));
        assert!(!window_ok(&m, 0.0, 120.0, 25.0, 45.0));
    }

    #[test]
    fn point_at_interpolates() {
        let pts = vec![(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)];
        let m = metrics(&pts);
        let (p, a) = point_at(&pts, &m, 15.0);
        assert!((p.0 - 10.0).abs() < 1e-4 && (p.1 - 5.0).abs() < 1e-4);
        assert!((a - std::f32::consts::FRAC_PI_2).abs() < 1e-4);
    }

    #[test]
    fn layout_flips_westbound_way_and_caches_glyph_meshes() {
        let mut cache = LineLabelCache::default();
        let east: Vec<Pt> = vec![(0.0, 0.0), (150.0, 0.0), (300.0, 0.0)];
        let west: Vec<Pt> = east.iter().rev().copied().collect();
        let a = cache.layout("Main Street", &east, &LabelStyle::default());
        let b = cache.layout("Main Street", &west, &LabelStyle::default());
        assert_eq!(a.len(), 1);
        assert_eq!(b.len(), 1);
        // Both read left to right: first glyph rotation is 0 either way.
        assert!((a[0].glyphs[0].sin).abs() < 1e-3 && a[0].glyphs[0].cos > 0.99);
        assert!((b[0].glyphs[0].sin).abs() < 1e-3 && b[0].glyphs[0].cos > 0.99);
        assert!(a[0].glyphs[0].x < a[0].glyphs.last().unwrap().x);
        assert!(b[0].glyphs[0].x < b[0].glyphs.last().unwrap().x);
        let n = cache.glyph_cache_len();
        cache.layout("Main Street", &east, &LabelStyle::default());
        assert_eq!(cache.glyph_cache_len(), n);
    }

    #[test]
    fn layout_vertical_way_reads_downward() {
        let mut cache = LineLabelCache::default();
        let up: Vec<Pt> = vec![(0.0, 300.0), (0.0, 150.0), (0.0, 0.0)];
        let l = cache.layout("Oak Ave", &up, &LabelStyle::default());
        assert_eq!(l.len(), 1);
        // Reads top to bottom: rotation +90 degrees.
        let g = &l[0].glyphs[0];
        assert!(g.cos.abs() < 1e-3 && g.sin > 0.99);
    }

    fn cache_with_offset(offset_px: f32) -> (LineLabelCache, LabelStyle) {
        (
            LineLabelCache::default(),
            LabelStyle {
                offset_px,
                ..LabelStyle::default()
            },
        )
    }

    /// Screen position of a glyph's x-height centre line, at the glyph origin.
    fn xheight_point(g: &PlacedGlyph, size: f32) -> Pt {
        let h = 0.35 * size;
        (g.x + h * g.sin, g.y - h * g.cos)
    }

    #[test]
    fn zero_offset_centres_text_on_the_way() {
        let (mut c, st) = cache_with_offset(0.0);
        let l = c.layout("Main Street", &straight(300.0), &st);
        for g in &l[0].glyphs {
            assert!(xheight_point(g, 12.0).1.abs() < 1e-3);
        }
    }

    #[test]
    fn offset_lifts_text_above_the_way_in_both_reading_directions() {
        let (mut c, st) = cache_with_offset(6.0);
        let east: Vec<Pt> = vec![(0.0, 0.0), (150.0, 0.0), (300.0, 0.0)];
        let west: Vec<Pt> = east.iter().rev().copied().collect();
        for pts in [east, west] {
            let l = c.layout("Main Street", &pts, &st);
            for g in &l[0].glyphs {
                // Upright text: up is smaller screen y, 6 px off the line.
                assert!((xheight_point(g, 12.0).1 + 6.0).abs() < 1e-3);
            }
        }
    }

    #[test]
    fn offset_on_a_vertical_way_goes_to_the_text_top_side() {
        // Reads downward (rotated 90 degrees clockwise): the text top points
        // east, so "above" is +x, whichever way the way is digitised.
        let (mut c, st) = cache_with_offset(6.0);
        let down: Vec<Pt> = vec![(0.0, 0.0), (0.0, 150.0), (0.0, 300.0)];
        let up: Vec<Pt> = down.iter().rev().copied().collect();
        for pts in [down, up] {
            let l = c.layout("Oak Ave", &pts, &st);
            for g in &l[0].glyphs {
                assert!((xheight_point(g, 12.0).0 - 6.0).abs() < 1e-3);
            }
        }
    }

    #[test]
    fn offset_follows_a_curve_radially() {
        // Arc of radius 300 whose centre is below it (screen y down), read
        // west to east: the text top is away from the centre, so each glyph
        // sits 300 + offset from the centre. Reversed digitisation gives the
        // same result.
        let r = 300.0f32;
        let arc: Vec<Pt> = (0..=24)
            .map(|i| {
                let a = (-35.0 + 70.0 * i as f32 / 24.0).to_radians();
                (r * a.sin(), r - r * a.cos())
            })
            .collect();
        let rev: Vec<Pt> = arc.iter().rev().copied().collect();
        let (mut c, st) = cache_with_offset(6.0);
        for pts in [arc, rev] {
            let l = c.layout("Washington", &pts, &st);
            assert!(!l.is_empty());
            for g in &l[0].glyphs {
                let (x, y) = xheight_point(g, 12.0);
                let d = (x * x + (y - r) * (y - r)).sqrt();
                assert!((d - (r + 6.0)).abs() < 0.4, "radius {d}");
            }
        }
    }

    #[test]
    fn collision_boxes_include_the_offset() {
        let (mut flat, st0) = cache_with_offset(0.0);
        let (mut lifted, st10) = cache_with_offset(10.0);
        let a = flat.layout("Main Street", &straight(300.0), &st0)[0].bbox;
        let b = lifted.layout("Main Street", &straight(300.0), &st10)[0].bbox;
        assert!((a[1] - b[1] - 10.0).abs() < 1e-3);
        assert!((a[3] - b[3] - 10.0).abs() < 1e-3);
    }

    #[test]
    fn bench_spec_parses() {
        assert_eq!(
            parse_bench("on halo=none repeat=4"),
            Ok(BenchKnobs {
                labels: true,
                halo: MeshHalo::None,
                repeat: 4,
                offset: None
            })
        );
        assert!(!parse_bench("off").unwrap().labels);
        assert!(parse_bench("halo=wat").is_err());
        // The stamp tells distinct settings apart.
        let k = parse_bench("halo=offset4 repeat=3").unwrap();
        assert_eq!(k.stamp() & 1, 1);
        assert_ne!(k.stamp(), BenchKnobs::default().stamp());
    }

    #[test]
    fn missing_glyph_skips_label() {
        let mut cache = LineLabelCache::default();
        assert!(cache
            .layout("\u{4e2d}\u{6587}", &straight(300.0), &LabelStyle::default())
            .is_empty());
    }

    fn cand<'a>(way_id: i64, text: &'a str, verts: &'a [(NodeId, f64, f64)]) -> Candidate<'a> {
        Candidate {
            way_id,
            text: text.to_string(),
            verts,
            style: LabelStyle::default(),
            priority: 40.into(),
        }
    }

    /// 1 mercator unit = 1.5 px, y up, shifted so the way sits mid-view.
    fn to_screen(x: f64, y: f64) -> Pt {
        (x as f32 * 1.5 + 100.0, -(y as f32) * 1.5 + 100.0)
    }

    fn east_way() -> Vec<(NodeId, f64, f64)> {
        vec![
            (NodeId(1), 0.0, 0.0),
            (NodeId(2), 100.0, 0.0),
            (NodeId(3), 200.0, 0.0),
        ]
    }

    #[test]
    fn point_label_obstacles_block_line_labels() {
        let mut cache = LineLabelCache::default();
        let verts = east_way();
        let cands = [cand(1, "Elm St", &verts)];
        let view = (800.0, 600.0);
        let (free, _) = cache.place(
            &cands,
            17.0,
            &BenchKnobs::default(),
            to_screen,
            view,
            &[],
            &HashSet::new(),
        );
        assert_eq!(free.len(), 1);
        // A point label (or icon) right where the street name would go.
        let blocker = Rect::new(150.0, 70.0, 260.0, 130.0);
        let (blocked, _) = cache.place(
            &cands,
            17.0,
            &BenchKnobs::default(),
            to_screen,
            view,
            &[blocker],
            &HashSet::new(),
        );
        assert!(blocked.is_empty());
        // Far away it does not matter.
        let far = Rect::new(600.0, 400.0, 700.0, 450.0);
        let (ok, _) = cache.place(
            &cands,
            17.0,
            &BenchKnobs::default(),
            to_screen,
            view,
            &[far],
            &HashSet::new(),
        );
        assert_eq!(ok.len(), 1);
    }

    #[test]
    fn hysteresis_keeps_the_previous_winner_of_two_overlapping_labels() {
        let mut cache = LineLabelCache::default();
        let verts = east_way();
        // Same geometry, so only priority and the bonus decide. Way 2 is a
        // little more important, way 1 was placed last time.
        let mut a = cand(1, "Elm St", &verts);
        let mut b = cand(2, "Elm St", &verts);
        a.priority = 40.into();
        b.priority = 50.into();
        let view = (800.0, 600.0);
        let none = HashSet::new();
        let (fresh, _) = cache.place(
            &[a, b],
            17.0,
            &BenchKnobs::default(),
            to_screen,
            view,
            &[],
            &none,
        );
        assert_eq!(fresh.iter().map(|p| p.way_id).collect::<Vec<_>>(), [2]);
        let prev: HashSet<(i64, usize)> = [(1, 0)].into();
        let a = cand(1, "Elm St", &verts);
        let mut b = cand(2, "Elm St", &verts);
        b.priority = 50.into();
        let (kept, _) = cache.place(
            &[a, b],
            17.0,
            &BenchKnobs::default(),
            to_screen,
            view,
            &[],
            &prev,
        );
        assert_eq!(kept.iter().map(|p| p.way_id).collect::<Vec<_>>(), [1]);
    }

    #[test]
    fn labels_must_fit_inside_the_view() {
        let mut cache = LineLabelCache::default();
        let verts = east_way();
        let cands = [cand(1, "Elm St", &verts)];
        // A view so narrow that the label cannot fit.
        let (p, _) = cache.place(
            &cands,
            17.0,
            &BenchKnobs::default(),
            to_screen,
            (180.0, 600.0),
            &[],
            &HashSet::new(),
        );
        assert!(p.is_empty());
    }

    #[test]
    fn per_label_colours_become_separate_batches() {
        let mut cache = LineLabelCache::default();
        let v1 = east_way();
        let v2: Vec<(NodeId, f64, f64)> = v1
            .iter()
            .map(|&(i, x, y)| (NodeId(i.get() + 10), x, y - 100.0))
            .collect();
        let mut red = cand(2, "Oak St", &v2);
        red.style.look.color = 0xff0000;
        let cands = [cand(1, "Elm St", &v1), red];
        let mut out = FrameOut::default();
        cache.frame(
            &cands,
            17.0,
            to_screen,
            (0.0, 0.0),
            (800.0, 600.0),
            &mut out,
        );
        assert_eq!(out.labels, 2);
        assert_eq!(out.fill.len(), 2);
        assert_eq!(out.halo.len(), 1, "both labels share the white halo");
    }

    #[test]
    fn default_stylesheet_labels_named_roads_and_waterways_along_the_line() {
        use crate::style::{Stylesheet, TextPosition};
        let s = Stylesheet::load_default();
        let tags =
            |k: &str, v: &str| -> Tags { [(k.to_string(), v.to_string())].into_iter().collect() };
        let road = s.way_text_style(&tags("highway", "residential"), false, 16.0);
        assert_eq!(road.position, Some(TextPosition::Line));
        assert_eq!(road.text.as_deref(), Some("name"));
        assert_eq!(road.offset, Some(8.2));
        assert_eq!(road.halo_color, Some(0xffffff));
        assert!(s
            .way_text_style(&tags("highway", "residential"), false, 15.0)
            .is_empty());
        let river = s.way_text_style(&tags("waterway", "river"), false, 17.0);
        assert_eq!(river.position, Some(TextPosition::Line));
        // Buildings and plain nodes get no line label.
        assert_ne!(
            s.way_text_style(&tags("building", "yes"), true, 17.0)
                .position,
            Some(TextPosition::Line)
        );
    }

    #[test]
    fn a_placed_label_stays_on_its_way_while_the_scale_changes() {
        let mut cache = LineLabelCache::default();
        let verts = east_way();
        let cands = [cand(1, "Elm St", &verts)];
        let (placed, _) = cache.place(
            &cands,
            17.0,
            &BenchKnobs::default(),
            to_screen,
            (800.0, 600.0),
            &[],
            &HashSet::new(),
        );
        assert_eq!(placed.len(), 1);
        let p = &placed[0];
        // The anchor is the middle of the window: on the way (y = 0).
        assert!(p.my.abs() < 1e-3);
        assert!(p.mx > 0.0 && p.mx < 200.0);
        // Zoom in a little without re-placing: the label centre follows the
        // way's own point to the new scale.
        let zoomed = |x: f64, y: f64| (x as f32 * 1.8 + 100.0, -(y as f32) * 1.8 + 100.0);
        let mut out = FrameOut::default();
        emit_frame(
            &placed,
            zoomed,
            (0.0, 0.0),
            (800.0, 600.0),
            Instant::now(),
            &mut out,
        );
        let pts: Vec<Pt> = out
            .fill
            .iter()
            .flat_map(|(_, v)| v.iter().copied())
            .collect();
        let cx = (pts.iter().map(|p| p.0).fold(f32::MAX, f32::min)
            + pts.iter().map(|p| p.0).fold(f32::MIN, f32::max))
            / 2.0;
        assert!((cx - (p.mx as f32 * 1.8 + 100.0)).abs() < 4.0, "cx {cx}");
        // And it sits just above the way line (y = 100 on screen).
        let cy = pts.iter().map(|p| p.1).sum::<f32>() / pts.len() as f32;
        assert!(cy < 100.0 && cy > 100.0 - 15.0, "cy {cy}");
    }

    #[test]
    fn fade_in_only_for_labels_that_were_not_there_before() {
        let verts = east_way();
        let mut cache = LineLabelCache::default();
        let cands = [cand(1, "Elm St", &verts)];
        let place = |c: &mut LineLabelCache| {
            c.place(
                &cands,
                17.0,
                &BenchKnobs::default(),
                to_screen,
                (800.0, 600.0),
                &[],
                &HashSet::new(),
            )
            .0
        };
        let fade = std::time::Duration::from_millis(140);
        let t0 = Instant::now();
        let mut st = LineState::default();
        st.store(place(&mut cache), 17.0, t0, 1.0, fade);
        assert!(st.placed[0].born.is_some());
        assert_eq!(st.fade_end, Some(t0 + fade));
        // Same labels again at a nearby zoom: already on screen, opaque.
        st.store(place(&mut cache), 17.4, t0, 1.0, fade);
        assert!(st.placed[0].born.is_none());
        assert_eq!(st.fade_end, None);
        // A big zoom jump counts as new.
        st.store(place(&mut cache), 19.0, t0, 1.0, fade);
        assert!(st.placed[0].born.is_some());
    }

    #[test]
    fn halo_opacity_and_fade_set_the_batch_alpha() {
        assert_eq!(rgba(0xffffff, 1.0), 0xffffffff);
        assert_eq!(rgba(0xffffff, 0.9), 0xffffffe0);
        assert_eq!(rgba(0x102030, 0.0), 0x10203000);
        let mut cache = LineLabelCache::default();
        let verts = east_way();
        let mut c = cand(1, "Elm St", &verts);
        c.style.look.halo_alpha = 0.5;
        let mut out = FrameOut::default();
        cache.frame(&[c], 17.0, to_screen, (0.0, 0.0), (800.0, 600.0), &mut out);
        assert_eq!(out.halo[0].0 & 0xff, 0x80);
        assert_eq!(out.fill[0].0 & 0xff, 0xff);
    }

    #[test]
    fn line_look_resolves_defaults_and_every_property() {
        let bare = LabelStyle::resolve(&TextStyle::default(), 0.0);
        assert_eq!(bare.look.font_px, 12.0);
        assert_eq!(
            (bare.look.color, bare.look.halo_color),
            (0x1f2937, 0xffffff)
        );
        assert_eq!((bare.look.halo_radius, bare.look.halo_alpha), (1.5, 0.9));
        assert!((bare.offset_px - 6.2).abs() < 1e-5);
        assert_eq!(bare, LabelStyle::default());
        let all = TextStyle {
            font_size: Some(15.0),
            color: Some(0x112233),
            halo_color: Some(0x445566),
            halo_radius: Some(2.5),
            halo_opacity: Some(0.4),
            offset: Some(-8.0),
            ..TextStyle::default()
        };
        let s = LabelStyle::resolve(&all, 2.0);
        assert_eq!(s.look.font_px, 15.0);
        assert_eq!((s.look.color, s.look.halo_color), (0x112233, 0x445566));
        assert_eq!((s.look.halo_radius, s.look.halo_alpha), (2.5, 0.4));
        assert_eq!(s.offset_px, -8.0);
        // A small stylesheet offset is pushed clear of a wide road.
        let small = TextStyle {
            offset: Some(1.0),
            ..TextStyle::default()
        };
        assert!((LabelStyle::resolve(&small, 6.0).offset_px - (0.35 * 12.0 + 6.0)).abs() < 1e-5);
    }

    #[test]
    fn clear_offset_pushes_text_off_wide_roads_and_keeps_zero_and_sign() {
        // size 12 -> 4.2 + half-width.
        assert_eq!(clear_offset(0.0, 12.0, 6.0), 0.0);
        assert!((clear_offset(6.2, 12.0, 2.0) - 6.2).abs() < 1e-5);
        assert!((clear_offset(6.2, 12.0, 6.0) - 10.2).abs() < 1e-5);
        assert!((clear_offset(-3.0, 12.0, 6.0) + 10.2).abs() < 1e-5);
        assert!((clear_offset(20.0, 12.0, 6.0) - 20.0).abs() < 1e-5);
    }

    #[test]
    fn negative_offset_puts_text_below_the_line() {
        let mut c = LineLabelCache::default();
        let st = LabelStyle {
            offset_px: -6.0,
            ..LabelStyle::default()
        };
        let l = c.layout("Main Street", &straight(300.0), &st);
        for g in &l[0].glyphs {
            assert!((xheight_point(g, 12.0).1 - 6.0).abs() < 1e-3);
        }
        // Still upright on a westbound way.
        let west: Vec<Pt> = straight(300.0).into_iter().rev().collect();
        let l = c.layout("Main Street", &west, &st);
        for g in &l[0].glyphs {
            assert!(g.cos > 0.99);
            assert!((xheight_point(g, 12.0).1 - 6.0).abs() < 1e-3);
        }
    }

    #[test]
    fn a_ring_gets_windows_across_its_seam() {
        // A ring of 24 points on a circle (radius 100 px).
        let r = 100.0f32;
        let ring: Vec<Pt> = (0..=24)
            .map(|i| {
                let a = (i as f32 / 24.0) * std::f32::consts::TAU;
                (r * a.cos(), r * a.sin())
            })
            .collect();
        let mut c = LineLabelCache::default();
        let st = LabelStyle::default();
        let l = c.layout("Ring", &ring, &st);
        assert!(!l.is_empty(), "a label fits on the ring");
        // Pure window check: on the doubled ring a window starting 10 px
        // before the seam is straight enough and chosen if it is closest to
        // its slot centre.
        let mut twice = ring.clone();
        twice.extend(ring[1..].iter().copied());
        let m = metrics(&twice);
        let span = 2.0 * std::f32::consts::PI * r;
        let w = choose_windows_in(&m, span, 30.0, 300.0, 4);
        assert!(!w.is_empty());
        assert!(w[0] < span);
        assert!(w[0] + 30.0 > 0.0);
        // A window straddling the seam passes the straightness test.
        assert!(window_ok(&m, span - 10.0, span + 20.0, 25.0, 100.0));
    }

    #[test]
    fn frame_skips_colliding_labels_and_reuses_layouts() {
        let mut cache = LineLabelCache::default();
        // Two identical overlapping ways at z17.
        let verts: Vec<(NodeId, f64, f64)> = vec![
            (NodeId(1), 0.0, 0.0),
            (NodeId(2), 100.0, 0.0),
            (NodeId(3), 200.0, 0.0),
        ];
        let cands = [cand(1, "Elm St", &verts), cand(2, "Elm St", &verts)];
        let mut out = FrameOut::default();
        cache.frame(
            &cands,
            17.0,
            to_screen,
            (0.0, 0.0),
            (800.0, 600.0),
            &mut out,
        );
        assert_eq!(out.labels, 1);
        assert_eq!(out.layouts_built, 2);
        let (nf, nh) = out.vertex_counts();
        assert!(nf > 0 && nf % 3 == 0);
        assert!(nh > 0);
        let mut out2 = FrameOut::default();
        cache.frame(
            &cands,
            17.0,
            to_screen,
            (0.0, 0.0),
            (800.0, 600.0),
            &mut out2,
        );
        assert_eq!(out2.layouts_built, 0);
        let mut low = FrameOut::default();
        cache.frame(
            &cands,
            14.0,
            to_screen,
            (0.0, 0.0),
            (800.0, 600.0),
            &mut low,
        );
        assert_eq!(low.labels, 0);
    }

    #[test]
    fn scaled_offset_keeps_scale_one_zero_and_sign() {
        assert_eq!(scaled_offset(7.5, 12.0, 1.0), 7.5);
        assert_eq!(scaled_offset(0.0, 12.0, 1.4), 0.0);
        assert!(scaled_offset(7.5, 12.0, 1.4) > 7.5);
        assert!(scaled_offset(-7.5, 12.0, 1.4) < -7.5);
        assert!(scaled_offset(7.5, 12.0, 0.7) < 7.5);
    }

    #[test]
    fn layout_fit_scales_each_label_and_drops_the_unreadable() {
        let mut c = LineLabelCache::default();
        let st = LabelStyle::default();
        let pts = straight(400.0);
        let plain = c.layout("Main Street", &pts, &st);
        let same = c.layout_fit("Main Street", &pts, &st, None);
        assert_eq!(plain.len(), 1);
        assert_eq!(plain[0].length, same[0].length);
        assert_eq!(plain[0].glyphs[0].x, same[0].glyphs[0].x);

        let big = |_: Pt, _: Pt| Some(1.5);
        let scaled = c.layout_fit("Main Street", &pts, &st, Some(&big));
        // The first window, and the fallbacks slid along the road.
        assert!(!scaled.is_empty());
        let l = &scaled[0];
        let pad = c.tuning.pad_px;
        assert!(((l.length - 2.0 * pad) - 1.5 * (plain[0].length - 2.0 * pad)).abs() < 0.01);
        let g = &l.glyphs[0];
        assert!(((g.cos * g.cos + g.sin * g.sin).sqrt() - 1.5).abs() < 1e-4);
        // Same middle.
        assert!((l.anchor.0 - plain[0].anchor.0).abs() < 0.5);

        let never = |_: Pt, _: Pt| None;
        assert!(c
            .layout_fit("Main Street", &pts, &st, Some(&never))
            .is_empty());
    }

    #[test]
    fn tilted_fallback_windows_all_overlap_the_first() {
        let mut c = LineLabelCache::default();
        let st = LabelStyle::default();
        let one = |_: Pt, _: Pt| Some(1.0);
        // Short enough for one window (and its fallbacks).
        let l = c.layout_fit("Main Street", &straight(260.0), &st, Some(&one));
        assert!(l.len() > 1);
        let span = |p: &PlacedLabel| (p.anchor.0 - p.length / 2.0, p.anchor.0 + p.length / 2.0);
        for a in &l {
            for b in &l {
                let (a0, a1) = span(a);
                let (b0, b1) = span(b);
                assert!(a0 < b1 - 5.0 && b0 < a1 - 5.0, "{a0}..{a1} vs {b0}..{b1}");
            }
        }
    }

    #[test]
    fn ground_path_walks_both_ways_and_across_a_ring_seam() {
        let line = way(&[
            (0.0, 0.0),
            (10.0, 0.0),
            (20.0, 0.0),
            (30.0, 0.0),
            (40.0, 0.0),
        ]);
        let g = GroundPath::around(&line, (21.0, 0.0), 5.0);
        assert_eq!(g.pts[g.seg], (20.0, 0.0));
        assert_eq!(g.pts[g.seg + 1], (30.0, 0.0));
        assert_eq!(g.pts.first(), Some(&(10.0, 0.0)));
        // At an end it stops there.
        let g = GroundPath::around(&line, (1.0, 0.0), 15.0);
        assert_eq!(g.pts[0], (0.0, 0.0));
        assert_eq!(g.seg, 0);
        // A closed square: the walk back from the first side continues on
        // the last one.
        let mut ring = way(&[
            (0.0, 0.0),
            (10.0, 0.0),
            (10.0, 10.0),
            (0.0, 10.0),
            (0.0, 0.0),
        ]);
        ring[4].0 = ring[0].0;
        let g = GroundPath::around(&ring, (1.0, 0.0), 6.0);
        assert_eq!(g.pts[g.seg], (0.0, 0.0));
        assert_eq!(g.pts[g.seg - 1], (0.0, 10.0));
    }

    fn tilted_view(pitch: f64, bearing: f64, x: f64) -> crate::coordinates::CoordinateTransform {
        crate::coordinates::CoordinateTransform::with_camera(
            crate::coordinates::LatLon::new(0.0, x),
            17.0,
            gpui::size(gpui::px(800.0), gpui::px(600.0)),
            pitch,
            bearing,
        )
    }

    #[test]
    fn tilt_fit_grows_names_near_the_eye_and_drops_far_or_receding_ones() {
        let t = Tilt {
            proj: tilted_view(60.0, 0.0, 0.0).projector(),
        };
        let size = LabelStyle::default().look.font_px;
        let near = t.fit((400.0, 560.0), (1.0, 0.0), size).unwrap();
        let mid = t.fit((400.0, 300.0), (1.0, 0.0), size).unwrap();
        assert!(near > mid && (mid - 1.0).abs() < 0.05, "{near} {mid}");
        // At the top edge a name is drawn at about 0.7 times its size: an
        // 11 px one is then too small to keep.
        assert!(t.fit((400.0, 10.0), (1.0, 0.0), 11.0).is_none(), "too far");
        // Straight up the screen recedes steeply near the top.
        assert!(t.fit((400.0, 120.0), (0.0, -1.0), size).is_none());
    }

    #[test]
    fn a_tilted_label_follows_its_road_while_the_view_pans() {
        use crate::coordinates::{lat_lon_to_mercator, LatLon};
        // An east-west road through the view centre.
        let m = |lon: f64| lat_lon_to_mercator(LatLon::new(0.0, lon));
        let verts: Vec<(NodeId, f64, f64)> = (0..=10)
            .map(|i| {
                let p = m(-0.002 + i as f64 * 0.0004);
                (NodeId(i), p.x, p.y)
            })
            .collect();
        let cands = [cand(1, "Main Street", &verts)];
        let view = tilted_view(50.0, 0.0, 0.0);
        let proj = view.projector();
        let tilt = Tilt { proj };
        let mut cache = LineLabelCache::default();
        let to_screen = |x: f64, y: f64| proj.to_screen(x, y);
        let (slots, _) = cache.prepare(
            &cands,
            17.0,
            &BenchKnobs::default(),
            to_screen,
            &HashSet::new(),
            Some(&tilt),
        );
        assert!(!slots.is_empty());
        let placed = cache.finish(&cands[slots[0].ci], &slots[0], to_screen, Some(&tilt));
        assert!(placed.ground.is_some());
        // Pan east: the road stays on the same screen row, the label moves
        // with its anchor and stays on the road.
        for x in [0.0, 0.0003] {
            let p = tilted_view(50.0, 0.0, x).projector();
            let mut out = FrameOut::default();
            emit_frame_with(
                std::slice::from_ref(&placed),
                |a, b| p.to_screen(a, b),
                Some(&p),
                (0.0, 0.0),
                (800.0, 600.0),
                Instant::now(),
                &mut out,
            );
            assert_eq!(out.labels, 1);
            let (ax, ay) = p.to_screen(placed.mx, placed.my);
            let fill = &out.fill[0].1;
            let n = fill.len() as f32;
            let cx = fill.iter().map(|v| v.0).sum::<f32>() / n;
            let cy = fill.iter().map(|v| v.1).sum::<f32>() / n;
            assert!((cx - ax).abs() < 20.0, "x {cx} vs anchor {ax}");
            // Above the road (default offset), within a line of it.
            assert!(cy < ay && ay - cy < 20.0, "y {cy} vs anchor {ay}");
        }
    }
}
