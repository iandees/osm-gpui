//! Roof shapes (`roof:shape`) for the extruded buildings: which shape a
//! building's tags ask for, how tall its roof is, and the mesh of its walls
//! and sloped roof.
//!
//! Three families cover the shapes:
//! - a profile across the ridge (`gabled`, `skillion`, `saltbox`,
//!   `gambrel`, `round`): the roof's height depends only on the distance
//!   across the ridge, so it works on any outline;
//! - planes rising from every eave of the outline's convex hull (`hipped`,
//!   `half-hipped`, `mansard`): the lower envelope of those planes is the
//!   straight-skeleton roof of a convex outline, so it is exact for convex
//!   (and nearly convex) outlines; concave ones fall back (see `plan`);
//! - rings shrinking toward the middle (`pyramidal`, `cone`, `dome`,
//!   `onion`), for outlines star-shaped around their centroid.
//!
//! Outlines with courtyards, and anything a shape can't handle, are flat.

use crate::map3d::gpu::MeshVertex;
use crate::tags::Tags;

/// Metres per storey, for `roof:levels`.
const LEVEL_M: f64 = 3.0;
/// Hull vertices beyond which hipped roofs are drawn as pyramids (round
/// towers and the like; the envelope is cubic in the vertex count).
const MAX_HULL: usize = 32;
/// An outline at least this share of its convex hull is near enough convex
/// for the hull's planes.
const NEARLY_CONVEX: f64 = 0.95;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoofShape {
    Flat,
    Gabled,
    Skillion,
    Saltbox,
    Gambrel,
    Round,
    Hipped,
    HalfHipped,
    Mansard,
    Pyramidal,
    Cone,
    Dome,
    Onion,
}

impl RoofShape {
    /// `roof:shape`; anything unknown is flat.
    pub fn parse(v: &str) -> Self {
        match v.trim() {
            "gabled" => Self::Gabled,
            "skillion" | "lean_to" => Self::Skillion,
            "saltbox" => Self::Saltbox,
            "gambrel" => Self::Gambrel,
            "round" => Self::Round,
            "hipped" => Self::Hipped,
            "half-hipped" | "half_hipped" => Self::HalfHipped,
            "mansard" => Self::Mansard,
            "pyramidal" => Self::Pyramidal,
            "cone" => Self::Cone,
            "dome" => Self::Dome,
            "onion" => Self::Onion,
            _ => Self::Flat,
        }
    }

    /// The default roof height (metres) over an outline `width` metres
    /// across the ridge and `length` along it, when no tag gives one.
    fn default_height(self, width: f64, length: f64) -> f64 {
        let half = width / 2.0;
        let r = width.min(length) / 2.0;
        let h = match self {
            Self::Flat => 0.0,
            // A 30° pitch.
            Self::Gabled | Self::Saltbox | Self::Hipped | Self::HalfHipped => half * 0.577,
            Self::Gambrel => half * 0.8,
            Self::Mansard => LEVEL_M,
            Self::Skillion => width * 0.18,
            Self::Round => half,
            Self::Pyramidal | Self::Cone => r * 0.7,
            Self::Dome => r,
            Self::Onion => r * 1.5,
        };
        h.min(10.0)
    }
}

/// A solid's roof: its shape as drawn (after any fallback), its height in
/// metres (from the wall tops to the top of the solid) and the direction
/// across its ridge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Roof {
    pub shape: RoofShape,
    pub height_m: f64,
    /// Unit vector (Mercator x east, y north) across the ridge: down the
    /// slope of a skillion.
    pub across: [f64; 2],
}

impl Default for Roof {
    fn default() -> Self {
        Self::FLAT
    }
}

impl Roof {
    pub const FLAT: Roof = Roof {
        shape: RoofShape::Flat,
        height_m: 0.0,
        across: [0.0, 1.0],
    };

    pub fn is_flat(&self) -> bool {
        self.shape == RoofShape::Flat || self.height_m <= 0.0
    }
}

/// A compass direction (`roof:direction`): degrees clockwise from north, or
/// N, NNE, NE, ...; as a unit vector (x east, y north).
fn direction(v: &str) -> Option<[f64; 2]> {
    let v = v.trim();
    let deg = match v.to_ascii_uppercase().as_str() {
        "N" => 0.0,
        "NNE" => 22.5,
        "NE" => 45.0,
        "ENE" => 67.5,
        "E" => 90.0,
        "ESE" => 112.5,
        "SE" => 135.0,
        "SSE" => 157.5,
        "S" => 180.0,
        "SSW" => 202.5,
        "SW" => 225.0,
        "WSW" => 247.5,
        "W" => 270.0,
        "WNW" => 292.5,
        "NW" => 315.0,
        "NNW" => 337.5,
        _ => v.parse::<f64>().ok().filter(|d| d.is_finite())?,
    };
    let r = deg.to_radians();
    Some([r.sin(), r.cos()])
}

