//! Offscreen GPU rendering for the tilted map, on our own wgpu device.
//!
//! gpui has no hook for custom render passes, so each pass draws into an
//! offscreen texture and is read back as BGRA bytes that gpui paints as an
//! image. Two passes: raster tiles on the ground (opaque, under the vector
//! layers) and extruded buildings, with any LIDAR points among them
//! (transparent around them, over the vector ground features and under
//! labels and markers).

use std::collections::HashMap;
use std::time::Instant;

use wgpu::util::DeviceExt;

use crate::coordinates::Camera;

const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// Most tile textures kept on the GPU; the least recently drawn go first.
const MAX_TILE_TEXTURES: usize = 512;

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct ViewUniform {
    offset_ppm_d: [f32; 4],
    pitch_bearing: [f32; 4],
    half_size_depth: [f32; 4],
    light: [f32; 4],
}

impl ViewUniform {
    /// The projection for a `width`×`height` device-pixel target, of a view
    /// with `camera` at `ppm` pixels per Mercator meter (both in logical
    /// pixels), `scale` device pixels per logical pixel. Vertex positions are
    /// Mercator meters relative to some origin; `offset` is that origin minus
    /// the view centre.
    pub fn new(
        camera: Camera,
        ppm: f64,
        scale: f64,
        width: u32,
        height: u32,
        offset: (f64, f64),
    ) -> Self {
        let d = camera.d * scale;
        // Near matches the CPU projector's depth clamp; far is well past the
        // far edge at the pitch cap (about 2.4 eye distances).
        let (near, far) = (d * 0.02, d * 12.0);
        let a = far / (far - near);
        let b = -near * far / (far - near);
        // From the south-east and above, like the light on paper maps' relief.
        let light = {
            let (x, y, z) = (0.35f64, -0.55, 0.75);
            let n = (x * x + y * y + z * z).sqrt();
            [(x / n) as f32, (y / n) as f32, (z / n) as f32, 0.55]
        };
        Self {
            offset_ppm_d: [
                offset.0 as f32,
                offset.1 as f32,
                (ppm * scale) as f32,
                d as f32,
            ],
            pitch_bearing: [
                camera.sin_p as f32,
                camera.cos_p as f32,
                camera.sin_b as f32,
                camera.cos_b as f32,
            ],
            half_size_depth: [width as f32 * 0.5, height as f32 * 0.5, a as f32, b as f32],
            light,
        }
    }

    /// This projection with vertex positions relative to another origin.
    pub fn with_offset(mut self, offset: (f64, f64)) -> Self {
        self.offset_ppm_d[0] = offset.0 as f32;
        self.offset_ppm_d[1] = offset.1 as f32;
        self
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct TileVertex {
    pos: [f32; 2],
    uv: [f32; 2],
}

/// A building mesh vertex: Mercator meters relative to the mesh origin
/// (height in Mercator meters too), a face normal and a colour.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct MeshVertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub color: [f32; 4],
}

/// A LIDAR point, drawn as one instance: Mercator meters relative to its
/// cloud's origin (height above the ground in Mercator meters too), its
/// radius in Mercator meters in `pos[3]`, and an RGBA colour.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct PointVertex {
    pub pos: [f32; 4],
    pub color: [u8; 4],
}

/// One tile to draw: its texture (BGRA bytes, `size` texels square or not)
/// and where it lies, as Mercator meters relative to the view centre.
pub struct TileQuad<'a> {
    /// Identifies the texture's content (its URL's hash).
    pub key: u64,
    pub bgra: &'a [u8],
    pub size: (u32, u32),
    /// West, south, east, north edges relative to the view centre.
    pub rect: [f64; 4],
    /// The part of the texture to stretch over `rect`: u0, v0, u1, v1
    /// (v grows downward, north at 0).
    pub uv: [f32; 4],
}

/// A rendered pass: tightly packed BGRA rows, and how long it took.
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
    pub gpu_ms: f64,
    pub readback_ms: f64,
}

struct Targets {
    width: u32,
    height: u32,
    msaa: Option<wgpu::TextureView>,
    resolve: wgpu::Texture,
    resolve_view: wgpu::TextureView,
    depth: wgpu::TextureView,
    readback: wgpu::Buffer,
    padded_bytes_per_row: u32,
}

struct TileTexture {
    bind_group: wgpu::BindGroup,
    last_used: u64,
}

struct MeshBuffers {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    count: u32,
}

struct PointBuffer {
    instances: wgpu::Buffer,
    count: u32,
}

