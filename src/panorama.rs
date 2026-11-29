//! 360° photos: an equirectangular picture (twice as wide as it is tall)
//! drawn as a look-around view. The view is re-projected on the CPU into a
//! flat picture for the window, so it needs no custom render pass.

use std::f32::consts::{PI, TAU};

use gpui::RenderImage;

/// Narrowest and widest horizontal field of view, in radians.
pub(crate) const MIN_FOV: f32 = 0.35;
pub(crate) const MAX_FOV: f32 = 2.0;
/// The widest the re-projected picture is made; the window scales it up.
const MAX_OUT_WIDTH: u32 = 900;
/// The width while the view is moving, so it keeps up.
const DRAFT_OUT_WIDTH: u32 = 420;

/// A full 360° picture is exactly twice as wide as it is tall.
pub(crate) fn is_equirectangular(width: u32, height: u32) -> bool {
    height >= 64 && width.abs_diff(height * 2) * 100 <= width
}

/// Where the camera looks and how wide it sees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Look {
    /// Heading, radians; 0 is the middle of the picture, positive turns right.
    pub yaw: f32,
    /// Up (positive) or down, radians.
    pub pitch: f32,
    /// Horizontal field of view, radians.
    pub fov: f32,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            yaw: 0.0,
            pitch: 0.0,
            fov: 1.6,
        }
    }
}

impl Look {
    /// Turn by `(dx, dy)` window pixels of a window `width` wide, as if
    /// dragging the scene.
    pub(crate) fn turn_by_pixels(&mut self, dx: f32, dy: f32, width: f32) {
        let per_px = self.fov / width.max(1.0);
        self.yaw = (self.yaw - dx * per_px).rem_euclid(TAU);
        self.pitch = (self.pitch + dy * per_px).clamp(-1.5, 1.5);
    }

    pub(crate) fn zoom_by(&mut self, factor: f32) {
        self.fov = (self.fov / factor).clamp(MIN_FOV, MAX_FOV);
    }
}

/// The size to render a window of `w`×`h` at.
pub(crate) fn out_size(w: f32, h: f32, draft: bool) -> (u32, u32) {
    let cap = if draft {
        DRAFT_OUT_WIDTH
    } else {
        MAX_OUT_WIDTH
    };
    let scale = (cap as f32 / w.max(1.0)).min(1.0);
    (((w * scale) as u32).max(1), ((h * scale) as u32).max(1))
}

/// Draw the equirectangular picture `src` (BGRA, `sw`×`sh`) as seen by
/// `look`, `ow`×`oh` pixels, BGRA.
pub(crate) fn project(src: &[u8], sw: u32, sh: u32, look: Look, ow: u32, oh: u32) -> Vec<u8> {
    let mut out = vec![255u8; (ow * oh * 4) as usize];
    if sw < 2 || sh < 2 || src.len() < (sw * sh * 4) as usize {
        return out;
    }
    // Split the rows between the cores.
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get() as u32);
    let rows_per = oh.div_ceil(threads).max(1);
    std::thread::scope(|s| {
        for (n, chunk) in out.chunks_mut((rows_per * ow * 4) as usize).enumerate() {
            let first = n as u32 * rows_per;
            s.spawn(move || project_rows(src, sw, sh, look, ow, oh, first, chunk));
        }
    });
    out
}

