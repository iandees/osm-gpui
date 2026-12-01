//! The 3D view's orbit camera and ray picking.

use glam::{Mat4, Vec2, Vec3, Vec4};

use crate::mesh::{FaceId, PickTri};

/// Vertical field of view.
const FOV_Y: f32 = 45.0 * std::f32::consts::PI / 180.0;
const MIN_PITCH: f32 = 3.0 * std::f32::consts::PI / 180.0;
const MAX_PITCH: f32 = 89.0 * std::f32::consts::PI / 180.0;
const MIN_DISTANCE: f32 = 2.0;
const MAX_DISTANCE: f32 = 3000.0;

/// A camera orbiting `target`: `yaw` turns around the vertical axis (0 looks
/// north, from the south), `pitch` is the angle above the horizon.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OrbitCamera {
    pub target: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
}

impl OrbitCamera {
    /// A camera looking at a building of the given footprint centre and
    /// radius from the south-west, a little above it.
    pub fn framing(center: Vec3, radius: f32, height: f32) -> Self {
        let size = radius.max(height * 0.6).max(5.0);
        Self {
            target: Vec3::new(center.x, center.y, height * 0.35),
            yaw: 35.0_f32.to_radians(),
            pitch: 32.0_f32.to_radians(),
            distance: (size / (FOV_Y / 2.0).tan() * 2.3).clamp(MIN_DISTANCE, MAX_DISTANCE),
        }
    }

    /// Unit vector from the target towards the eye.
    fn back(&self) -> Vec3 {
        Vec3::new(
            -self.pitch.cos() * self.yaw.sin(),
            -self.pitch.cos() * self.yaw.cos(),
            self.pitch.sin(),
        )
    }

    pub fn eye(&self) -> Vec3 {
        self.target + self.back() * self.distance
    }

    /// The horizontal direction the camera faces.
    pub fn forward_flat(&self) -> Vec3 {
        Vec3::new(self.yaw.sin(), self.yaw.cos(), 0.0)
    }

    /// The camera's right-hand horizontal direction.
    pub fn right_flat(&self) -> Vec3 {
        Vec3::new(self.yaw.cos(), -self.yaw.sin(), 0.0)
    }

    pub fn near_far(&self, scene_radius: f32) -> (f32, f32) {
        let near = (self.distance * 0.01).clamp(0.05, 5.0);
        let far = self.distance * 4.0 + scene_radius * 4.0;
        (near, far)
    }

    /// View-projection matrix (wgpu clip space: depth 0..1).
    pub fn view_proj(&self, aspect: f32, scene_radius: f32) -> Mat4 {
        let (near, far) = self.near_far(scene_radius);
        let proj = glam::camera::rh::proj::directx::perspective(FOV_Y, aspect.max(1e-3), near, far);
        let view = glam::camera::rh::view::look_at_mat4(self.eye(), self.target, Vec3::Z);
        proj * view
    }

    /// Turn by a drag of (dx, dy) pixels.
    pub fn orbit(&mut self, dx: f32, dy: f32) {
        self.yaw += dx * 0.008;
        self.pitch = (self.pitch + dy * 0.006).clamp(MIN_PITCH, MAX_PITCH);
    }

    /// Zoom in (factor < 1) or out (factor > 1).
    pub fn zoom(&mut self, factor: f32) {
        self.distance = (self.distance * factor).clamp(MIN_DISTANCE, MAX_DISTANCE);
    }

    /// Slide the target over the ground by a drag of (dx, dy) pixels in a
    /// view `height_px` tall, so the ground follows the cursor roughly.
    pub fn pan(&mut self, dx: f32, dy: f32, height_px: f32) {
        let metres_per_px = 2.0 * self.distance * (FOV_Y / 2.0).tan() / height_px.max(1.0);
        self.target += (-self.right_flat() * dx + self.forward_flat() * dy) * metres_per_px;
    }

