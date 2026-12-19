//! The Live session layer: what the other people in a live session are
//! doing, drawn over the map — their unuploaded edits in each person's
//! colour, sketches, pinned chat and pointers with name tags.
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
use crate::layers::{LayerId, LayerKind, MapLayer};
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
/// Pinned chat messages shown on the map at most.
const MAX_PINS: usize = 30;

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
            let (x, y) = pts[0];
            paint_polygon(
                window,
                &circle_outline(x, y, 8.0),
                with_alpha(WHITE, 0xf0),
                None,
            );
            paint_polygon(
                window,
                &circle_outline(x, y, 6.0),
                with_alpha(rgb, 0xff),
                None,
            );
            if let Some(label) = d.label.as_deref().filter(|l| !l.is_empty()) {
                paint_tag(
                    window,
                    &truncate(label, 40),
                    (x + 10.0, y - 10.0),
                    rgb,
                    12.0,
                );
            }
        }
        _ => {}
    }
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

/// A speech bubble whose tail points at `(x, y)`.
fn paint_bubble(window: &mut Window, (x, y): (f32, f32), who: &str, text: &str, rgb: u32) {
    let name = shape(window, who, 11.0);
    let body = shape(window, text, 12.5);
    let pad = 7.0;
    let line_h = 16.0;
    let w = name.width.as_f32().max(body.width.as_f32()) + 2.0 * pad;
    let h = 2.0 * line_h + 2.0 * pad - 4.0;
    let (bx, by) = (x - 14.0, y - 10.0 - h);
    let tail = [(x - 6.0, by + h - 1.0), (x + 6.0, by + h - 1.0), (x, y)];
    let b = Bounds {
        origin: point(px(bx), px(by)),
        size: size(px(w), px(h)),
    };
    let border = Bounds {
        origin: point(px(bx - 2.0), px(by - 2.0)),
        size: size(px(w + 4.0), px(h + 4.0)),
    };
    window.paint_quad(gpui::fill(border, hsla(rgb, 0xff)).corner_radii(px(10.0)));
    paint_polygon(window, &tail, with_alpha(rgb, 0xff), Some(4.0));
    paint_polygon(window, &tail, with_alpha(WHITE, 0xff), None);
    window.paint_quad(gpui::fill(b, hsla(WHITE, 0xff)).corner_radii(px(8.0)));
    paint_glyphs(
        window,
        &name,
        point(px(bx + pad), px(by + pad - 2.0) + name.ascent),
        hsla(rgb, 0xff),
    );
    paint_glyphs(
        window,
        &body,
        point(px(bx + pad), px(by + pad - 2.0 + line_h) + body.ascent),
        hsla(0x1f2328, 0xff),
    );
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

        // Pinned chat: the latest few that have not aged off the map.
        let pinned = st.chat_on_map(st.server_now_ms());
        for m in pinned.iter().rev().take(MAX_PINS).rev() {
            let at = m.at.unwrap();
            let (pts, near) = project(&frame, &[at]);
            if !near {
                continue;
            }
            let who = st.peer(&m.from).map(|p| p.name.clone()).unwrap_or_default();
            paint_bubble(
                window,
                pts[0],
                &who,
                &truncate(&m.text, 48),
                color_of(&m.from),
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
        let st = Arc::new(Mutex::new(LiveState::new(
            "x".into(),
            String::new(),
            String::new(),
        )));
        let layer = LiveLayer::new(LayerId(3), "Live".into(), st);
        assert!(layer.as_editable().is_none());
        assert!(layer.as_osm().is_none());
        assert_eq!(layer.kind(), LayerKind::Live);
    }

    #[test]
    fn truncation() {
        assert_eq!(truncate("hello", 10), "hello");
        assert_eq!(truncate("hello world", 6), "hello…");
    }
}