/// The roof `tags` ask for over the open `ring` (Mercator) with `holes`,
/// for a solid from `min_m` to `top_m`. `explicit_top` is whether `top_m`
/// came from `height` (the roof is then inside it) rather than from levels
/// (`roof:levels` already counted; any other roof height goes on top).
/// Returns the roof and the solid's top.
pub fn plan(
    tags: &Tags,
    ring: &[[f64; 2]],
    holes: &[Vec<[f64; 2]>],
    min_m: f64,
    top_m: f64,
    explicit_top: bool,
) -> (Roof, f64) {
    let Some(shape) = tags.get("roof:shape").map(RoofShape::parse) else {
        return (Roof::FLAT, top_m);
    };
    if shape == RoofShape::Flat || !holes.is_empty() || ring.len() < 3 {
        return (Roof::FLAT, top_m);
    }
    let ccw = ccw(ring);
    let hull = convex_hull(&ccw);
    if hull.len() < 3 {
        return (Roof::FLAT, top_m);
    }
    // Real metres per Mercator meter here: cos(latitude).
    let r_earth = crate::coordinates::MERCATOR_HALF_WORLD_M / std::f64::consts::PI;
    let m_per_merc = 1.0 / (ring[0][1] / r_earth).cosh();
    let tag_dir = tags.get("roof:direction").and_then(direction);
    let (along_axis, width, length) = frame(&hull);
    let across = match tag_dir {
        Some(d) => d,
        None if tags.get("roof:orientation").map(str::trim) == Some("across") => along_axis,
        None => [-along_axis[1], along_axis[0]],
    };
    // The width across the ridge, in metres.
    let (lo, hi) = extent(&hull, across);
    let width_m = if tag_dir.is_some() {
        (hi - lo) * m_per_merc
    } else {
        width.min(length) * m_per_merc
    };
    let length_m = if tag_dir.is_some() {
        let (lo, hi) = extent(&hull, [-across[1], across[0]]);
        (hi - lo) * m_per_merc
    } else {
        width.max(length) * m_per_merc
    };
    let width_m = if tags.get("roof:orientation").map(str::trim) == Some("across") {
        length_m.max(width_m)
    } else {
        width_m
    };

    // Fall back where a shape can't handle the outline.
    let convexity = area(&ccw) / area(&hull);
    let star = star_shaped(&ccw);
    let shape = match shape {
        RoofShape::Hipped | RoofShape::HalfHipped | RoofShape::Mansard
            if convexity < NEARLY_CONVEX || hull.len() > MAX_HULL =>
        {
            if star {
                RoofShape::Pyramidal
            } else if shape == RoofShape::Mansard {
                RoofShape::Gambrel
            } else {
                RoofShape::Gabled
            }
        }
        RoofShape::Pyramidal | RoofShape::Cone | RoofShape::Dome | RoofShape::Onion if !star => {
            return (Roof::FLAT, top_m);
        }
        s => s,
    };

    let roof_levels = tags
        .get("roof:levels")
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|l| l.is_finite() && *l > 0.0);
    let tagged = tags.get("roof:height").and_then(parse_length).or_else(|| {
        tags.get("roof:angle")
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|a| (0.0..89.0).contains(a))
            .map(|a| {
                let run = if shape == RoofShape::Skillion {
                    width_m
                } else {
                    width_m / 2.0
                };
                run * a.to_radians().tan()
            })
    });
    let thickness = (top_m - min_m).max(0.0);
    let (height, top) = match (tagged, roof_levels) {
        (Some(h), _) if explicit_top => (h.min(thickness), top_m),
        // `building:levels` gave the walls (with any `roof:levels`, which
        // this replaces): the roof goes on the walls.
        (Some(h), levels) => {
            let walls = top_m - levels.unwrap_or(0.0) * LEVEL_M;
            (h, walls.max(min_m) + h)
        }
        (None, Some(levels)) => ((levels * LEVEL_M).min(thickness), top_m),
        (None, None) => {
            let h = shape.default_height(width_m, length_m);
            if explicit_top {
                (h.min(thickness * 0.5), top_m)
            } else {
                (h, top_m + h)
            }
        }
    };
    if height <= 0.05 {
        return (Roof::FLAT, top_m);
    }
    (
        Roof {
            shape,
            height_m: height,
            across,
        },
        top,
    )
}

/// A length tag in metres: "3", "3 m", or feet as "10'" / "10 ft".
fn parse_length(v: &str) -> Option<f64> {
    let v = v.trim();
    let (num, factor) = if let Some(n) = v.strip_suffix('\'') {
        (n, 0.3048)
    } else if let Some(n) = v.strip_suffix("ft") {
        (n, 0.3048)
    } else if let Some(n) = v.strip_suffix('m') {
        (n, 1.0)
    } else {
        (v, 1.0)
    };
    num.trim()
        .replace(',', ".")
        .parse::<f64>()
        .ok()
        .filter(|h| h.is_finite() && *h >= 0.0)
        .map(|h| h * factor)
}

// ---- Geometry helpers ----

type P2 = [f64; 2];
type P3 = [f64; 3];

fn sub(a: P2, b: P2) -> P2 {
    [a[0] - b[0], a[1] - b[1]]
}

fn dot(a: P2, b: P2) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

fn cross(a: P2, b: P2) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

fn lerp(a: P2, b: P2, t: f64) -> P2 {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
}

fn signed_area(ring: &[P2]) -> f64 {
    let n = ring.len();
    (0..n)
        .map(|i| cross(ring[i], ring[(i + 1) % n]))
        .sum::<f64>()
        * 0.5
}

fn area(ring: &[P2]) -> f64 {
    signed_area(ring).abs()
}

/// `ring` counter-clockwise.
fn ccw(ring: &[P2]) -> Vec<P2> {
    let mut r = ring.to_vec();
    if signed_area(&r) < 0.0 {
        r.reverse();
    }
    r
}

/// The convex hull, counter-clockwise, without collinear points.
fn convex_hull(points: &[P2]) -> Vec<P2> {
    let mut pts = points.to_vec();
    pts.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    pts.dedup();
    if pts.len() < 3 {
        return pts;
    }
    let scale = pts.iter().fold(0.0f64, |m, p| {
        m.max((p[0] - pts[0][0]).abs())
            .max((p[1] - pts[0][1]).abs())
    });
    // Turns flatter than this are collinear (about 0.1° for edges as long
    // as the outline).
    let eps = scale * scale * 2e-3;
    let mut hull: Vec<P2> = Vec::with_capacity(pts.len() * 2);
    for pass in 0..2 {
        let start = hull.len();
        let iter: Box<dyn Iterator<Item = &P2>> = if pass == 0 {
            Box::new(pts.iter())
        } else {
            Box::new(pts.iter().rev())
        };
        for &p in iter {
            while hull.len() >= start + 2 {
                let (a, b) = (hull[hull.len() - 2], hull[hull.len() - 1]);
                if cross(sub(b, a), sub(p, a)) <= eps {
                    hull.pop();
                } else {
                    break;
                }
            }
            hull.push(p);
        }
        hull.pop();
    }
    hull
}

/// The lowest and highest of the points' projections on `axis`.
fn extent(points: &[P2], axis: P2) -> (f64, f64) {
    points.iter().fold((f64::MAX, f64::MIN), |(lo, hi), p| {
        let s = dot(*p, axis);
        (lo.min(s), hi.max(s))
    })
}

/// The smallest rectangle around the convex `hull`: the unit direction of
/// its longer side, and its width and length (Mercator meters).
fn frame(hull: &[P2]) -> (P2, f64, f64) {
    let n = hull.len();
    let mut best = ([1.0, 0.0], 0.0, 0.0, f64::MAX);
    for i in 0..n {
        let e = sub(hull[(i + 1) % n], hull[i]);
        let len = dot(e, e).sqrt();
        if len <= 0.0 {
            continue;
        }
        let u = [e[0] / len, e[1] / len];
        let v = [-u[1], u[0]];
        let (a0, a1) = extent(hull, u);
        let (b0, b1) = extent(hull, v);
        let (la, lb) = (a1 - a0, b1 - b0);
        if la * lb < best.3 {
            best = if la >= lb {
                (u, lb, la, la * lb)
            } else {
                (v, la, lb, la * lb)
            };
        }
    }
    (best.0, best.1, best.2)
}

/// The area centroid of the counter-clockwise `ring`.
fn centroid(ring: &[P2]) -> P2 {
    let n = ring.len();
    let o = ring[0];
    let (mut cx, mut cy, mut a) = (0.0, 0.0, 0.0);
    for i in 0..n {
        let (p, q) = (sub(ring[i], o), sub(ring[(i + 1) % n], o));
        let c = cross(p, q);
        a += c;
        cx += (p[0] + q[0]) * c;
        cy += (p[1] + q[1]) * c;
    }
    if a.abs() < 1e-12 {
        return o;
    }
    [o[0] + cx / (3.0 * a), o[1] + cy / (3.0 * a)]
}

