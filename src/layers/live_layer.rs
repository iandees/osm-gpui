//! The Live session layer: what the other people in a live session are
//! doing, drawn over the map — their unuploaded edits in each person's
//! colour, sketches, photo pins, shared locations and pointers with name
//! tags.
//!
//! Like the Notes layer, this is not OSM data: it is not editable, has no
//! upload diff, export or autosave snapshot, and nothing on it can be
//! selected. Its contents come from [`crate::live_session::LiveState`],
//! which the session's connection thread keeps up to date.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{point, px, rgba, size, AnyElement, Bounds, Hsla, PathBuilder, Pixels, Window};

use crate::layers::labels::paint_glyphs;
use crate::layers::paint::{circle_outline, paint_polygon, PaintFrame};
use crate::layers::{LayerHit, LayerId, LayerKind, MapLayer};
use crate::live_session::{
    parse_hex_color, Drawing, DrawingKind, EditFeature, EditStatus, Geometry, LiveState, Location,
    LonLat,
};
use crate::viewport::Viewport;

/// Deleted features, whoever deleted them.
const DELETED_RGB: u32 = 0xe03131;
const WHITE: u32 = 0xffffff;
/// Pointers idle this long fade.
const CURSOR_IDLE: Duration = Duration::from_secs(20);

pub struct LiveLayer {
    id: LayerId,
    name: String,
    visible: bool,
    state: Arc<Mutex<LiveState>>,
}

impl LiveLayer {
    pub fn new(id: LayerId, name: String, state: Arc<Mutex<LiveState>>) -> Self {
        Self {
            id,
            name,
            visible: true,
            state,
        }
    }
}

/// `0xRRGGBB` and an alpha byte as the `0xRRGGBBAA` gpui takes.
fn with_alpha(rgb: u32, a: u8) -> u32 {
    (rgb << 8) | a as u32
}

fn hsla(rgb: u32, a: u8) -> Hsla {
    rgba(with_alpha(rgb, a)).into()
}

/// Stroke the open polyline `pts` (window pixels).
fn paint_line(window: &mut Window, pts: &[(f32, f32)], color: u32, width: f32) {
    if pts.len() < 2 {
        return;
    }
    let mut b = PathBuilder::stroke(px(width));
    b.move_to(point(px(pts[0].0), px(pts[0].1)));
    for (x, y) in &pts[1..] {
        b.line_to(point(px(*x), px(*y)));
    }
    if let Ok(path) = b.build() {
        window.paint_path(path, rgba(color));
    }
}

/// `pts` cut into dashes `on` pixels long with `off`-pixel gaps.
fn dashes(pts: &[(f32, f32)], on: f32, off: f32) -> Vec<Vec<(f32, f32)>> {
    let mut out = Vec::new();
    let mut cur: Vec<(f32, f32)> = Vec::new();
    let mut drawing = true;
    let mut left = on;
    for w in pts.windows(2) {
        let (a, b) = (w[0], w[1]);
        let len = ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt();
        if len == 0.0 {
            continue;
        }
        let mut t = 0.0;
        if drawing && cur.is_empty() {
            cur.push(a);
        }
        while len - t > left {
            t += left;
            let p = (a.0 + (b.0 - a.0) * t / len, a.1 + (b.1 - a.1) * t / len);
            if drawing {
                cur.push(p);
                out.push(std::mem::take(&mut cur));
            } else {
                cur.push(p);
            }
            drawing = !drawing;
            left = if drawing { on } else { off };
        }
        left -= len - t;
        if drawing {
            cur.push(b);
        }
    }
    if drawing && cur.len() >= 2 {
        out.push(cur);
    }
    out
}

