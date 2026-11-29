//! A small software triangle rasteriser: depth-buffered, Lambert-shaded,
//! with optional supersampling in place of MSAA.

use glam::{Mat4, Vec3, Vec4};

use crate::mesh::Mesh;

pub struct Frame {
    pub width: usize,
    pub height: usize,
    /// RGBA8, row-major, top row first.
    pub rgba: Vec<u8>,
    depth: Vec<f32>,
}

impl Frame {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            rgba: vec![0; width * height * 4],
            depth: vec![1.0; width * height],
        }
    }

    pub fn clear(&mut self, color: [u8; 4]) {
        for px in self.rgba.chunks_exact_mut(4) {
            px.copy_from_slice(&color);
        }
        self.depth.fill(1.0);
    }

    /// Average `factor`x`factor` blocks into `out`.
    pub fn downsample(&self, factor: usize, out: &mut Frame) {
        let n = (factor * factor) as u32;
        for y in 0..out.height {
            for x in 0..out.width {
                let mut acc = [0u32; 4];
                for sy in 0..factor {
                    for sx in 0..factor {
                        let i = ((y * factor + sy) * self.width + x * factor + sx) * 4;
                        for c in 0..4 {
                            acc[c] += self.rgba[i + c] as u32;
                        }
                    }
                }
                let o = (y * out.width + x) * 4;
                for c in 0..4 {
                    out.rgba[o + c] = (acc[c] / n) as u8;
                }
            }
        }
    }
}

const LIGHT: Vec3 = Vec3::new(0.35, -0.45, 0.82);

/// Draw `mesh` into `frame` through `view_proj`.
pub fn draw(frame: &mut Frame, mesh: &Mesh, view_proj: Mat4) {
    let (w, h) = (frame.width as f32, frame.height as f32);
    let light = LIGHT.normalize();
    // Clip-space vertices, shaded colour per vertex.
    let clip: Vec<Vec4> = mesh
        .vertices
        .iter()
        .map(|v| view_proj * Vec4::new(v.pos[0], v.pos[1], v.pos[2], 1.0))
        .collect();
    let shade: Vec<[f32; 3]> = mesh
        .vertices
        .iter()
        .map(|v| {
            let n = Vec3::from(v.normal);
            let l = 0.45 + 0.55 * n.dot(light).max(0.0);
            [v.color[0] * l, v.color[1] * l, v.color[2] * l]
        })
        .collect();

    for tri in mesh.indices.chunks_exact(3) {
        let (i0, i1, i2) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
        let (c0, c1, c2) = (clip[i0], clip[i1], clip[i2]);
        // Whole-triangle near rejection (the camera frames the scene from
        // outside it, so partial clipping is rare; fine for a timing spike).
        if c0.w <= 0.01 || c1.w <= 0.01 || c2.w <= 0.01 {
            continue;
        }
        let p = |c: Vec4| {
            let inv = 1.0 / c.w;
            (
                (c.x * inv * 0.5 + 0.5) * w,
                (1.0 - (c.y * inv * 0.5 + 0.5)) * h,
                c.z * inv,
            )
        };
        let (a, b, c) = (p(c0), p(c1), p(c2));
        let area = (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0);
        if area.abs() < 1e-6 {
            continue;
        }
        let min_x = a.0.min(b.0).min(c.0).floor().max(0.0) as usize;
        let max_x = (a.0.max(b.0).max(c.0).ceil().min(w - 1.0)).max(0.0) as usize;
        let min_y = a.1.min(b.1).min(c.1).floor().max(0.0) as usize;
        let max_y = (a.1.max(b.1).max(c.1).ceil().min(h - 1.0)).max(0.0) as usize;
        if a.0.max(b.0).max(c.0) < 0.0 || a.1.max(b.1).max(c.1) < 0.0 {
            continue;
        }
        // Barycentric weights are affine in screen space: w_i = a_i*x + b_i*y + c_i.
        let inv_area = 1.0 / area;
        let edge = |p: (f32, f32, f32), q: (f32, f32, f32)| {
            // Weight of the vertex opposite edge p->q.
            let a = (p.1 - q.1) * inv_area;
            let b = (q.0 - p.0) * inv_area;
            let c = (p.0 * q.1 - p.1 * q.0) * inv_area;
            (a, b, c)
        };
        let e0 = edge(b, c);
        let e1 = edge(c, a);
        let e2 = edge(a, b);
        let (s0, s1, s2) = (shade[i0], shade[i1], shade[i2]);
        // Per-pixel gradients of depth and colour along x.
        let dzdx = e0.0 * a.2 + e1.0 * b.2 + e2.0 * c.2;
        let dcdx = [
            e0.0 * s0[0] + e1.0 * s1[0] + e2.0 * s2[0],
            e0.0 * s0[1] + e1.0 * s1[1] + e2.0 * s2[1],
            e0.0 * s0[2] + e1.0 * s1[2] + e2.0 * s2[2],
        ];
        for y in min_y..=max_y {
            let py = y as f32 + 0.5;
            // Range of px where all three weights are >= 0.
            let mut lo = min_x as f32 + 0.5;
            let mut hi = max_x as f32 + 0.5;
            let mut empty = false;
            for e in [e0, e1, e2] {
                let rest = e.1 * py + e.2;
                if e.0 > 1e-9 {
                    lo = lo.max(-rest / e.0);
                } else if e.0 < -1e-9 {
                    hi = hi.min(-rest / e.0);
                } else if rest < 0.0 {
                    empty = true;
                }
            }
            if empty || lo > hi {
                continue;
            }
            let x0 = (lo - 0.5).ceil().max(min_x as f32) as usize;
            let x1 = ((hi - 0.5).floor().min(max_x as f32)) as isize;
            if (x0 as isize) > x1 {
                continue;
            }
            let px0 = x0 as f32 + 0.5;
            let w0 = e0.0 * px0 + e0.1 * py + e0.2;
            let w1 = e1.0 * px0 + e1.1 * py + e1.2;
            let w2 = 1.0 - w0 - w1;
            let mut z = w0 * a.2 + w1 * b.2 + w2 * c.2;
            let mut col = [
                w0 * s0[0] + w1 * s1[0] + w2 * s2[0],
                w0 * s0[1] + w1 * s1[1] + w2 * s2[1],
                w0 * s0[2] + w1 * s1[2] + w2 * s2[2],
            ];
            let row = y * frame.width;
            for x in x0..=(x1 as usize) {
                let di = row + x;
                if z < frame.depth[di] {
                    frame.depth[di] = z;
                    let o = di * 4;
                    frame.rgba[o] = (col[0].clamp(0.0, 1.0) * 255.0) as u8;
                    frame.rgba[o + 1] = (col[1].clamp(0.0, 1.0) * 255.0) as u8;
                    frame.rgba[o + 2] = (col[2].clamp(0.0, 1.0) * 255.0) as u8;
                    frame.rgba[o + 3] = 255;
                }
                z += dzdx;
                col[0] += dcdx[0];
                col[1] += dcdx[1];
                col[2] += dcdx[2];
            }
        }
    }
}