pub struct Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    samples: u32,
    uniform_buf: wgpu::Buffer,
    uniform_bg: wgpu::BindGroup,
    /// The view for LIDAR points, whose positions have their own origin.
    point_uniform_buf: wgpu::Buffer,
    point_uniform_bg: wgpu::BindGroup,
    tile_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    tile_pipeline: wgpu::RenderPipeline,
    mesh_pipeline: wgpu::RenderPipeline,
    point_pipeline: wgpu::RenderPipeline,
    targets: Option<Targets>,
    tiles: HashMap<u64, TileTexture>,
    meshes: HashMap<u64, MeshBuffers>,
    points: HashMap<u64, PointBuffer>,
    frame: u64,
}

impl Renderer {
    /// Set up a device. Fails when no GPU adapter is available.
    pub fn new() -> Result<Self, String> {
        pollster::block_on(Self::new_async())
    }

    async fn new_async() -> Result<Self, String> {
        let instance = wgpu::Instance::default();
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                force_fallback_adapter: false,
                compatible_surface: None,
            })
            .await
            .map_err(|e| format!("no GPU adapter: {e}"))?;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("map3d"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::downlevel_defaults()
                    .using_resolution(adapter.limits()),
                experimental_features: wgpu::ExperimentalFeatures::disabled(),
                memory_hints: wgpu::MemoryHints::MemoryUsage,
                trace: wgpu::Trace::Off,
            })
            .await
            .map_err(|e| format!("GPU device: {e}"))?;

        let supports = |format: wgpu::TextureFormat| {
            adapter
                .get_texture_format_features(format)
                .flags
                .sample_count_supported(4)
        };
        let samples = if supports(COLOR_FORMAT) && supports(DEPTH_FORMAT) {
            4
        } else {
            1
        };

        let shader = device.create_shader_module(wgpu::include_wgsl!("shader.wgsl"));

        let uniform_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("view"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let tile_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("tile"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("view"),
            size: std::mem::size_of::<ViewUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let uniform_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("view"),
            layout: &uniform_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buf.as_entire_binding(),
            }],
        });
        let point_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("point-view"),
            size: std::mem::size_of::<ViewUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let point_uniform_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("point-view"),
            layout: &uniform_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: point_uniform_buf.as_entire_binding(),
            }],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("tile"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 8,
            ..Default::default()
        });

        let mesh_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("mesh"),
            bind_group_layouts: &[Some(&uniform_layout)],
            immediate_size: 0,
        });
        let tile_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("tile"),
            bind_group_layouts: &[Some(&uniform_layout), Some(&tile_layout)],
            immediate_size: 0,
        });
        let multisample = wgpu::MultisampleState {
            count: samples,
            ..Default::default()
        };
        let tile_attrs = wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2];
        let mesh_attrs = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x4];
        let pipeline = |label: &str,
                        layout: &wgpu::PipelineLayout,
                        vs: &str,
                        fs: &str,
                        buffer: wgpu::VertexBufferLayout,
                        depth_write: bool,
                        blend: Option<wgpu::BlendState>| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vs),
                    compilation_options: Default::default(),
                    buffers: &[buffer],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: COLOR_FORMAT,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    // Winding is not normalised; walls are lit two-sided.
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(depth_write),
                    depth_compare: Some(if depth_write {
                        wgpu::CompareFunction::LessEqual
                    } else {
                        wgpu::CompareFunction::Always
                    }),
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState::default(),
                }),
                multisample,
                multiview_mask: None,
                cache: None,
            })
        };
        // Tiles are drawn coarse to fine, each over the last: no depth.
        let tile_pipeline = pipeline(
            "tile",
            &tile_pipeline_layout,
            "vs_tile",
            "fs_tile",
            wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<TileVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &tile_attrs,
            },
            false,
            None,
        );
        let mesh_pipeline = pipeline(
            "mesh",
            &mesh_layout,
            "vs_mesh",
            "fs_mesh",
            wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<MeshVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &mesh_attrs,
            },
            true,
            None,
        );
        let point_attrs = wgpu::vertex_attr_array![0 => Float32x4, 1 => Unorm8x4];
        let point_pipeline = pipeline(
            "point",
            &mesh_layout,
            "vs_point",
            "fs_point",
            wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<PointVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &point_attrs,
            },
            true,
            None,
        );

        Ok(Self {
            device,
            queue,
            samples,
            uniform_buf,
            uniform_bg,
            point_uniform_buf,
            point_uniform_bg,
            tile_layout,
            sampler,
            tile_pipeline,
            mesh_pipeline,
            point_pipeline,
            targets: None,
            tiles: HashMap::new(),
            meshes: HashMap::new(),
            points: HashMap::new(),
            frame: 0,
        })
    }

    fn ensure_targets(&mut self, width: u32, height: u32) {
        if self
            .targets
            .as_ref()
            .is_some_and(|t| t.width == width && t.height == height)
        {
            return;
        }
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let texture = |label: &str, format, samples, usage| {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size,
                mip_level_count: 1,
                sample_count: samples,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let resolve = texture(
            "color",
            COLOR_FORMAT,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        );
        let msaa = (self.samples > 1).then(|| {
            texture(
                "color-msaa",
                COLOR_FORMAT,
                self.samples,
                wgpu::TextureUsages::RENDER_ATTACHMENT,
            )
            .create_view(&Default::default())
        });
        let depth = texture(
            "depth",
            DEPTH_FORMAT,
            self.samples,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        )
        .create_view(&Default::default());
        let padded_bytes_per_row = (width * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
            * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: (padded_bytes_per_row * height) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let resolve_view = resolve.create_view(&Default::default());
        self.targets = Some(Targets {
            width,
            height,
            msaa,
            resolve,
            resolve_view,
            depth,
            readback,
            padded_bytes_per_row,
        });
    }

    /// Upload a tile's texture with a full mip chain, unless it is there.
    fn ensure_tile(&mut self, quad: &TileQuad) {
        if let Some(t) = self.tiles.get_mut(&quad.key) {
            t.last_used = self.frame;
            return;
        }
        if self.tiles.len() >= MAX_TILE_TEXTURES {
            let mut by_age: Vec<(u64, u64)> =
                self.tiles.iter().map(|(k, t)| (t.last_used, *k)).collect();
            by_age.sort_unstable();
            for (_, k) in by_age.iter().take(MAX_TILE_TEXTURES / 4) {
                self.tiles.remove(k);
            }
        }
        let levels = mip_chain(quad.bgra, quad.size.0, quad.size.1);
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("tile"),
            size: wgpu::Extent3d {
                width: quad.size.0,
                height: quad.size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: levels.len() as u32,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Bgra8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        for (level, (w, h, data)) in levels.iter().enumerate() {
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: level as u32,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w * 4),
                    rows_per_image: Some(*h),
                },
                wgpu::Extent3d {
                    width: *w,
                    height: *h,
                    depth_or_array_layers: 1,
                },
            );
        }
        let view = texture.create_view(&Default::default());
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("tile"),
            layout: &self.tile_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        self.tiles.insert(
            quad.key,
            TileTexture {
                bind_group,
                last_used: self.frame,
            },
        );
    }

    /// Whether the building mesh `key` is on the GPU.
    pub fn has_mesh(&self, key: u64) -> bool {
        self.meshes.contains_key(&key)
    }

    /// Put a building mesh on the GPU under `key`.
    pub fn upload_mesh(&mut self, key: u64, vertices: &[MeshVertex], indices: &[u32]) {
        if indices.is_empty() {
            self.meshes.remove(&key);
            return;
        }
        let buffer = |label: &str, contents: &[u8], usage| {
            self.device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some(label),
                    contents,
                    usage,
                })
        };
        self.meshes.insert(
            key,
            MeshBuffers {
                vertices: buffer(
                    "mesh-vertices",
                    bytemuck::cast_slice(vertices),
                    wgpu::BufferUsages::VERTEX,
                ),
                indices: buffer(
                    "mesh-indices",
                    bytemuck::cast_slice(indices),
                    wgpu::BufferUsages::INDEX,
                ),
                count: indices.len() as u32,
            },
        );
    }

    /// Drop the building mesh `key`.
    pub fn remove_mesh(&mut self, key: u64) {
        self.meshes.remove(&key);
    }

    /// Put a cloud of LIDAR points on the GPU under `key`.
    pub fn upload_points(&mut self, key: u64, points: &[PointVertex]) {
        if points.is_empty() {
            self.points.remove(&key);
            return;
        }
        let instances = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("points"),
                contents: bytemuck::cast_slice(points),
                usage: wgpu::BufferUsages::VERTEX,
            });
        self.points.insert(
            key,
            PointBuffer {
                instances,
                count: points.len() as u32,
            },
        );
    }

    /// Drop the LIDAR points `key`.
    pub fn remove_points(&mut self, key: u64) {
        self.points.remove(&key);
    }

    /// Draw `quads` in order (later over earlier) on `clear`, and read back.
    pub fn render_tiles(
        &mut self,
        view: ViewUniform,
        width: u32,
        height: u32,
        clear: [f64; 4],
        quads: &[TileQuad],
    ) -> Result<Frame, String> {
        self.frame += 1;
        for q in quads {
            self.ensure_tile(q);
        }
        let mut vertices: Vec<TileVertex> = Vec::with_capacity(quads.len() * 6);
        for q in quads {
            let [w, s, e, n] = q.rect.map(|v| v as f32);
            let [u0, v0, u1, v1] = q.uv;
            let nw = TileVertex {
                pos: [w, n],
                uv: [u0, v0],
            };
            let ne = TileVertex {
                pos: [e, n],
                uv: [u1, v0],
            };
            let se = TileVertex {
                pos: [e, s],
                uv: [u1, v1],
            };
            let sw = TileVertex {
                pos: [w, s],
                uv: [u0, v1],
            };
            vertices.extend_from_slice(&[nw, ne, se, nw, se, sw]);
        }
        let buffer = (!vertices.is_empty()).then(|| {
            self.device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("tile-quads"),
                    contents: bytemuck::cast_slice(&vertices),
                    usage: wgpu::BufferUsages::VERTEX,
                })
        });
        self.draw(view, width, height, clear, |pass, s| {
            let Some(buffer) = &buffer else { return };
            pass.set_pipeline(&s.tile_pipeline);
            pass.set_vertex_buffer(0, buffer.slice(..));
            for (i, q) in quads.iter().enumerate() {
                if let Some(t) = s.tiles.get(&q.key) {
                    pass.set_bind_group(1, &t.bind_group, &[]);
                    let first = (i * 6) as u32;
                    pass.draw(first..first + 6, 0..1);
                }
            }
        })
    }

    /// Draw the building meshes `keys` on a transparent background. All
    /// meshes share one origin; `view` carries its offset from the centre.
    /// `points`, if any, are LIDAR clouds drawn among them (sharing the depth
    /// buffer), with their own origin in their view.
    pub fn render_meshes(
        &mut self,
        view: ViewUniform,
        width: u32,
        height: u32,
        keys: &[u64],
        points: Option<(ViewUniform, &[u64])>,
    ) -> Result<Frame, String> {
        self.frame += 1;
        if let Some((point_view, _)) = &points {
            self.queue
                .write_buffer(&self.point_uniform_buf, 0, bytemuck::bytes_of(point_view));
        }
        self.draw(view, width, height, [0.0; 4], |pass, s| {
            pass.set_pipeline(&s.mesh_pipeline);
            for key in keys {
                if let Some(m) = s.meshes.get(key) {
                    pass.set_vertex_buffer(0, m.vertices.slice(..));
                    pass.set_index_buffer(m.indices.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..m.count, 0, 0..1);
                }
            }
            let Some((_, point_keys)) = points else {
                return;
            };
            pass.set_pipeline(&s.point_pipeline);
            pass.set_bind_group(0, &s.point_uniform_bg, &[]);
            for key in point_keys {
                if let Some(p) = s.points.get(key) {
                    pass.set_vertex_buffer(0, p.instances.slice(..));
                    pass.draw(0..6, 0..p.count);
                }
            }
        })
    }

    /// One render pass into the shared targets, then a blocking readback.
    /// `record` draws into the pass, with the renderer for its resources.
    fn draw(
        &mut self,
        view: ViewUniform,
        width: u32,
        height: u32,
        clear: [f64; 4],
        record: impl FnOnce(&mut wgpu::RenderPass, &Self),
    ) -> Result<Frame, String> {
        let (width, height) = (width.max(1), height.max(1));
        self.ensure_targets(width, height);
        self.draw_into_targets(view, width, height, clear, record)
    }

    fn draw_into_targets(
        &self,
        view: ViewUniform,
        width: u32,
        height: u32,
        clear: [f64; 4],
        record: impl FnOnce(&mut wgpu::RenderPass, &Self),
    ) -> Result<Frame, String> {
        let start = Instant::now();
        self.queue
            .write_buffer(&self.uniform_buf, 0, bytemuck::bytes_of(&view));
        let targets = self.targets.as_ref().expect("ensured above");
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        {
            let (color_view, resolve_target) = match &targets.msaa {
                Some(msaa) => (msaa, Some(&targets.resolve_view)),
                None => (&targets.resolve_view, None),
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("map3d"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: color_view,
                    depth_slice: None,
                    resolve_target,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: clear[0],
                            g: clear[1],
                            b: clear[2],
                            a: clear[3],
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &targets.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &self.uniform_bg, &[]);
            record(&mut pass, self);
        }
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &targets.resolve,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &targets.readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(targets.padded_bytes_per_row),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit(Some(encoder.finish()));

        let slice = targets.readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|e| format!("GPU poll: {e}"))?;
        rx.recv()
            .map_err(|e| format!("GPU readback: {e}"))?
            .map_err(|e| format!("GPU readback: {e}"))?;
        let gpu_ms = start.elapsed().as_secs_f64() * 1000.0;
        let copy_start = Instant::now();
        let row = (width * 4) as usize;
        let mut bgra = Vec::with_capacity(row * height as usize);
        {
            let mapped = slice.get_mapped_range();
            if targets.padded_bytes_per_row as usize == row {
                bgra.extend_from_slice(&mapped[..row * height as usize]);
            } else {
                for y in 0..height as usize {
                    let start = y * targets.padded_bytes_per_row as usize;
                    bgra.extend_from_slice(&mapped[start..start + row]);
                }
            }
        }
        targets.readback.unmap();
        Ok(Frame {
            width,
            height,
            bgra,
            gpu_ms,
            readback_ms: copy_start.elapsed().as_secs_f64() * 1000.0,
        })
    }
}