/// Whether every edge of the counter-clockwise `ring` sees its centroid
/// (from the inside), so rings shrunk toward it stay inside.
fn star_shaped(ring: &[P2]) -> bool {
    let c = centroid(ring);
    let n = ring.len();
    (0..n).all(|i| {
        let (a, b) = (ring[i], ring[(i + 1) % n]);
        let e = sub(b, a);
        let len2 = dot(e, e);
        len2 <= 0.0 || cross(e, sub(c, a)) > 1e-6 * len2
    })
}

/// A half-plane `h[0]·x + h[1]·y + h[2] <= 0`.
type HalfPlane = [f64; 3];

/// `poly` clipped to the half-plane `h` (Sutherland–Hodgman: a concave
/// polygon may come out joined along the cut by zero-width bridges).
fn clip(poly: &[P2], h: HalfPlane) -> Vec<P2> {
    let f = |p: P2| h[0] * p[0] + h[1] * p[1] + h[2];
    let n = poly.len();
    let mut out = Vec::with_capacity(n + 2);
    for i in 0..n {
        let (a, b) = (poly[i], poly[(i + 1) % n]);
        let (fa, fb) = (f(a), f(b));
        if fa <= 0.0 {
            out.push(a);
        }
        if (fa < 0.0 && fb > 0.0) || (fa > 0.0 && fb < 0.0) {
            out.push(lerp(a, b, fa / (fa - fb)));
        }
    }
    out
}

/// The half-planes inside the counter-clockwise convex `poly`.
fn inside_of(poly: &[P2]) -> impl Iterator<Item = HalfPlane> + '_ {
    let n = poly.len();
    (0..n).map(move |i| {
        let (a, b) = (poly[i], poly[(i + 1) % n]);
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        [dy, -dx, -(dy * a[0] - dx * a[1])]
    })
}

/// Convex polygons covering the simple polygon `poly`: itself when it is
/// convex, else its triangles.
fn convex_parts(poly: &[P2]) -> Vec<Vec<P2>> {
    let n = poly.len();
    let convex = (0..n).all(|i| {
        let (a, b, c) = (poly[i], poly[(i + 1) % n], poly[(i + 2) % n]);
        cross(sub(b, a), sub(c, b)) >= 0.0
    });
    if convex {
        return vec![poly.to_vec()];
    }
    let flat: Vec<f64> = poly.iter().flat_map(|p| [p[0], p[1]]).collect();
    earcutr::earcut(&flat, &[], 2)
        .unwrap_or_default()
        .as_chunks::<3>()
        .0
        .iter()
        .map(|t| vec![poly[t[0]], poly[t[1]], poly[t[2]]])
        .collect()
}

/// Triangles covering `parts` (convex polygons, as fans), skipping slivers
/// with no area (relative to `scale`, an area).
fn fans(parts: impl IntoIterator<Item = Vec<P2>>, scale: f64) -> Vec<[P2; 3]> {
    let mut out = Vec::new();
    for poly in parts {
        for i in 1..poly.len().saturating_sub(1) {
            let t = [poly[0], poly[i], poly[i + 1]];
            if cross(sub(t[1], t[0]), sub(t[2], t[0])).abs() > scale * 1e-12 {
                out.push(t);
            }
        }
    }
    out
}

/// The pieces of a ring (as its `convex_parts`) inside all the half-planes
/// `cuts`: each part clipped, so no piece ever bridges a notch.
fn cut(parts: &[Vec<P2>], cuts: &[HalfPlane]) -> Vec<Vec<P2>> {
    parts
        .iter()
        .map(|t| cuts.iter().fold(t.clone(), |p, h| clip(&p, *h)))
        .filter(|p| p.len() >= 3)
        .collect()
}

fn normalize(n: P3) -> P3 {
    let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    if l <= 0.0 || !l.is_finite() {
        return [0.0, 0.0, 1.0];
    }
    [n[0] / l, n[1] / l, n[2] / l]
}

/// The normal of a surface `z` rising `g` per Mercator meter along the
/// unit `dir`.
fn slope_normal(dir: P2, g: f64) -> P3 {
    normalize([-g * dir[0], -g * dir[1], 1.0])
}

// ---- Meshing ----

/// A triangle's corners and their normals.
struct Tri {
    p: [P3; 3],
    n: [P3; 3],
}

/// What a roof's family meshes: the roof's triangles, and the height of
/// its eaves along each wall.
struct Pitched {
    tris: Vec<Tri>,
    /// For each ring edge `i` (from point `i` to `i + 1`), the points along
    /// it (from `ring[i]`, not including `ring[i + 1]`) and the height the
    /// wall reaches there.
    eaves: Vec<Vec<(P2, f64)>>,
}

/// Mesh the walls and pitched roof of a solid over the open `ring`
/// (Mercator, relative to the scene origin) from `z0` to `top` (Mercator
/// meters), its walls stopping at `wall_top`, into `vertices`/`indices`.
/// Returns false, adding nothing, when `roof` can't be drawn over `ring`.
#[allow(clippy::too_many_arguments)]
pub fn push_pitched(
    vertices: &mut Vec<MeshVertex>,
    indices: &mut Vec<u32>,
    ring: &[P2],
    roof: &Roof,
    z0: f64,
    wall_top: f64,
    top: f64,
    wall: [f32; 4],
    roof_colour: [f32; 4],
) -> bool {
    let Some(pitched) = mesh_roof(ring, roof, wall_top, top - wall_top) else {
        return false;
    };
    if pitched.tris.is_empty() {
        return false;
    }
    push_walls(vertices, indices, &pitched.eaves, z0, wall);
    for t in &pitched.tris {
        let base = vertices.len() as u32;
        for k in 0..3 {
            vertices.push(MeshVertex {
                pos: [t.p[k][0] as f32, t.p[k][1] as f32, t.p[k][2] as f32],
                normal: [t.n[k][0] as f32, t.n[k][1] as f32, t.n[k][2] as f32],
                color: roof_colour,
            });
        }
        indices.extend_from_slice(&[base, base + 1, base + 2]);
    }
    true
}