fn shape(window: &mut Window, text: &str, font_px: f32) -> gpui::ShapedLine {
    let mut font = window.text_style().font();
    font.weight = gpui::FontWeight::SEMIBOLD;
    let run = gpui::TextRun {
        len: text.len(),
        font,
        color: gpui::white(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_line(text.to_string().into(), px(font_px), &[run], None)
}

/// A rounded label: `text` in white on `bg`, its top-left at `(x, y)`.
fn paint_tag(window: &mut Window, text: &str, (x, y): (f32, f32), bg: u32, font_px: f32) {
    let line = shape(window, text, font_px);
    let (pad_x, pad_y) = (6.0, 3.0);
    let h = line.ascent.as_f32() + line.descent.as_f32() + 2.0 * pad_y;
    let w = line.width.as_f32() + 2.0 * pad_x;
    let b = Bounds {
        origin: point(px(x), px(y)),
        size: size(px(w), px(h)),
    };
    window.paint_quad(gpui::fill(b, hsla(bg, 0xf2)).corner_radii(px(h / 2.0)));
    paint_glyphs(
        window,
        &line,
        point(px(x + pad_x), px(y + pad_y) + line.ascent),
        hsla(WHITE, 0xff),
    );
}

/// The classic arrow pointer with its tip at `(x, y)`.
fn pointer_outline(x: f32, y: f32) -> Vec<(f32, f32)> {
    [
        (0.0, 0.0),
        (0.0, 17.0),
        (4.6, 12.8),
        (7.6, 19.4),
        (10.4, 18.2),
        (7.4, 11.8),
        (13.0, 11.8),
    ]
    .iter()
    .map(|(dx, dy)| (x + dx, y + dy))
    .collect()
}

/// Window pixels of the coordinates, and whether any of them is near the
/// view at all.
fn project(frame: &PaintFrame<'_>, coords: &[LonLat]) -> (Vec<(f32, f32)>, bool) {
    let (w, h) = frame.view_size();
    let mut any_near = false;
    let pts = coords
        .iter()
        .map(|c| {
            let (x, y) = frame.local_geo(c[1], c[0]);
            if x > -200.0 && y > -200.0 && x < w + 200.0 && y < h + 200.0 {
                any_near = true;
            }
            frame.to_window((x, y))
        })
        .collect();
    (pts, any_near)
}

fn paint_feature(window: &mut Window, frame: &PaintFrame<'_>, f: &EditFeature, rgb: u32) {
    match &f.g {
        Some(Geometry::LineString { coordinates }) => {
            let (pts, near) = project(frame, coordinates);
            if !near || pts.len() < 2 {
                return;
            }
            let closed = coordinates.len() >= 4 && coordinates.first() == coordinates.last();
            match f.s {
                EditStatus::Deleted => {
                    for dash in dashes(&pts, 6.0, 5.0) {
                        paint_line(window, &dash, with_alpha(DELETED_RGB, 0xe6), 2.5);
                    }
                }
                EditStatus::Created | EditStatus::Modified => {
                    if closed {
                        paint_polygon(window, &pts, with_alpha(rgb, 0x40), None);
                    }
                    paint_line(window, &pts, with_alpha(WHITE, 0xd0), 6.0);
                    if f.s == EditStatus::Created {
                        paint_line(window, &pts, with_alpha(rgb, 0xff), 3.5);
                    } else {
                        for dash in dashes(&pts, 9.0, 5.0) {
                            paint_line(window, &dash, with_alpha(rgb, 0xff), 3.5);
                        }
                    }
                    // Vertices, small.
                    for (x, y) in pts
                        .iter()
                        .take(if closed { pts.len() - 1 } else { pts.len() })
                    {
                        paint_polygon(
                            window,
                            &circle_outline(*x, *y, 2.5),
                            with_alpha(WHITE, 0xff),
                            None,
                        );
                        paint_polygon(
                            window,
                            &circle_outline(*x, *y, 1.6),
                            with_alpha(rgb, 0xff),
                            None,
                        );
                    }
                }
            }
        }
        Some(Geometry::Point { coordinates }) => {
            let (pts, near) = project(frame, std::slice::from_ref(coordinates));
            if !near {
                return;
            }
            let (x, y) = pts[0];
            let fill = if f.s == EditStatus::Deleted {
                DELETED_RGB
            } else {
                rgb
            };
            paint_polygon(
                window,
                &circle_outline(x, y, 7.0),
                with_alpha(WHITE, 0xf0),
                None,
            );
            paint_polygon(
                window,
                &circle_outline(x, y, 5.0),
                with_alpha(fill, 0xff),
                None,
            );
            if f.s == EditStatus::Deleted {
                paint_line(
                    window,
                    &[(x - 3.0, y - 3.0), (x + 3.0, y + 3.0)],
                    with_alpha(WHITE, 0xff),
                    1.5,
                );
                paint_line(
                    window,
                    &[(x - 3.0, y + 3.0), (x + 3.0, y - 3.0)],
                    with_alpha(WHITE, 0xff),
                    1.5,
                );
            }
        }
        _ => {}
    }
}

fn paint_drawing(window: &mut Window, frame: &PaintFrame<'_>, d: &Drawing) {
    let rgb = parse_hex_color(&d.color).unwrap_or(0x333333);
    let (pts, near) = project(frame, &d.coords);
    if !near || pts.is_empty() {
        return;
    }
    let width = d.width.clamp(1.0, 20.0);
    match d.kind {
        DrawingKind::Stroke => {
            paint_line(window, &pts, with_alpha(WHITE, 0x90), width + 2.5);
            paint_line(window, &pts, with_alpha(rgb, 0xff), width);
        }
        DrawingKind::Arrow if pts.len() >= 2 => {
            let (a, b) = (pts[0], pts[pts.len() - 1]);
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let len = (dx * dx + dy * dy).sqrt().max(0.001);
            let (ux, uy) = (dx / len, dy / len);
            let head = (width * 4.0).max(12.0);
            let base = (b.0 - ux * head, b.1 - uy * head);
            let wing = head * 0.55;
            let tri = [
                b,
                (base.0 - uy * wing, base.1 + ux * wing),
                (base.0 + uy * wing, base.1 - ux * wing),
            ];
            paint_line(window, &[a, base], with_alpha(WHITE, 0x90), width + 2.5);
            paint_line(window, &[a, base], with_alpha(rgb, 0xff), width);
            paint_polygon(window, &tri, with_alpha(WHITE, 0x90), Some(2.0));
            paint_polygon(window, &tri, with_alpha(rgb, 0xff), None);
        }
        DrawingKind::Pin => {
            // A map pin: a round head over a point whose tip is the spot.
            let (x, y) = pts[0];
            let outline = pin_outline(x, y, PIN_HEAD + 1.5);
            paint_polygon(window, &outline, with_alpha(WHITE, 0xf0), None);
            paint_polygon(
                window,
                &pin_outline(x, y - 1.5, PIN_HEAD),
                with_alpha(rgb, 0xff),
                None,
            );
            let head_y = y - PIN_RISE;
            paint_polygon(
                window,
                &circle_outline(x, head_y, PIN_HEAD * 0.4),
                with_alpha(WHITE, 0xff),
                None,
            );
            if let Some(label) = d.label.as_deref().filter(|l| !l.is_empty()) {
                paint_tag(
                    window,
                    &truncate(label, 40),
                    (x + PIN_HEAD + 4.0, head_y - 8.0),
                    rgb,
                    12.0,
                );
            }
        }
        _ => {}
    }
}

/// Something of a session's that can be taken off the map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SketchHit {
    Drawing(String),
    Photo(String),
}

/// The sketch, pin or photo at `(mx, my)` (map-local pixels) that `may`
/// remove (given who made it), the topmost first: photos, then pins, then
/// strokes and arrows.
pub fn sketch_at(
    st: &LiveState,
    viewport: &Viewport,
    (mx, my): (f32, f32),
    may: impl Fn(&str) -> bool,
) -> Option<SketchHit> {
    let screen = |c: &LonLat| {
        let p = viewport.geo_to_screen(crate::coordinates::LatLon::new(c[1], c[0]));
        (p.x.as_f32(), p.y.as_f32())
    };
    let slop = 3.0;
    for p in st.photos.iter().rev().filter(|p| may(&p.from)) {
        let (x, y) = screen(&p.at);
        let (left, top, side) = photo_frame(x, y);
        if mx >= left - slop
            && mx <= left + side + slop
            && my >= top - slop
            && my <= top + side + slop
        {
            return Some(SketchHit::Photo(p.id.clone()));
        }
    }
    let mine = || st.drawings.iter().rev().filter(|d| may(&d.from));
    for d in mine().filter(|d| d.kind == DrawingKind::Pin) {
        let Some((x, y)) = d.coords.first().map(screen) else {
            continue;
        };
        let reach = PIN_HEAD + slop;
        if (mx - x).abs() <= reach && my <= y + slop && my >= y - PIN_RISE - reach {
            return Some(SketchHit::Drawing(d.id.clone()));
        }
    }
    for d in mine().filter(|d| matches!(d.kind, DrawingKind::Stroke | DrawingKind::Arrow)) {
        let pts: Vec<(f32, f32)> = d.coords.iter().map(screen).collect();
        let reach = (d.width.clamp(1.0, 20.0) / 2.0 + 4.0).max(6.0);
        let near = pts
            .windows(2)
            .any(|s| distance_to_segment((mx, my), s[0], s[1]) <= reach);
        if near {
            return Some(SketchHit::Drawing(d.id.clone()));
        }
    }
    None
}

/// How far `p` is from the segment `a`–`b`.
fn distance_to_segment(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    let t = if len2 == 0.0 {
        0.0
    } else {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0)
    };
    let (cx, cy) = (a.0 + t * dx, a.1 + t * dy);
    ((p.0 - cx).powi(2) + (p.1 - cy).powi(2)).sqrt()
}

