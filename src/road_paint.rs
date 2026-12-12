//! Painting roads in the side-panel diagrams (the Junction and Lanes
//! sections): asphalt, lane markings and `turn:lanes` arrow glyphs, in
//! canvas pixels relative to an origin.

use crate::lanes::Arrow;
use gpui::{point, px, rgb, PathBuilder, Pixels, Point, Window};

pub const ASPHALT: u32 = 0x5B6168;
/// A road whose lane count isn't known.
pub const ASPHALT_UNKNOWN: u32 = 0x8A9097;
pub const LANE_LINE: u32 = 0xF4F4F4;
pub const CENTRE_LINE: u32 = 0xF2C200;
pub const ARROW: u32 = 0xFFFFFF;

/// 2-D vector helpers in canvas pixels (y down).
#[derive(Clone, Copy, Debug)]
pub struct V(pub f32, pub f32);

#[allow(clippy::should_implement_trait)]
impl V {
    pub fn add(self, o: V) -> V {
        V(self.0 + o.0, self.1 + o.1)
    }
    pub fn sub(self, o: V) -> V {
        V(self.0 - o.0, self.1 - o.1)
    }
    pub fn mul(self, k: f32) -> V {
        V(self.0 * k, self.1 * k)
    }
    /// Rotate clockwise on screen by `deg`.
    pub fn rot(self, deg: f32) -> V {
        let (s, c) = deg.to_radians().sin_cos();
        V(self.0 * c - self.1 * s, self.0 * s + self.1 * c)
    }
    pub fn pt(self, origin: Point<Pixels>) -> Point<Pixels> {
        point(origin.x + px(self.0), origin.y + px(self.1))
    }
}

pub fn fill(window: &mut Window, o: Point<Pixels>, pts: &[V], colour: u32) {
    fill_alpha(window, o, pts, colour, 1.0);
}

/// [`fill`] at `alpha` opacity.
pub fn fill_alpha(window: &mut Window, o: Point<Pixels>, pts: &[V], colour: u32, alpha: f32) {
    let mut b = PathBuilder::fill();
    for (i, p) in pts.iter().enumerate() {
        if i == 0 {
            b.move_to(p.pt(o));
        } else {
            b.line_to(p.pt(o));
        }
    }
    b.close();
    if let Ok(path) = b.build() {
        let mut c: gpui::Hsla = rgb(colour).into();
        c.a = alpha.clamp(0.0, 1.0);
        window.paint_path(path, c);
    }
}

pub fn stroke(window: &mut Window, o: Point<Pixels>, pts: &[V], width: f32, colour: u32) {
    if pts.len() < 2 {
        return;
    }
    let mut b = PathBuilder::stroke(px(width));
    b.move_to(pts[0].pt(o));
    for p in &pts[1..] {
        b.line_to(p.pt(o));
    }
    if let Ok(path) = b.build() {
        window.paint_path(path, rgb(colour));
    }
}

/// A dashed lane divider from `a` to `b`.
pub fn lane_divider(window: &mut Window, o: Point<Pixels>, a: V, b: V) {
    let (dash, gap) = (6.0, 5.0);
    let d = b.sub(a);
    let total = d.0.hypot(d.1);
    if total <= 0.0 {
        return;
    }
    let dir = d.mul(1.0 / total);
    let mut t = 0.0;
    let mut builder = PathBuilder::stroke(px(1.2));
    while t < total {
        let e = (t + dash).min(total);
        builder.move_to(a.add(dir.mul(t)).pt(o));
        builder.line_to(a.add(dir.mul(e)).pt(o));
        t = e + gap;
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, rgb(LANE_LINE));
    }
}

pub fn arrow_head(window: &mut Window, o: Point<Pixels>, tip: V, dir: V, size: f32, colour: u32) {
    arrow_head_on(
        &mut WindowCanvas {
            window,
            o,
            asphalt_alpha: 1.0,
        },
        tip,
        dir,
        size,
        colour,
    );
}

fn arrow_head_on(c: &mut dyn Canvas, tip: V, dir: V, size: f32, colour: u32) {
    let back = tip.sub(dir.mul(size));
    let side = V(-dir.1, dir.0).mul(size * 0.6);
    c.fill(&[tip, back.add(side), back.sub(side)], colour);
}