/// Draw `mesh`'s edge lines (pairs of vertices) into `frame`, depth-tested
/// against what is already there with a small bias so they sit on faces.
pub fn draw_lines(frame: &mut Frame, mesh: &Mesh, view_proj: Mat4) {
    let (w, h) = (frame.width as f32, frame.height as f32);
    for pair in mesh.lines.chunks_exact(2) {
        let to_clip =
            |v: &crate::mesh::LineVertex| view_proj * Vec4::new(v.pos[0], v.pos[1], v.pos[2], 1.0);
        let (c0, c1) = (to_clip(&pair[0]), to_clip(&pair[1]));
        if c0.w <= 0.01 || c1.w <= 0.01 {
            continue;
        }
        let p = |c: Vec4| {
            let inv = 1.0 / c.w;
            (
                (c.x * inv * 0.5 + 0.5) * w,
                (1.0 - (c.y * inv * 0.5 + 0.5)) * h,
                c.z * inv,
            )
        };
        let (a, b) = (p(c0), p(c1));
        let steps = (b.0 - a.0).abs().max((b.1 - a.1).abs()).ceil().min(4096.0);
        if steps < 1.0 {
            continue;
        }
        let col = pair[0].color;
        let rgb = [
            (col[0].clamp(0.0, 1.0) * 255.0) as u8,
            (col[1].clamp(0.0, 1.0) * 255.0) as u8,
            (col[2].clamp(0.0, 1.0) * 255.0) as u8,
        ];
        let n = steps as usize;
        for i in 0..=n {
            let t = i as f32 / steps;
            let (x, y, z) = (
                a.0 + (b.0 - a.0) * t,
                a.1 + (b.1 - a.1) * t,
                a.2 + (b.2 - a.2) * t,
            );
            if x < 0.0 || y < 0.0 || x >= w || y >= h {
                continue;
            }
            let di = y as usize * frame.width + x as usize;
            if z <= frame.depth[di] + 2e-5 {
                let o = di * 4;
                frame.rgba[o..o + 3].copy_from_slice(&rgb);
                frame.rgba[o + 3] = 255;
            }
        }
    }
}