/// A sketched pin's head radius, and how far its centre sits above the tip.
const PIN_HEAD: f32 = 8.0;
const PIN_RISE: f32 = 20.0;

/// The outline of a map pin whose tip is at `(x, y)` and whose round head
/// has radius `r`: the head's arc, then down to the tip.
fn pin_outline(x: f32, y: f32, r: f32) -> Vec<(f32, f32)> {
    let cy = y - PIN_RISE;
    // The tangents from the tip meet the head this far round from straight
    // down on each side.
    let half = (r / PIN_RISE).clamp(-1.0, 1.0).acos();
    let start = std::f32::consts::FRAC_PI_2 + half;
    let sweep = std::f32::consts::TAU - 2.0 * half;
    let steps = 20;
    let mut pts: Vec<(f32, f32)> = (0..=steps)
        .map(|i| {
            let a = start + sweep * i as f32 / steps as f32;
            (x + r * a.cos(), cy + r * a.sin())
        })
        .collect();
    pts.push((x, y));
    pts
}

/// `s`, cut to `n` characters with an ellipsis.
fn truncate(s: &str, n: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n - 1).collect::<String>())
    }
}

/// A photo pin's frame, in map-local pixels, for a pin whose tip is at
/// `(x, y)`: `(left, top, size)`. The frame sits above a short stem.
pub(crate) fn photo_frame(x: f32, y: f32) -> (f32, f32, f32) {
    const SIZE: f32 = 44.0;
    const STEM: f32 = 8.0;
    (x - SIZE / 2.0, y - STEM - SIZE, SIZE)
}