/// A `turn:lanes` glyph: a shaft along `h` from `base`, branching per arrow.
pub fn lane_glyph(
    window: &mut Window,
    o: Point<Pixels>,
    base: V,
    h: V,
    len: f32,
    arrows: &[Arrow],
) {
    lane_glyph_on(
        &mut WindowCanvas {
            window,
            o,
            asphalt_alpha: 1.0,
        },
        base,
        h,
        len,
        arrows,
    );
}

/// [`lane_glyph`] on any [`Canvas`].
pub fn lane_glyph_on(c: &mut dyn Canvas, base: V, h: V, len: f32, arrows: &[Arrow]) {
    lane_glyph_sized_on(c, base, h, len, (len / 9.0).max(1.4), arrows);
}

/// [`lane_glyph_on`] with stems `w` px wide.
pub fn lane_glyph_sized_on(c: &mut dyn Canvas, base: V, h: V, len: f32, w: f32, arrows: &[Arrow]) {
    let head = len * 0.3;
    if arrows.is_empty() {
        // `none`: a short bar.
        c.stroke(&[base, base.add(h.mul(len * 0.5))], w, ARROW);
        return;
    }
    let fork = base.add(h.mul(len * 0.55));
    c.stroke(&[base, fork], w, ARROW);
    for &a in arrows {
        match a {
            Arrow::Through => {
                let tip = base.add(h.mul(len));
                c.stroke(&[fork, tip.sub(h.mul(head * 0.6))], w, ARROW);
                arrow_head_on(c, tip, h, head, ARROW);
            }
            Arrow::Reverse => {
                let side = h.rot(-90.0);
                let top = fork.add(h.mul(len * 0.2));
                let over = top.add(side.mul(len * 0.35));
                let tip = over.sub(h.mul(len * 0.35));
                c.stroke(&[fork, top, over, tip.add(h.mul(head * 0.6))], w, ARROW);
                arrow_head_on(c, tip, h.mul(-1.0), head, ARROW);
            }
            other => {
                let d = h.rot(other.angle());
                let tip = fork.add(d.mul(len * 0.5));
                c.stroke(&[fork, tip.sub(d.mul(head * 0.6))], w, ARROW);
                arrow_head_on(c, tip, d, head, ARROW);
            }
        }
    }
}

/// A bicycle as painted on a cycle lane: seen from the side, standing
/// upright for a rider going along `h` (so its wheels sit side by side across
/// the lane), `w` px across and about `0.65 w` along, centred on `at`.
pub fn bike_glyph_on(c: &mut dyn Canvas, at: V, h: V, w: f32, colour: u32) {
    // Local coordinates in units of `w`: x to the rider's right, y ahead.
    let right = V(-h.1, h.0);
    let p = |x: f32, y: f32| at.add(right.mul(x * w)).add(h.mul(y * w));
    let lw = (w / 14.0).max(0.8);
    let r = 0.2;
    for cx in [-0.28f32, 0.28] {
        let mut ring: Vec<V> = (0..=12)
            .map(|k| {
                let a = k as f32 / 12.0 * std::f32::consts::TAU;
                p(cx + r * a.cos(), -0.12 + r * a.sin())
            })
            .collect();
        ring.push(ring[1]);
        c.stroke(&ring, lw, colour);
    }
    let (rear, crank, seat, head, front) = (
        p(-0.28, -0.12),
        p(-0.02, -0.12),
        p(-0.12, 0.18),
        p(0.18, 0.18),
        p(0.28, -0.12),
    );
    c.stroke(&[rear, crank, seat, rear], lw, colour);
    c.stroke(&[seat, head, crank], lw, colour);
    c.stroke(&[front, head, p(0.14, 0.3)], lw, colour);
    c.stroke(&[p(-0.2, 0.22), p(-0.06, 0.22)], lw, colour);
}

