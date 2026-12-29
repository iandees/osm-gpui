// The tilted map's GPU passes: raster tiles on the ground, and extruded
// buildings with LIDAR points among them. `project` is
// `coordinates::Camera::project` in clip space, so what is drawn here lines
// up with what gpui draws from the CPU projector.

struct View {
    // Mercator offset added to vertex positions (meters), pixels per Mercator
    // meter at the view centre, eye-to-centre distance (pixels).
    offset_ppm_d: vec4<f32>,
    // sin/cos of pitch, sin/cos of bearing.
    pitch_bearing: vec4<f32>,
    // Half viewport size (pixels), then depth mapping z = a + b / depth.
    half_size_depth: vec4<f32>,
    // Direction toward the light (x east, y north, z up), ambient in w.
    light: vec4<f32>,
};

@group(0) @binding(0) var<uniform> view: View;

fn project(p: vec3<f32>) -> vec4<f32> {
    let ppm = view.offset_ppm_d.z;
    let d = view.offset_ppm_d.w;
    let g = (p.xy + view.offset_ppm_d.xy) * ppm;
    let z = p.z * ppm;
    let sp = view.pitch_bearing.x;
    let cp = view.pitch_bearing.y;
    let sb = view.pitch_bearing.z;
    let cb = view.pitch_bearing.w;
    let rx = g.x * cb - g.y * sb;
    let ry = g.x * sb + g.y * cb;
    let depth = d + ry * sp - z * cp;
    let yc = ry * cp + z * sp;
    let hw = view.half_size_depth.x;
    let hh = view.half_size_depth.y;
    let a = view.half_size_depth.z;
    let b = view.half_size_depth.w;
    return vec4<f32>(rx * d / hw, yc * d / hh, a * depth + b, depth);
}

// ---- Tiles ----

struct TileOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_tile(@location(0) pos: vec2<f32>, @location(1) uv: vec2<f32>) -> TileOut {
    var out: TileOut;
    out.clip = project(vec3<f32>(pos, 0.0));
    out.uv = uv;
    return out;
}

@group(1) @binding(0) var tile_tex: texture_2d<f32>;
@group(1) @binding(1) var tile_sampler: sampler;

@fragment
fn fs_tile(in: TileOut) -> @location(0) vec4<f32> {
    // Textures hold gpui's BGRA bytes in a BGRA texture, so this is RGBA.
    return textureSample(tile_tex, tile_sampler, in.uv);
}

// ---- Buildings ----

struct MeshOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) color: vec4<f32>,
};

@vertex
fn vs_mesh(
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec4<f32>,
) -> MeshOut {
    var out: MeshOut;
    out.clip = project(pos);
    out.normal = normal;
    out.color = color;
    return out;
}

// ---- LIDAR points ----

struct PointOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec4<f32>,
    @location(1) corner: vec2<f32>,
};

// One instance per point: position in Mercator meters relative to the
// cloud's origin in xyz, its radius (Mercator meters) in w. Six vertices make the
// square facing the eye that the fragment stage rounds off.
@vertex
fn vs_point(
    @builtin(vertex_index) vi: u32,
    @location(0) pos: vec4<f32>,
    @location(1) color: vec4<f32>,
) -> PointOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(1.0, -1.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, 1.0),
    );
    let c = corners[vi];
    var clip = project(pos.xyz);
    let ppm = view.offset_ppm_d.z;
    let d = view.offset_ppm_d.w;
    let depth = clip.w;
    // The point's size on screen, kept between one and a few device pixels
    // so far points stay visible and near ones do not blot out the roof.
    let r_px = clamp(pos.w * ppm * d / depth, 1.0, 3.5);
    clip.x += c.x * r_px / view.half_size_depth.x * depth;
    clip.y += c.y * r_px / view.half_size_depth.y * depth;
    // Pulled half a metre toward the eye so points lying on a roof are drawn
    // over it rather than fighting its faces for depth.
    let biased = max(depth - 0.5 * ppm, depth * 0.5);
    clip.z = (view.half_size_depth.z * biased + view.half_size_depth.w) * depth / biased;
    var out: PointOut;
    out.clip = clip;
    out.color = color;
    out.corner = c;
    return out;
}

@fragment
fn fs_point(in: PointOut) -> @location(0) vec4<f32> {
    let r2 = dot(in.corner, in.corner);
    if r2 > 1.0 {
        discard;
    }
    // A little darker toward the rim, so dense clusters keep some texture.
    return vec4<f32>(in.color.rgb * (1.0 - 0.3 * r2), 1.0);
}

@fragment
fn fs_mesh(in: MeshOut) -> @location(0) vec4<f32> {
    let n = normalize(in.normal);
    let diffuse = abs(dot(n, view.light.xyz));
    let shade = view.light.w + (1.0 - view.light.w) * diffuse;
    // Premultiplied: the pass is cleared to transparent and composited over
    // the map.
    let rgb = in.color.rgb * shade * in.color.a;
    return vec4<f32>(rgb, in.color.a);
}