/// A posted photo: its thumbnail (or a camera, while it loads) in a frame
/// of its poster's colour, on a stem down to the spot.
fn paint_photo(
    window: &mut Window,
    frame: &PaintFrame<'_>,
    at: LonLat,
    thumb: Option<&Arc<gpui::RenderImage>>,
    rgb: u32,
) {
    let (lx, ly) = frame.local_geo(at[1], at[0]);
    let (w, h) = frame.view_size();
    if lx < -60.0 || ly < -10.0 || lx > w + 60.0 || ly > h + 70.0 {
        return;
    }
    let (x, y) = frame.to_window((lx, ly));
    let (left, top, side) = photo_frame(x, y);
    paint_line(
        window,
        &[(x, top + side), (x, y)],
        with_alpha(rgb, 0xff),
        3.0,
    );
    let outer = Bounds {
        origin: point(px(left - 3.0), px(top - 3.0)),
        size: size(px(side + 6.0), px(side + 6.0)),
    };
    window.paint_quad(gpui::fill(outer, hsla(rgb, 0xff)).corner_radii(px(9.0)));
    let inner = Bounds {
        origin: point(px(left), px(top)),
        size: size(px(side), px(side)),
    };
    window.paint_quad(gpui::fill(inner, hsla(WHITE, 0xff)).corner_radii(px(6.0)));
    match thumb {
        Some(image) => {
            // Fit the whole picture in the frame.
            let s = image.size(0);
            let (iw, ih) = (s.width.0 as f32, s.height.0 as f32);
            let k = side / iw.max(ih).max(1.0);
            let (dw, dh) = (iw * k, ih * k);
            let b = Bounds {
                origin: point(px(left + (side - dw) / 2.0), px(top + (side - dh) / 2.0)),
                size: size(px(dw), px(dh)),
            };
            let _ = window.paint_image(b, gpui::Corners::all(px(6.0)), image.clone(), 0, false);
        }
        None => {
            // A camera.
            let (cx, cy) = (left + side / 2.0, top + side / 2.0 + 2.0);
            let body = Bounds {
                origin: point(px(cx - 12.0), px(cy - 8.0)),
                size: size(px(24.0), px(16.0)),
            };
            window.paint_quad(gpui::fill(body, hsla(rgb, 0xff)).corner_radii(px(3.0)));
            let bump = Bounds {
                origin: point(px(cx - 5.0), px(cy - 11.0)),
                size: size(px(10.0), px(4.0)),
            };
            window.paint_quad(gpui::fill(bump, hsla(rgb, 0xff)).corner_radii(px(1.5)));
            paint_polygon(
                window,
                &circle_outline(cx, cy, 5.0),
                with_alpha(WHITE, 0xff),
                None,
            );
            paint_polygon(
                window,
                &circle_outline(cx, cy, 3.0),
                with_alpha(rgb, 0xff),
                None,
            );
        }
    }
}