    /// The world-space ray through pixel `p` of a `size` view.
    pub fn ray(&self, p: Vec2, size: Vec2, scene_radius: f32) -> Ray {
        let inv = self
            .view_proj(size.x / size.y.max(1.0), scene_radius)
            .inverse();
        let ndc = Vec2::new(p.x / size.x * 2.0 - 1.0, 1.0 - p.y / size.y * 2.0);
        let unproject = |z: f32| {
            let v = inv * Vec4::new(ndc.x, ndc.y, z, 1.0);
            v.truncate() / v.w
        };
        let near = unproject(0.0);
        let far = unproject(1.0);
        Ray {
            origin: near,
            dir: (far - near).normalize_or_zero(),
        }
    }

    /// Where world point `w` lands in a `size` view, in pixels; `None` if it
    /// is behind the camera.
    pub fn project(&self, w: Vec3, size: Vec2, scene_radius: f32) -> Option<Vec2> {
        let clip = self.view_proj(size.x / size.y.max(1.0), scene_radius) * w.extend(1.0);
        if clip.w <= 1e-6 {
            return None;
        }
        let ndc = clip.truncate() / clip.w;
        Some(Vec2::new(
            (ndc.x + 1.0) / 2.0 * size.x,
            (1.0 - ndc.y) / 2.0 * size.y,
        ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ray {
    pub origin: Vec3,
    pub dir: Vec3,
}

impl Ray {
    pub fn at(&self, t: f32) -> Vec3 {
        self.origin + self.dir * t
    }

    /// Where the ray crosses the horizontal plane at height `z`.
    pub fn hit_horizontal(&self, z: f32) -> Option<Vec3> {
        if self.dir.z.abs() < 1e-6 {
            return None;
        }
        let t = (z - self.origin.z) / self.dir.z;
        (t > 0.0).then(|| self.at(t))
    }

    /// Where the ray crosses the plane through `point` with `normal`.
    pub fn hit_plane(&self, point: Vec3, normal: Vec3) -> Option<Vec3> {
        let denom = self.dir.dot(normal);
        if denom.abs() < 1e-6 {
            return None;
        }
        let t = (point - self.origin).dot(normal) / denom;
        (t > 0.0).then(|| self.at(t))
    }

    /// Distance along the ray to where it enters the box (0 if it starts
    /// inside), if it crosses it at all (slab test, slightly padded).
    pub fn hit_box(&self, min: Vec3, max: Vec3) -> Option<f32> {
        const PAD: f32 = 1e-3;
        let (min, max) = (min - Vec3::splat(PAD), max + Vec3::splat(PAD));
        let mut t0 = 0.0f32;
        let mut t1 = f32::INFINITY;
        for axis in 0..3 {
            let (o, d) = (self.origin[axis], self.dir[axis]);
            if d.abs() < 1e-12 {
                if o < min[axis] || o > max[axis] {
                    return None;
                }
                continue;
            }
            let (a, b) = ((min[axis] - o) / d, (max[axis] - o) / d);
            t0 = t0.max(a.min(b));
            t1 = t1.min(a.max(b));
            if t0 > t1 {
                return None;
            }
        }
        Some(t0)
    }

    /// Möller–Trumbore: distance along the ray to the triangle, if hit.
    pub fn hit_triangle(&self, v: &[Vec3; 3]) -> Option<f32> {
        let e1 = v[1] - v[0];
        let e2 = v[2] - v[0];
        let p = self.dir.cross(e2);
        let det = e1.dot(p);
        if det.abs() < 1e-9 {
            return None;
        }
        let inv = 1.0 / det;
        let s = self.origin - v[0];
        let u = s.dot(p) * inv;
        if !(0.0..=1.0).contains(&u) {
            return None;
        }
        let q = s.cross(e1);
        let w = self.dir.dot(q) * inv;
        if w < 0.0 || u + w > 1.0 {
            return None;
        }
        let t = e2.dot(q) * inv;
        (t > 1e-4).then_some(t)
    }
}

/// What a ray hits first.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hit {
    Face { face: FaceId, point: Vec3 },
    Ground { point: Vec3 },
}

impl Hit {
    pub fn point(&self) -> Vec3 {
        match self {
            Hit::Face { point, .. } | Hit::Ground { point } => *point,
        }
    }
}

/// The nearest face the ray hits, else the ground.
pub fn pick(ray: &Ray, tris: &[PickTri]) -> Option<Hit> {
    let nearest = tris
        .iter()
        .filter_map(|t| ray.hit_triangle(&t.v).map(|d| (d, t.face)))
        .min_by(|a, b| a.0.total_cmp(&b.0));
    match nearest {
        Some((t, face)) => Some(Hit::Face {
            face,
            point: ray.at(t),
        }),
        None => ray.hit_horizontal(0.0).map(|point| Hit::Ground { point }),
    }
}

/// Pick triangles grouped by solid, each group with its bounding box, so a
/// ray only tests the triangles of solids whose box it crosses. Built once
/// per scene; [`PickIndex::pick`] answers exactly as [`pick`] would.
#[derive(Clone, Debug, Default)]
pub struct PickIndex {
    tris: Vec<PickTri>,
    /// (box min, box max, start, end) over `tris`.
    groups: Vec<(Vec3, Vec3, usize, usize)>,
}

impl PickIndex {
    /// Index `tris`, grouping runs of triangles from the same solid (as the
    /// mesher emits them).
    pub fn new(tris: Vec<PickTri>) -> Self {
        let mut groups = Vec::new();
        let mut start = 0;
        while start < tris.len() {
            let solid = tris[start].face.solid;
            let mut end = start;
            let (mut min, mut max) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
            while end < tris.len() && tris[end].face.solid == solid {
                for v in tris[end].v {
                    min = min.min(v);
                    max = max.max(v);
                }
                end += 1;
            }
            groups.push((min, max, start, end));
            start = end;
        }
        Self { tris, groups }
    }

    /// The nearest face the ray hits, else the ground.
    pub fn pick(&self, ray: &Ray) -> Option<Hit> {
        let mut best: Option<(f32, FaceId)> = None;
        for &(min, max, start, end) in &self.groups {
            let Some(enter) = ray.hit_box(min, max) else {
                continue;
            };
            if best.is_some_and(|(d, _)| enter > d) {
                continue;
            }
            for t in &self.tris[start..end] {
                if let Some(d) = ray.hit_triangle(&t.v) {
                    if best.is_none_or(|(b, _)| d < b) {
                        best = Some((d, t.face));
                    }
                }
            }
        }
        match best {
            Some((t, face)) => Some(Hit::Face {
                face,
                point: ray.at(t),
            }),
            None => ray.hit_horizontal(0.0).map(|point| Hit::Ground { point }),
        }
    }

    pub fn tris(&self) -> &[PickTri] {
        &self.tris
    }
}

/// `base` turned to whichever of eight compass directions (starting from
/// its own) sees the most of `look_at` without `blockers` (the neighbouring
/// buildings) in the way, so a tall neighbour doesn't fill the view. Ties
/// keep the earliest direction.
pub fn least_obstructed(base: OrbitCamera, look_at: &[Vec3], blockers: &[PickTri]) -> OrbitCamera {
    let blocked = |cam: &OrbitCamera| {
        let eye = cam.eye();
        look_at
            .iter()
            .filter(|&&p| {
                let to = p - eye;
                let dist = to.length();
                let ray = Ray {
                    origin: eye,
                    dir: to / dist.max(1e-6),
                };
                blockers
                    .iter()
                    .any(|t| ray.hit_triangle(&t.v).is_some_and(|d| d < dist - 0.01))
            })
            .count()
    };
    let mut best = (usize::MAX, base);
    for k in 0..8 {
        let mut cam = base;
        cam.yaw = base.yaw + k as f32 * std::f32::consts::FRAC_PI_4;
        let n = blocked(&cam);
        if n < best.0 {
            best = (n, cam);
            if n == 0 {
                break;
            }
        }
    }
    best.1
}