/// `bgra` (`w`×`h`) and its box-filtered halvings down to 1×1.
fn mip_chain(bgra: &[u8], w: u32, h: u32) -> Vec<(u32, u32, Vec<u8>)> {
    let mut levels = vec![(w, h, bgra.to_vec())];
    let (mut w, mut h) = (w, h);
    while w > 1 || h > 1 {
        let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
        let prev = &levels.last().expect("level 0 pushed").2;
        let mut next = vec![0u8; (nw * nh * 4) as usize];
        for y in 0..nh {
            for x in 0..nw {
                for c in 0..4 {
                    let mut sum = 0u32;
                    for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                        let sx = (x * 2 + dx).min(w - 1);
                        let sy = (y * 2 + dy).min(h - 1);
                        sum += prev[((sy * w + sx) * 4 + c) as usize] as u32;
                    }
                    next[((y * nw + x) * 4 + c) as usize] = (sum / 4) as u8;
                }
            }
        }
        levels.push((nw, nh, next));
        (w, h) = (nw, nh);
    }
    levels
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mip_chain_halves_to_one_texel_and_averages() {
        let px = [10u8, 20, 30, 255];
        let bgra: Vec<u8> = px.iter().copied().cycle().take(4 * 4 * 4).collect();
        let levels = mip_chain(&bgra, 4, 4);
        assert_eq!(
            levels.iter().map(|l| (l.0, l.1)).collect::<Vec<_>>(),
            vec![(4, 4), (2, 2), (1, 1)]
        );
        assert_eq!(levels[2].2, px.to_vec());
    }

    /// Draws one quad and checks it lands where the CPU projector puts it.
    /// Skipped (passes) on machines without a usable GPU.
    #[test]
    fn a_tile_quad_lands_where_the_cpu_projection_puts_it() {
        let Ok(mut r) = Renderer::new() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let cam = Camera::new(45.0, 20.0, 200.0);
        let ppm = 0.5;
        let view = ViewUniform::new(cam, ppm, 1.0, 300, 200, (0.0, 0.0));
        let red = [0u8, 0, 255, 255]; // BGRA
        let tex: Vec<u8> = red.iter().copied().cycle().take(2 * 2 * 4).collect();
        let quad = TileQuad {
            key: 1,
            bgra: &tex,
            size: (2, 2),
            rect: [-40.0, -20.0, 40.0, 60.0],
            uv: [0.0, 0.0, 1.0, 1.0],
        };
        let frame = r
            .render_tiles(view, 300, 200, [0.0, 0.0, 0.0, 1.0], &[quad])
            .unwrap();
        // The quad's centre (0, 20) m on screen, by the CPU camera.
        let (u, v, _) = cam.project(0.0, 20.0 * ppm, 0.0);
        let (x, y) = ((150.0 + u) as usize, (100.0 - v) as usize);
        let at = |x: usize, y: usize| {
            let i = (y * 300 + x) * 4;
            frame.bgra[i..i + 4].to_vec()
        };
        assert_eq!(at(x, y), red.to_vec(), "inside the quad");
        assert_eq!(at(2, 2)[2], 0, "the corner is clear");
    }
}