/// A peer's shared location: a translucent ring as wide as its accuracy,
/// then a white-ringed dot in their colour with their name.
fn paint_location(
    window: &mut Window,
    frame: &PaintFrame<'_>,
    loc: &Location,
    name: &str,
    rgb: u32,
) {
    let (pts, near) = project(frame, &[loc.at]);
    if !near {
        return;
    }
    let (x, y) = pts[0];
    if let Some(acc) = loc.acc.filter(|a| *a > 3.0) {
        // Metres to pixels: how far a point `acc` metres north lands.
        let north = [loc.at[0], (loc.at[1] + acc / 111_320.0).min(89.9)];
        let (edge, _) = project(frame, &[north]);
        let r = (y - edge[0].1).abs();
        if r > 9.0 {
            let mut ring = circle_outline(x, y, r.min(4000.0));
            paint_polygon(window, &ring, with_alpha(rgb, 0x1c), None);
            ring.push(ring[0]);
            paint_line(window, &ring, with_alpha(rgb, 0x70), 1.0);
        }
    }
    paint_polygon(
        window,
        &circle_outline(x, y, 9.0),
        with_alpha(WHITE, 0xff),
        None,
    );
    paint_polygon(
        window,
        &circle_outline(x, y, 6.5),
        with_alpha(rgb, 0xff),
        None,
    );
    paint_tag(window, name, (x + 12.0, y - 10.0), rgb, 12.0);
}

impl MapLayer for LiveLayer {
    fn name(&self) -> &str {
        &self.name
    }

    fn id(&self) -> LayerId {
        self.id
    }

    fn kind(&self) -> LayerKind {
        LayerKind::Live
    }

    fn is_visible(&self) -> bool {
        self.visible
    }

    fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
    }

    fn hit_test_point(&self, viewport: &Viewport, point: gpui::Point<Pixels>) -> Option<LayerHit> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let (mx, my) = (point.x.as_f32(), point.y.as_f32());
        // Newest is drawn on top, so test it first.
        st.photos.iter().rev().find_map(|p| {
            let s = viewport.geo_to_screen(crate::coordinates::LatLon::new(p.at[1], p.at[0]));
            let (left, top, side) = photo_frame(s.x.as_f32(), s.y.as_f32());
            let slop = 3.0;
            let inside = mx >= left - slop
                && mx <= left + side + slop
                && my >= top - slop
                && my <= top + side + slop;
            inside.then(|| LayerHit::LivePhoto(p.id.clone()))
        })
    }

    fn render_elements(
        &self,
        _viewport: &Viewport,
        _window: &mut Window,
        _cx: &mut gpui::App,
    ) -> Vec<AnyElement> {
        vec![]
    }

    fn render_canvas(&self, viewport: &Viewport, bounds: Bounds<Pixels>, window: &mut Window) {
        let frame = PaintFrame::new(viewport, bounds);
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let me = st.me.clone().unwrap_or_default();
        let color_of = |peer: &str| st.peer(peer).map(|p| p.rgb()).unwrap_or(0x888888);

        // Others' edits, in join order so colours stack the same each frame.
        for peer in &st.peers {
            if peer.id == me {
                continue;
            }
            let Some(set) = st.edits.get(&peer.id) else {
                continue;
            };
            let rgb = peer.rgb();
            let mut fs: Vec<&EditFeature> = set.values().collect();
            // Areas and deletions under lines, points on top.
            fs.sort_by_key(|f| match (&f.s, &f.g) {
                (EditStatus::Deleted, _) => 0,
                (_, Some(Geometry::LineString { .. })) => 1,
                _ => 2,
            });
            for f in fs {
                paint_feature(window, &frame, f, rgb);
            }
        }

        for d in st.drawings.iter().chain(st.draft.as_ref()) {
            paint_drawing(window, &frame, d);
        }

        // Shared device locations: an accuracy ring and a dot.
        for peer in &st.peers {
            if peer.id == me || !peer.online {
                continue;
            }
            if let Some(loc) = st.locations.get(&peer.id) {
                paint_location(window, &frame, loc, &peer.name, peer.rgb());
            }
        }

        // Photos from the field, oldest under newest.
        for p in &st.photos {
            paint_photo(
                window,
                &frame,
                p.at,
                st.thumbs.get(&p.id),
                color_of(&p.from),
            );
        }

        // Pointers last, on top of everything.
        for peer in &st.peers {
            if peer.id == me || !peer.online {
                continue;
            }
            let Some(c) = st.cursors.get(&peer.id) else {
                continue;
            };
            let (pts, near) = project(&frame, &[c.at]);
            if !near {
                continue;
            }
            let idle = c.seen.elapsed() > CURSOR_IDLE;
            let a = if idle { 0x80 } else { 0xff };
            let (x, y) = pts[0];
            let outline = pointer_outline(x, y);
            paint_polygon(window, &outline, with_alpha(WHITE, a), Some(3.0));
            paint_polygon(window, &outline, with_alpha(peer.rgb(), a), None);
            let label = if peer.editor {
                peer.name.clone()
            } else {
                format!("{} (watching)", peer.name)
            };
            paint_tag(window, &label, (x + 12.0, y + 16.0), peer.rgb(), 12.0);
        }
    }

    fn stats(&self) -> Vec<(String, String)> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        vec![(
            "people".to_string(),
            st.peers.iter().filter(|p| p.online).count().to_string(),
        )]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dashes_split_a_line_into_pieces_of_the_right_length() {
        let d = dashes(&[(0.0, 0.0), (30.0, 0.0)], 6.0, 4.0);
        // 0-6, 10-16, 20-26 and nothing after 30.
        assert_eq!(d.len(), 3);
        assert_eq!(d[0], vec![(0.0, 0.0), (6.0, 0.0)]);
        assert_eq!(d[1], vec![(10.0, 0.0), (16.0, 0.0)]);
        assert_eq!(d[2], vec![(20.0, 0.0), (26.0, 0.0)]);
    }

    #[test]
    fn dashes_turn_corners() {
        let d = dashes(&[(0.0, 0.0), (4.0, 0.0), (4.0, 4.0)], 6.0, 2.0);
        assert_eq!(d[0], vec![(0.0, 0.0), (4.0, 0.0), (4.0, 2.0)]);
    }

    #[test]
    fn the_layer_is_not_osm_data() {
        let st = Arc::new(Mutex::new(LiveState::new("x".into(), String::new())));
        let layer = LiveLayer::new(LayerId(3), "Live".into(), st);
        assert!(layer.as_editable().is_none());
        assert!(layer.as_osm().is_none());
        assert_eq!(layer.kind(), LayerKind::Live);
    }

    #[test]
    fn a_click_on_a_photo_pins_frame_hits_it_and_one_beside_it_does_not() {
        use crate::coordinates::LatLon;
        let st = Arc::new(Mutex::new(LiveState::new("x".into(), String::new())));
        st.lock().unwrap().apply(
            serde_json::from_str(
                r#"{"t":"photo.add","photo":{"id":"ph0000000000000a","from":"p1","ts":1,"at":[20.0,10.0],"caption":null,"w":4,"h":3}}"#,
            )
            .unwrap(),
        );
        let layer = LiveLayer::new(LayerId(3), "Live".into(), st);
        let vp = Viewport::new(LatLon::new(10.0, 20.0), 15.0, size(px(800.0), px(600.0)));
        let tip = vp.geo_to_screen(LatLon::new(10.0, 20.0));
        let (left, top, side) = photo_frame(tip.x.as_f32(), tip.y.as_f32());
        let at = |x: f32, y: f32| layer.hit_test_point(&vp, point(px(x), px(y)));
        assert_eq!(
            at(left + side / 2.0, top + side / 2.0),
            Some(LayerHit::LivePhoto("ph0000000000000a".into()))
        );
        assert_eq!(at(left + side + 20.0, top + side / 2.0), None);
        assert_eq!(at(tip.x.as_f32(), tip.y.as_f32() + 30.0), None);
    }

    #[test]
    fn truncation() {
        assert_eq!(truncate("hello", 10), "hello");
        assert_eq!(truncate("hello world", 6), "hello…");
    }
}