/// The rows of [`project`] from `first` on that fit in `out`.
#[allow(clippy::too_many_arguments)]
fn project_rows(
    src: &[u8],
    sw: u32,
    sh: u32,
    look: Look,
    ow: u32,
    oh: u32,
    first: u32,
    out: &mut [u8],
) {
    let f = (ow as f32 / 2.0) / (look.fov / 2.0).tan();
    let (sp, cp) = look.pitch.sin_cos();
    let (sy, cy) = look.yaw.sin_cos();
    let (swf, shf) = (sw as f32, sh as f32);
    for row in 0..(out.len() as u32 / (ow * 4)) {
        let j = first + row;
        let y = -(j as f32 + 0.5 - oh as f32 / 2.0);
        for i in 0..ow {
            let x = i as f32 + 0.5 - ow as f32 / 2.0;
            // Tilt up by the pitch, then turn by the yaw.
            let y1 = y * cp + f * sp;
            let z1 = f * cp - y * sp;
            let x2 = x * cy + z1 * sy;
            let z2 = z1 * cy - x * sy;
            let lon = x2.atan2(z2);
            let lat = (y1 / (x2 * x2 + y1 * y1 + z2 * z2).sqrt()).asin();
            let u = (lon / TAU + 0.5) * swf - 0.5;
            let v = ((0.5 - lat / PI) * shf - 0.5).clamp(0.0, shf - 1.0);
            let (u0, v0) = (u.floor(), v.floor());
            let (fu, fv) = (u - u0, v - v0);
            let x0 = (u0 as i64).rem_euclid(sw as i64) as u32;
            let x1 = (x0 + 1) % sw;
            let y0 = v0 as u32;
            let y1p = (y0 + 1).min(sh - 1);
            let at = |px: u32, py: u32| ((py * sw + px) * 4) as usize;
            let (a, b, c, d) = (at(x0, y0), at(x1, y0), at(x0, y1p), at(x1, y1p));
            let o = ((row * ow + i) * 4) as usize;
            for ch in 0..3 {
                let top = src[a + ch] as f32 * (1.0 - fu) + src[b + ch] as f32 * fu;
                let bottom = src[c + ch] as f32 * (1.0 - fu) + src[d + ch] as f32 * fu;
                out[o + ch] = (top * (1.0 - fv) + bottom * fv + 0.5) as u8;
            }
        }
    }
}

/// [`project`] as an image gpui can draw.
pub(crate) fn render(src: &RenderImage, look: Look, ow: u32, oh: u32) -> Option<RenderImage> {
    let size = src.size(0);
    let (sw, sh) = (size.width.0 as u32, size.height.0 as u32);
    let bytes = project(src.as_bytes(0)?, sw, sh, look, ow, oh);
    let buf = image::RgbaImage::from_raw(ow, oh, bytes)?;
    let mut frames = smallvec::SmallVec::new();
    frames.push(image::Frame::new(buf));
    Some(RenderImage::new(frames))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_two_to_one_pictures_are_panoramas() {
        assert!(is_equirectangular(4096, 2048));
        assert!(is_equirectangular(2048, 1016));
        assert!(!is_equirectangular(4000, 3000));
        assert!(!is_equirectangular(2048, 2048));
        assert!(!is_equirectangular(16, 8));
    }

    /// A 4×2 picture whose pixels are numbered, BGRA.
    fn tiny() -> Vec<u8> {
        (0..8u8)
            .flat_map(|n| [n * 10, n * 10, n * 10, 255])
            .collect()
    }

    #[test]
    fn looking_straight_ahead_shows_the_middle_of_the_picture() {
        let src: Vec<u8> = (0..64 * 32)
            .flat_map(|n| {
                let x = (n % 64) as u8;
                [x * 4, x * 4, x * 4, 255]
            })
            .collect();
        let look = Look {
            yaw: 0.0,
            pitch: 0.0,
            fov: 0.5,
        };
        let out = project(&src, 64, 32, look, 8, 8);
        // The centre of the picture is column 32 of 64: value ~128.
        let centre = out[((4 * 8 + 4) * 4) as usize] as i32;
        assert!((centre - 128).abs() <= 8, "centre {centre}");
        // Turning half way round shows the seam, the edge of the picture.
        let behind = project(&src, 64, 32, Look { yaw: PI, ..look }, 8, 8);
        let (left, right) = (
            behind[(4 * 8 * 4) as usize],
            behind[((4 * 8 + 7) * 4) as usize],
        );
        assert!(left > 200 && right < 60, "seam {left} {right}");
    }

    #[test]
    fn a_degenerate_source_does_not_panic() {
        let out = project(&tiny(), 4, 2, Look::default(), 5, 3);
        assert_eq!(out.len(), 5 * 3 * 4);
        let out = project(&[], 0, 0, Look::default(), 5, 3);
        assert_eq!(out.len(), 5 * 3 * 4);
    }

    #[test]
    fn dragging_turns_the_view_and_zoom_is_limited() {
        let mut look = Look::default();
        // Dragging the scene right shows what was to the left.
        look.turn_by_pixels(100.0, 0.0, 1000.0);
        assert!(look.yaw > PI);
        look.turn_by_pixels(0.0, 1.0e6, 1000.0);
        assert_eq!(look.pitch, 1.5);
        look.zoom_by(1.0e6);
        assert_eq!(look.fov, MIN_FOV);
        look.zoom_by(1.0e-6);
        assert_eq!(look.fov, MAX_FOV);
    }
}