/// Somewhere to draw filled polygons and polylines, in canvas pixels: the
/// window (relative to an origin), or an SVG document for headless checks.
pub trait Canvas {
    fn fill(&mut self, pts: &[V], colour: u32);
    fn stroke(&mut self, pts: &[V], width: f32, colour: u32);
    /// Names what is drawn from here on (`"asphalt"`, `"fillet"`, ...), for
    /// canvases that tell the stages apart when debugging. The window ignores it.
    fn stage(&mut self, _name: &'static str) {}
}

/// The window, with canvas pixels relative to `o`.
pub struct WindowCanvas<'a> {
    pub window: &'a mut Window,
    pub o: Point<Pixels>,
    /// Opacity of the road surface fills (asphalt, parking), 0..=1. Markings
    /// and coloured lanes stay opaque. 1 everywhere but the map.
    pub asphalt_alpha: f32,
}

impl Canvas for WindowCanvas<'_> {
    fn fill(&mut self, pts: &[V], colour: u32) {
        if self.asphalt_alpha < 1.0
            && (colour == ASPHALT || colour == crate::map_lanes::PARKING_TINT)
        {
            fill_alpha(self.window, self.o, pts, colour, self.asphalt_alpha);
        } else {
            fill(self.window, self.o, pts, colour);
        }
    }
    fn stroke(&mut self, pts: &[V], width: f32, colour: u32) {
        stroke(self.window, self.o, pts, width, colour);
    }
}

/// Records what is drawn as SVG elements, in drawing order, for looking at
/// geometry without a window (see `examples/lane_gallery.rs`). Also keeps
/// every point drawn, so tests can check where things went.
#[derive(Default)]
pub struct SvgCanvas {
    pub body: String,
    pub points: Vec<V>,
    /// Fill asphalt in a colour per [`Canvas::stage`], to see which stage
    /// drew which piece.
    pub tint_stages: bool,
    stage: &'static str,
}

/// Debug colours for asphalt by stage (see [`SvgCanvas::tint_stages`]).
pub const STAGE_TINTS: &[(&str, u32)] = &[
    ("asphalt", ASPHALT),
    ("taper", 0x3A78C9),
    ("patch", 0xC9883A),
    ("junction", 0xC94F7A),
    ("island", 0x2F9EA8),
    ("fillet", 0x2E9E6B),
    ("circle", 0x9A4FC0),
];

impl SvgCanvas {
    fn path(pts: &[V], close: bool) -> String {
        let mut d = String::new();
        for (i, p) in pts.iter().enumerate() {
            let cmd = if i == 0 { 'M' } else { 'L' };
            d.push_str(&format!("{cmd}{:.2} {:.2}", p.0, p.1));
        }
        if close {
            d.push('Z');
        }
        d
    }

    /// The document: the drawing over a `background`, `w`×`h` px.
    pub fn document(&self, w: f32, h: f32, background: &str) -> String {
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" \
             viewBox=\"0 0 {w} {h}\"><rect width=\"{w}\" height=\"{h}\" fill=\"{background}\"/>{}</svg>",
            self.body
        )
    }
}

impl Canvas for SvgCanvas {
    fn fill(&mut self, pts: &[V], colour: u32) {
        if pts.len() < 3 {
            return;
        }
        self.points.extend_from_slice(pts);
        let colour = match STAGE_TINTS.iter().find(|s| s.0 == self.stage) {
            Some(&(_, tint)) if self.tint_stages && colour == ASPHALT => tint,
            _ => colour,
        };
        let opacity = if self.tint_stages && self.stage != "asphalt" {
            " fill-opacity=\"0.75\""
        } else {
            ""
        };
        self.body.push_str(&format!(
            "<path data-stage=\"{}\" d=\"{}\" fill=\"#{colour:06X}\"{opacity}/>",
            self.stage,
            Self::path(pts, true)
        ));
    }
    fn stage(&mut self, name: &'static str) {
        self.stage = name;
    }
    fn stroke(&mut self, pts: &[V], width: f32, colour: u32) {
        if pts.len() < 2 {
            return;
        }
        self.points.extend_from_slice(pts);
        self.body.push_str(&format!(
            "<path d=\"{}\" fill=\"none\" stroke=\"#{colour:06X}\" stroke-width=\"{width}\" \
             stroke-linejoin=\"round\"/>",
            Self::path(pts, false)
        ));
    }
}