/// Walls up to the eaves: one quad between each two points along them.
fn push_walls(
    vertices: &mut Vec<MeshVertex>,
    indices: &mut Vec<u32>,
    eaves: &[Vec<(P2, f64)>],
    z0: f64,
    wall: [f32; 4],
) {
    let points: Vec<(P2, f64)> = eaves.iter().flatten().copied().collect();
    let n = points.len();
    for i in 0..n {
        let ((a, za), (b, zb)) = (points[i], points[(i + 1) % n]);
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let len = (dx * dx + dy * dy).sqrt();
        if len <= 0.0 {
            continue;
        }
        let normal = [(dy / len) as f32, (-dx / len) as f32, 0.0];
        let base = vertices.len() as u32;
        for (p, z) in [(a, z0), (b, z0), (b, zb), (a, za)] {
            vertices.push(MeshVertex {
                pos: [p[0] as f32, p[1] as f32, z as f32],
                normal,
                color: wall,
            });
        }
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
}

/// The roof of `roof`'s shape over `ring`, rising `rise` from `wall_top`.
fn mesh_roof(ring: &[P2], roof: &Roof, wall_top: f64, rise: f64) -> Option<Pitched> {
    if ring.len() < 3 || rise <= 0.0 || !rise.is_finite() {
        return None;
    }
    let ring = ccw(ring);
    use RoofShape as S;
    match roof.shape {
        S::Flat => None,
        S::Gabled => Some(profile_roof(
            &ring,
            roof.across,
            &[(0.0, 0.0), (0.5, 1.0), (1.0, 0.0)],
            false,
            wall_top,
            rise,
        )),
        S::Skillion => Some(profile_roof(
            &ring,
            roof.across,
            &[(0.0, 1.0), (1.0, 0.0)],
            false,
            wall_top,
            rise,
        )),
        S::Saltbox => Some(profile_roof(
            &ring,
            roof.across,
            &[(0.0, 0.0), (0.35, 1.0), (1.0, 0.0)],
            false,
            wall_top,
            rise,
        )),
        S::Gambrel => Some(profile_roof(
            &ring,
            roof.across,
            &[(0.0, 0.0), (0.15, 0.6), (0.5, 1.0), (0.85, 0.6), (1.0, 0.0)],
            false,
            wall_top,
            rise,
        )),
        S::Round => {
            const N: usize = 12;
            let knots: Vec<(f64, f64)> = (0..=N)
                .map(|k| {
                    let a = std::f64::consts::PI * k as f64 / N as f64;
                    ((1.0 - a.cos()) / 2.0, a.sin())
                })
                .collect();
            Some(profile_roof(
                &ring,
                roof.across,
                &knots,
                true,
                wall_top,
                rise,
            ))
        }
        S::Hipped => hull_roof(
            &ring,
            roof.across,
            &[(0.0, 0.0), (1.0, 1.0)],
            0.0,
            wall_top,
            rise,
        ),
        S::HalfHipped => hull_roof(
            &ring,
            roof.across,
            &[(0.0, 0.0), (1.0, 1.0)],
            0.5,
            wall_top,
            rise,
        ),
        S::Mansard => hull_roof(
            &ring,
            roof.across,
            &[(0.0, 0.0), (0.25, 0.8), (1.0, 1.0)],
            0.0,
            wall_top,
            rise,
        ),
        S::Pyramidal => radial_roof(&ring, &[(1.0, 0.0), (0.0, 1.0)], false, wall_top, rise),
        // Faceted: smooth normals would round off its point.
        S::Cone => radial_roof(&ring, &[(1.0, 0.0), (0.0, 1.0)], false, wall_top, rise),
        S::Dome => {
            const N: usize = 8;
            let knots: Vec<(f64, f64)> = (0..=N)
                .map(|k| {
                    let a = std::f64::consts::FRAC_PI_2 * k as f64 / N as f64;
                    (a.cos(), a.sin())
                })
                .collect();
            radial_roof(&ring, &knots, true, wall_top, rise)
        }
        S::Onion => radial_roof(
            &ring,
            &[
                (1.0, 0.0),
                (1.12, 0.08),
                (1.2, 0.18),
                (1.18, 0.3),
                (1.0, 0.42),
                (0.75, 0.54),
                (0.5, 0.65),
                (0.3, 0.76),
                (0.15, 0.86),
                (0.06, 0.94),
                (0.0, 1.0),
            ],
            true,
            wall_top,
            rise,
        ),
    }
}

/// A roof whose height depends only on the position across the ridge:
/// `knots` are (t, h) with t from 0 to 1 across the outline along `across`
/// and h from 0 (eaves) to 1 (top), joined by planes. `smooth` shades it as
/// a curve through the knots.
fn profile_roof(
    ring: &[P2],
    across: P2,
    knots: &[(f64, f64)],
    smooth: bool,
    wall_top: f64,
    rise: f64,
) -> Pitched {
    let (lo, hi) = extent(ring, across);
    let span = (hi - lo).max(1e-9);
    let s_of = |t: f64| lo + t * span;
    // Each segment's height as a + b·s, and its normal.
    let segs: Vec<(f64, f64, P3)> = knots
        .windows(2)
        .map(|w| {
            let ((t0, h0), (t1, h1)) = (w[0], w[1]);
            let b = rise * (h1 - h0) / ((t1 - t0) * span);
            let a = wall_top + rise * h0 - b * s_of(t0);
            (a, b, slope_normal(across, b))
        })
        .collect();
    // Smooth: each knot's normal the mean of its segments'.
    let knot_normals: Vec<P3> = (0..knots.len())
        .map(|k| {
            let before = k.checked_sub(1).map(|j| segs[j].2);
            let after = segs.get(k).map(|s| s.2);
            match (before, after) {
                (Some(a), Some(b)) => normalize([a[0] + b[0], a[1] + b[1], a[2] + b[2]]),
                (Some(n), None) | (None, Some(n)) => n,
                (None, None) => [0.0, 0.0, 1.0],
            }
        })
        .collect();
    let scale = span * span;
    let ring_tris = convex_parts(ring);
    let mut tris = Vec::new();
    for (k, &(a, b, n)) in segs.iter().enumerate() {
        let (s0, s1) = (s_of(knots[k].0), s_of(knots[k + 1].0));
        let pieces = cut(
            &ring_tris,
            &[[-across[0], -across[1], s0], [across[0], across[1], -s1]],
        );
        let normal_at = |p: P2| {
            if !smooth {
                return n;
            }
            let f = ((dot(p, across) - s0) / (s1 - s0).max(1e-12)).clamp(0.0, 1.0);
            let (m0, m1) = (knot_normals[k], knot_normals[k + 1]);
            normalize([
                m0[0] + (m1[0] - m0[0]) * f,
                m0[1] + (m1[1] - m0[1]) * f,
                m0[2] + (m1[2] - m0[2]) * f,
            ])
        };
        for p in fans(pieces, scale) {
            tris.push(Tri {
                p: p.map(|q| [q[0], q[1], a + b * dot(q, across)]),
                n: p.map(normal_at),
            });
        }
    }
    let height_at = |p: P2| {
        let s = dot(p, across);
        let k = segs
            .iter()
            .enumerate()
            .position(|(k, _)| s <= s_of(knots[k + 1].0))
            .unwrap_or(segs.len() - 1);
        let (a, b, _) = segs[k];
        (a + b * s).clamp(wall_top, wall_top + rise)
    };
    let cuts: Vec<f64> = knots[1..knots.len() - 1]
        .iter()
        .map(|&(t, _)| s_of(t))
        .collect();
    let n = ring.len();
    let eaves = (0..n)
        .map(|i| {
            let (p, q) = (ring[i], ring[(i + 1) % n]);
            let (sp, sq) = (dot(p, across), dot(q, across));
            let mut ts: Vec<f64> = cuts
                .iter()
                .filter(|&&c| (c > sp.min(sq)) && (c < sp.max(sq)))
                .map(|&c| (c - sp) / (sq - sp))
                .collect();
            ts.sort_by(f64::total_cmp);
            std::iter::once(0.0)
                .chain(ts)
                .map(|t| {
                    let x = lerp(p, q, t);
                    (x, height_at(x))
                })
                .collect()
        })
        .collect();
    Pitched { tris, eaves }
}

/// A plane rising from one eave of the hull: height `off + dist` where
/// `dist` is the distance inward from the eave's line.
struct Eave {
    /// Inward unit normal.
    n: P2,
    /// `off - n·a`, so the value at `p` is `n·p + c`.
    c: f64,
}

impl Eave {
    fn at(&self, p: P2) -> f64 {
        dot(self.n, p) + self.c
    }
}

/// A roof of planes rising at the same pitch from every eave of `ring`'s
/// convex hull (the eaves running across the ridge raised by
/// `end_raise`, a share of the roof, for a half-hipped roof), their lowest
/// at each point, and that height reshaped by `knots` (u, h): the share u
/// of the way to the top becomes the share h of the roof's height.
fn hull_roof(
    ring: &[P2],
    across: P2,
    knots: &[(f64, f64)],
    end_raise: f64,
    wall_top: f64,
    rise: f64,
) -> Option<Pitched> {
    let hull = convex_hull(ring);
    let m = hull.len();
    if !(3..=MAX_HULL).contains(&m) {
        return None;
    }
    let (lo, hi) = extent(&hull, across);
    let raise = end_raise * (hi - lo) / 2.0;
    let eaves_of: Vec<Eave> = (0..m)
        .map(|i| {
            let (a, b) = (hull[i], hull[(i + 1) % m]);
            let e = sub(b, a);
            let len = dot(e, e).sqrt();
            let n = [-e[1] / len, e[0] / len];
            let end = (dot(e, across) / len).abs() > 0.7;
            let off = if end { raise } else { 0.0 };
            Eave {
                n,
                c: off - dot(n, a),
            }
        })
        .collect();
    // Each eave's region: where its plane is the lowest.
    let regions: Vec<Vec<P2>> = (0..m)
        .map(|i| {
            let mut r = hull.clone();
            for j in 0..m {
                if j == i || r.len() < 3 {
                    continue;
                }
                let (a, b) = (&eaves_of[i], &eaves_of[j]);
                r = clip(&r, [a.n[0] - b.n[0], a.n[1] - b.n[1], a.c - b.c]);
            }
            r
        })
        .collect();
    let planes = &eaves_of;
    let top = regions
        .iter()
        .enumerate()
        .flat_map(|(i, r)| r.iter().map(move |p| planes[i].at(*p)))
        .fold(0.0f64, f64::max);
    if top <= 0.0 {
        return None;
    }
    let convex = area(ring) >= area(&hull) * (1.0 - 1e-9);
    let ring_tris = if convex {
        Vec::new()
    } else {
        convex_parts(ring)
    };
    let scale = (hi - lo) * (hi - lo);
    // Each knot segment of each eave's plane: height a + b·value.
    let segs: Vec<(f64, f64, f64, f64)> = knots
        .windows(2)
        .map(|w| {
            let ((u0, h0), (u1, h1)) = (w[0], w[1]);
            let b = rise * (h1 - h0) / ((u1 - u0) * top);
            (u0 * top, u1 * top, wall_top + rise * h0 - b * u0 * top, b)
        })
        .collect();
    let mut tris = Vec::new();
    for (i, region) in regions.iter().enumerate() {
        if region.len() < 3 {
            continue;
        }
        let e = &eaves_of[i];
        for &(v0, v1, a, b) in &segs {
            // value in [v0, v1]: n·p + c - v1 <= 0 and v0 - n·p - c <= 0.
            let slab = clip(
                &clip(region, [e.n[0], e.n[1], e.c - v1]),
                [-e.n[0], -e.n[1], v0 - e.c],
            );
            if slab.len() < 3 {
                continue;
            }
            let pieces = if convex {
                vec![slab]
            } else {
                cut(&ring_tris, &inside_of(&slab).collect::<Vec<_>>())
            };
            let normal = slope_normal(e.n, b);
            for p in fans(pieces, scale) {
                tris.push(Tri {
                    p: p.map(|q| [q[0], q[1], a + b * e.at(q)]),
                    n: [normal; 3],
                });
            }
        }
    }
    let height_at = |p: P2| {
        let v = eaves_of
            .iter()
            .map(|e| e.at(p))
            .fold(f64::MAX, f64::min)
            .clamp(0.0, top);
        let &(_, _, a, b) = segs
            .iter()
            .find(|s| v <= s.1)
            .unwrap_or(&segs[segs.len() - 1]);
        (a + b * v).clamp(wall_top, wall_top + rise)
    };
    let levels: Vec<f64> = segs[..segs.len() - 1].iter().map(|s| s.1).collect();
    let n = ring.len();
    let eaves = (0..n)
        .map(|i| {
            let (p, q) = (ring[i], ring[(i + 1) % n]);
            // Each plane along the edge as a line in t; the envelope bends
            // where two cross, or crosses a knot level.
            let lines: Vec<(f64, f64)> = eaves_of
                .iter()
                .map(|e| (e.at(p), e.at(q) - e.at(p)))
                .collect();
            let mut ts: Vec<f64> = Vec::new();
            for (j, &(a0, a1)) in lines.iter().enumerate() {
                for &(b0, b1) in &lines[j + 1..] {
                    if (a1 - b1).abs() > 1e-12 {
                        ts.push((b0 - a0) / (a1 - b1));
                    }
                }
                for &l in &levels {
                    if a1.abs() > 1e-12 {
                        ts.push((l - a0) / a1);
                    }
                }
            }
            ts.retain(|t| *t > 1e-9 && *t < 1.0 - 1e-9);
            ts.sort_by(f64::total_cmp);
            let mut out: Vec<(P2, f64)> = vec![(p, height_at(p))];
            let mut last_t = 0.0;
            for t in ts {
                let x = lerp(p, q, t);
                if t - last_t > 1e-9 {
                    out.push((x, height_at(x)));
                    last_t = t;
                }
            }
            // Keep only the bends.
            simplify_eave(&mut out, (q, height_at(q)));
            out
        })
        .collect();
    Some(Pitched { tris, eaves })
}

/// Drop the points of an edge's eave line (which goes on to `end`, the
/// next corner) that lie on the straight line between their neighbours.
fn simplify_eave(points: &mut Vec<(P2, f64)>, end: (P2, f64)) {
    if points.len() < 2 {
        return;
    }
    let mut out: Vec<(P2, f64)> = vec![points[0]];
    for k in 1..points.len() {
        let (p, z) = points[k];
        let (next_p, next_z) = points.get(k + 1).copied().unwrap_or(end);
        let (prev_p, prev_z) = out[out.len() - 1];
        let (d0, d1) = (dist(prev_p, p), dist(p, next_p));
        let expect = prev_z + (next_z - prev_z) * d0 / (d0 + d1).max(1e-12);
        if (expect - z).abs() > 1e-9 * (1.0 + z.abs()) {
            out.push((p, z));
        }
    }
    *points = out;
}

fn dist(a: P2, b: P2) -> f64 {
    let d = sub(b, a);
    dot(d, d).sqrt()
}

/// A roof of copies of `ring` shrunk toward its centroid and raised, by
/// `knots` (scale, h): scale 1 is the outline, 0 the centre; h from 0
/// (eaves) to 1 (top). `smooth` shades it as a curved surface.
fn radial_roof(
    ring: &[P2],
    knots: &[(f64, f64)],
    smooth: bool,
    wall_top: f64,
    rise: f64,
) -> Option<Pitched> {
    if !star_shaped(ring) {
        return None;
    }
    let c = centroid(ring);
    let n = ring.len();
    let k_n = knots.len();
    let at = |i: usize, k: usize| -> P3 {
        let (s, h) = knots[k];
        let r = sub(ring[i % n], c);
        [c[0] + r[0] * s, c[1] + r[1] * s, wall_top + rise * h]
    };
    // Smooth normals: across the ring's tangent and down the profile.
    let vertex_normal = |i: usize, k: usize| -> P3 {
        let (s, _) = knots[k];
        if s <= 1e-9 {
            return [0.0, 0.0, 1.0];
        }
        let (prev, next) = (ring[(i + n - 1) % n], ring[(i + 1) % n]);
        let t1 = [next[0] - prev[0], next[1] - prev[1], 0.0];
        let (ka, kb) = (k.saturating_sub(1), (k + 1).min(k_n - 1));
        let r = sub(ring[i], c);
        let ds = knots[kb].0 - knots[ka].0;
        let dh = (knots[kb].1 - knots[ka].1) * rise;
        let t2 = [r[0] * ds, r[1] * ds, dh];
        let mut nrm = normalize([
            t1[1] * t2[2] - t1[2] * t2[1],
            t1[2] * t2[0] - t1[0] * t2[2],
            t1[0] * t2[1] - t1[1] * t2[0],
        ]);
        if nrm[0] * r[0] + nrm[1] * r[1] < 0.0 {
            nrm = [-nrm[0], -nrm[1], -nrm[2]];
        }
        nrm
    };
    let mut tris = Vec::new();
    let mut push = |p: [P3; 3], n: Option<[P3; 3]>| {
        let e1 = [p[1][0] - p[0][0], p[1][1] - p[0][1], p[1][2] - p[0][2]];
        let e2 = [p[2][0] - p[0][0], p[2][1] - p[0][1], p[2][2] - p[0][2]];
        let face = [
            e1[1] * e2[2] - e1[2] * e2[1],
            e1[2] * e2[0] - e1[0] * e2[2],
            e1[0] * e2[1] - e1[1] * e2[0],
        ];
        let len2 = face.iter().map(|v| v * v).sum::<f64>();
        if len2 <= 1e-18 {
            return;
        }
        let mut f = normalize(face);
        if f[2] < 0.0 {
            f = [-f[0], -f[1], -f[2]];
        }
        tris.push(Tri {
            p,
            n: n.unwrap_or([f; 3]),
        });
    };
    for k in 0..k_n - 1 {
        for i in 0..n {
            let j = i + 1;
            let (a0, b0, a1, b1) = (at(i, k), at(j, k), at(i, k + 1), at(j, k + 1));
            let normals = |a: (usize, usize), b: (usize, usize), c: (usize, usize)| {
                smooth.then(|| {
                    [
                        vertex_normal(a.0 % n, a.1),
                        vertex_normal(b.0 % n, b.1),
                        vertex_normal(c.0 % n, c.1),
                    ]
                })
            };
            push([a0, b0, b1], normals((i, k), (j, k), (j, k + 1)));
            push([a0, b1, a1], normals((i, k), (j, k + 1), (i, k + 1)));
        }
    }
    let eaves = (0..n).map(|i| vec![(ring[i], wall_top)]).collect();
    Some(Pitched { tris, eaves })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(kv: &[(&str, &str)]) -> Tags {
        let mut t = Tags::new();
        for (k, v) in kv {
            t.insert(*k, *v);
        }
        t
    }

    /// A `w` × `h` rectangle (x east, y north) with its corner at the
    /// origin, counter-clockwise, open.
    fn rect(w: f64, h: f64) -> Vec<P2> {
        vec![[0.0, 0.0], [w, 0.0], [w, h], [0.0, h]]
    }

    fn roof(shape: RoofShape, across: P2, h: f64) -> Roof {
        Roof {
            shape,
            height_m: h,
            across,
        }
    }

    /// Mesh `roof` over `ring` with walls from 0 to 6 and the roof to 6+h.
    fn mesh(ring: &[P2], r: &Roof) -> (Vec<MeshVertex>, Vec<u32>) {
        let (mut v, mut i) = (Vec::new(), Vec::new());
        assert!(push_pitched(
            &mut v,
            &mut i,
            ring,
            r,
            0.0,
            6.0,
            6.0 + r.height_m,
            [1.0; 4],
            [0.5, 0.5, 0.5, 1.0]
        ));
        (v, i)
    }

    fn roof_verts(v: &[MeshVertex]) -> Vec<&MeshVertex> {
        v.iter().filter(|v| v.color[0] == 0.5).collect()
    }

    fn roof_area(v: &[MeshVertex], i: &[u32]) -> f64 {
        i.chunks(3)
            .filter(|t| v[t[0] as usize].color[0] == 0.5)
            .map(|t| {
                let p = |k: usize| v[t[k] as usize].pos;
                let (a, b, c) = (p(0), p(1), p(2));
                (((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])) as f64).abs() / 2.0
            })
            .sum()
    }

    /// Sane: no NaNs, unit normals, every roof vertex between the eaves
    /// and the top, and the roof (seen from above) covering the outline.
    fn check(ring: &[P2], r: &Roof, v: &[MeshVertex], i: &[u32]) {
        assert!(i.iter().all(|&k| (k as usize) < v.len()));
        for x in v {
            assert!(x.pos.iter().chain(&x.normal).all(|c| c.is_finite()));
            let len: f32 = x.normal.iter().map(|c| c * c).sum::<f32>().sqrt();
            assert!((len - 1.0).abs() < 1e-3, "normal {:?}", x.normal);
        }
        for x in roof_verts(v) {
            assert!(
                x.pos[2] >= 6.0 - 1e-3 && x.pos[2] <= 6.0 + r.height_m as f32 + 1e-3,
                "roof vertex at {}",
                x.pos[2]
            );
            assert!(x.normal[2] >= -1e-6 || r.shape == RoofShape::Onion);
        }
        if r.shape != RoofShape::Onion {
            let a = roof_area(v, i);
            assert!(
                (a - area(ring)).abs() < area(ring) * 1e-6,
                "roof covers {a} of {}",
                area(ring)
            );
        }
    }

    /// Watertight at the eaves: every roof triangle edge on the outline
    /// meets the top of a wall there (the wall's top corners include its
    /// ends).
    fn eaves_meet_walls(v: &[MeshVertex], i: &[u32]) {
        let walls: Vec<&[u32]> = i
            .chunks(6)
            .take_while(|q| q.len() == 6 && v[q[0] as usize].color[0] == 1.0)
            .collect();
        let tops: Vec<[f32; 3]> = walls
            .iter()
            .flat_map(|q| [v[q[2] as usize].pos, v[q[5] as usize].pos])
            .collect();
        // Every wall top corner is a roof vertex.
        let roof: Vec<[f32; 3]> = roof_verts(v).iter().map(|x| x.pos).collect();
        for t in tops {
            assert!(
                roof.iter()
                    .any(|r| (0..3).all(|k| (r[k] - t[k]).abs() < 1e-3)),
                "wall top {t:?} is not on the roof"
            );
        }
    }

    #[test]
    fn tags_choose_the_shape_height_and_direction() {
        let ring = rect(20.0, 10.0);
        let (r, top) = plan(
            &tags(&[("roof:shape", "gabled"), ("roof:height", "4")]),
            &ring,
            &[],
            0.0,
            12.0,
            true,
        );
        assert_eq!((r.shape, r.height_m, top), (RoofShape::Gabled, 4.0, 12.0));
        // Ridge along the long (x) side: across is ±y.
        assert!(r.across[1].abs() > 0.99);
        let (r, _) = plan(
            &tags(&[("roof:shape", "gabled"), ("roof:orientation", "across")]),
            &ring,
            &[],
            0.0,
            12.0,
            true,
        );
        assert!(r.across[0].abs() > 0.99);
        // Levels: the roof goes on the walls.
        let (r, top) = plan(
            &tags(&[("roof:shape", "hipped"), ("roof:height", "3")]),
            &ring,
            &[],
            0.0,
            6.0,
            false,
        );
        assert_eq!((r.height_m, top), (3.0, 9.0));
        let (r, top) = plan(
            &tags(&[("roof:shape", "pyramidal"), ("roof:levels", "1")]),
            &ring,
            &[],
            0.0,
            9.0,
            false,
        );
        assert_eq!((r.height_m, top), (3.0, 9.0));
        // A default of about 30° over the 10 m width.
        let (r, top) = plan(
            &tags(&[("roof:shape", "gabled")]),
            &ring,
            &[],
            0.0,
            6.0,
            false,
        );
        assert!((r.height_m - 2.885).abs() < 0.01 && (top - 6.0 - r.height_m).abs() < 1e-9);
        // Skillion facing east.
        let (r, _) = plan(
            &tags(&[("roof:shape", "skillion"), ("roof:direction", "E")]),
            &ring,
            &[],
            0.0,
            6.0,
            true,
        );
        assert!((r.across[0] - 1.0).abs() < 1e-9);
        let (r, _) = plan(
            &tags(&[("roof:shape", "skillion"), ("roof:direction", "180")]),
            &ring,
            &[],
            0.0,
            6.0,
            true,
        );
        assert!((r.across[1] + 1.0).abs() < 1e-9);
        // Flat, unknown, and courtyards.
        for t in [
            tags(&[("roof:shape", "flat")]),
            tags(&[("roof:shape", "spaceship")]),
            tags(&[]),
        ] {
            assert_eq!(plan(&t, &ring, &[], 0.0, 6.0, true).0, Roof::FLAT);
        }
        let hole = vec![[5.0, 4.0], [6.0, 4.0], [6.0, 5.0]];
        assert_eq!(
            plan(
                &tags(&[("roof:shape", "gabled")]),
                &ring,
                &[hole],
                0.0,
                6.0,
                true
            )
            .0,
            Roof::FLAT
        );
    }

    #[test]
    fn a_gabled_roof_has_a_ridge_along_the_middle_and_two_gable_walls() {
        let ring = rect(20.0, 10.0);
        let r = roof(RoofShape::Gabled, [0.0, 1.0], 4.0);
        let (v, i) = mesh(&ring, &r);
        check(&ring, &r, &v, &i);
        eaves_meet_walls(&v, &i);
        // The ridge: roof vertices at the top lie on y = 5.
        let top: Vec<&MeshVertex> = roof_verts(&v)
            .into_iter()
            .filter(|x| x.pos[2] > 9.999)
            .collect();
        assert!(!top.is_empty());
        assert!(top.iter().all(|x| (x.pos[1] - 5.0).abs() < 1e-4));
        // Two slopes of two triangles; four walls, the gable ends split at
        // the ridge into two quads each: six quads.
        assert_eq!(roof_verts(&v).len(), 4 * 3);
        assert_eq!(v.len() - roof_verts(&v).len(), 6 * 4);
        // Slopes face north and south.
        assert!(roof_verts(&v)
            .iter()
            .all(|x| x.normal[0].abs() < 1e-6 && x.normal[1].abs() > 0.1));
    }

    #[test]
    fn a_skillion_slopes_down_toward_its_direction() {
        let ring = rect(20.0, 10.0);
        let r = roof(RoofShape::Skillion, [1.0, 0.0], 2.0);
        let (v, i) = mesh(&ring, &r);
        check(&ring, &r, &v, &i);
        eaves_meet_walls(&v, &i);
        for x in roof_verts(&v) {
            let expect = 8.0 - 2.0 * x.pos[0] / 20.0;
            assert!((x.pos[2] - expect).abs() < 1e-4);
            assert!(x.normal[0] > 0.0, "faces east");
        }
    }

    #[test]
    fn a_hipped_roof_on_a_rectangle_has_a_ridge_and_four_slopes() {
        let ring = rect(20.0, 10.0);
        let r = roof(RoofShape::Hipped, [0.0, 1.0], 5.0);
        let (v, i) = mesh(&ring, &r);
        check(&ring, &r, &v, &i);
        eaves_meet_walls(&v, &i);
        // Walls are flat-topped: four quads.
        assert_eq!(v.len() - roof_verts(&v).len(), 4 * 4);
        let ridge: Vec<[f32; 3]> = roof_verts(&v)
            .iter()
            .filter(|x| x.pos[2] > 10.999)
            .map(|x| x.pos)
            .collect();
        // The ridge runs from (5, 5) to (15, 5).
        assert!(ridge.iter().all(|p| (p[1] - 5.0).abs() < 1e-4));
        let xs = ridge.iter().map(|p| p[0]);
        let (lo, hi) = xs.fold((f32::MAX, f32::MIN), |(a, b), x| (a.min(x), b.max(x)));
        assert!((lo - 5.0).abs() < 1e-4 && (hi - 15.0).abs() < 1e-4);
        // Four slopes facing four ways.
        let mut dirs: Vec<(i32, i32)> = roof_verts(&v)
            .iter()
            .map(|x| {
                (
                    x.normal[0].signum() as i32 * (x.normal[0].abs() > 0.1) as i32,
                    x.normal[1].signum() as i32 * (x.normal[1].abs() > 0.1) as i32,
                )
            })
            .collect();
        dirs.sort();
        dirs.dedup();
        assert_eq!(dirs.len(), 4);
    }

    #[test]
    fn a_half_hipped_roof_has_short_gable_walls() {
        let ring = rect(20.0, 10.0);
        let r = roof(RoofShape::HalfHipped, [0.0, 1.0], 4.0);
        let (v, i) = mesh(&ring, &r);
        check(&ring, &r, &v, &i);
        eaves_meet_walls(&v, &i);
        // The end walls rise to half the roof in the middle.
        let wall_tops: Vec<f32> = v
            .iter()
            .filter(|x| x.color[0] == 1.0)
            .map(|x| x.pos[2])
            .collect();
        let highest = wall_tops.iter().copied().fold(0.0f32, f32::max);
        assert!((highest - 8.0).abs() < 1e-3, "{highest}");
    }

    #[test]
    fn a_mansard_roof_is_steep_then_shallow() {
        let ring = rect(20.0, 10.0);
        let r = roof(RoofShape::Mansard, [0.0, 1.0], 3.0);
        let (v, i) = mesh(&ring, &r);
        check(&ring, &r, &v, &i);
        eaves_meet_walls(&v, &i);
        let steep = roof_verts(&v)
            .iter()
            .map(|x| x.normal[2])
            .fold(1.0f32, f32::min);
        let shallow = roof_verts(&v)
            .iter()
            .map(|x| x.normal[2])
            .fold(0.0f32, f32::max);
        assert!(steep < 0.5 && shallow > 0.9, "{steep} {shallow}");
    }

    #[test]
    fn hip_family_roofs_on_a_nearly_convex_outline_stay_inside_it() {
        // A rectangle with a small notch in one side.
        let ring = vec![
            [0.0, 0.0],
            [20.0, 0.0],
            [20.0, 10.0],
            [11.0, 10.0],
            [10.0, 9.8],
            [9.0, 10.0],
            [0.0, 10.0],
        ];
        for shape in [RoofShape::Hipped, RoofShape::HalfHipped, RoofShape::Mansard] {
            let r = roof(shape, [0.0, 1.0], 4.0);
            let (v, i) = mesh(&ring, &r);
            check(&ring, &r, &v, &i);
            eaves_meet_walls(&v, &i);
        }
    }

    #[test]
    fn a_concave_hipped_outline_falls_back() {
        // An L: star-shaped around its centroid, so a pyramid.
        let l = vec![
            [0.0, 0.0],
            [20.0, 0.0],
            [20.0, 8.0],
            [8.0, 8.0],
            [8.0, 20.0],
            [0.0, 20.0],
        ];
        let (r, _) = plan(&tags(&[("roof:shape", "hipped")]), &l, &[], 0.0, 9.0, true);
        assert_eq!(r.shape, RoofShape::Pyramidal);
        // A long U is not: gabled.
        let u = vec![
            [0.0, 0.0],
            [30.0, 0.0],
            [30.0, 30.0],
            [24.0, 30.0],
            [24.0, 6.0],
            [6.0, 6.0],
            [6.0, 30.0],
            [0.0, 30.0],
        ];
        let (r, _) = plan(&tags(&[("roof:shape", "hipped")]), &u, &[], 0.0, 9.0, true);
        assert_eq!(r.shape, RoofShape::Gabled);
        let (v, i) = mesh(&u, &r);
        check(&u, &r, &v, &i);
        eaves_meet_walls(&v, &i);
    }

    #[test]
    fn gable_family_roofs_cover_a_concave_outline() {
        let l = vec![
            [0.0, 0.0],
            [20.0, 0.0],
            [20.0, 8.0],
            [8.0, 8.0],
            [8.0, 20.0],
            [0.0, 20.0],
        ];
        for shape in [
            RoofShape::Gabled,
            RoofShape::Skillion,
            RoofShape::Saltbox,
            RoofShape::Gambrel,
            RoofShape::Round,
        ] {
            let r = roof(shape, [0.6, 0.8], 4.0);
            let (v, i) = mesh(&l, &r);
            check(&l, &r, &v, &i);
            eaves_meet_walls(&v, &i);
        }
    }

    #[test]
    fn radial_roofs_rise_to_a_point_over_the_middle() {
        let ring = rect(10.0, 10.0);
        let r = roof(RoofShape::Pyramidal, [0.0, 1.0], 5.0);
        let (v, i) = mesh(&ring, &r);
        check(&ring, &r, &v, &i);
        eaves_meet_walls(&v, &i);
        // Four triangles meeting at (5, 5, 11).
        assert_eq!(roof_verts(&v).len(), 4 * 3);
        assert!(roof_verts(&v)
            .iter()
            .filter(|x| x.pos[2] > 10.999)
            .all(|x| (x.pos[0] - 5.0).abs() < 1e-4 && (x.pos[1] - 5.0).abs() < 1e-4));
        // A dome over a 16-gon: smooth, its top at the centre.
        let circle: Vec<P2> = (0..16)
            .map(|k| {
                let a = std::f64::consts::TAU * k as f64 / 16.0;
                [5.0 * a.cos(), 5.0 * a.sin()]
            })
            .collect();
        for shape in [RoofShape::Dome, RoofShape::Onion, RoofShape::Cone] {
            let r = roof(shape, [0.0, 1.0], 5.0);
            let (v, i) = mesh(&circle, &r);
            check(&circle, &r, &v, &i);
            eaves_meet_walls(&v, &i);
        }
        let r = roof(RoofShape::Dome, [0.0, 1.0], 5.0);
        let (v, _) = mesh(&circle, &r);
        let side = roof_verts(&v)
            .into_iter()
            .find(|x| x.pos[2] < 6.001 && x.pos[0] > 4.99)
            .unwrap();
        assert!(
            side.normal[0] > 0.99,
            "a dome's foot faces out: {:?}",
            side.normal
        );
    }

    #[test]
    fn a_tagged_star_shape_needs_its_centroid_inside() {
        let u = vec![
            [0.0, 0.0],
            [30.0, 0.0],
            [30.0, 30.0],
            [24.0, 30.0],
            [24.0, 6.0],
            [6.0, 6.0],
            [6.0, 30.0],
            [0.0, 30.0],
        ];
        assert_eq!(
            plan(&tags(&[("roof:shape", "dome")]), &u, &[], 0.0, 9.0, true).0,
            Roof::FLAT
        );
    }
}
