//! GPU capture: the six axis views of every probe rendered into a world-position / albedo / normal G-buffer at the
//! engine extract's sample grid, then folded on the GPU (`reduce.wgsl`) into the bake's surfel table and each probe's
//! link table; the CPU reads back the tables, the tiles' octant sums and the few runs the tables could not hold.

use crate::world::{TEXTURE_EDGE, Vertex, World};
use anyhow::{Context, Result};
use glam::Vec3;
use wgpu::util::DeviceExt;

/// The engine capture the in-game bake ran at (render 512x288, stride 16 -> 2, 256x144 samples).
pub const SOURCE: [u32; 2] = [512, 288];
pub const STRIDE: u32 = 2;
pub const GRID: [u32; 2] = [SOURCE[0] / STRIDE, SOURCE[1] / STRIDE];
pub const PIXELS: usize = (GRID[0] * GRID[1]) as usize;
const VIEWS: usize = 6;
const TILE: u32 = 16;
pub const TILES_PER_VIEW: usize = ((GRID[0] / TILE) * (GRID[1] / TILE)) as usize;
pub const TILES_PER_PROBE: usize = VIEWS * TILES_PER_VIEW;
const UNIFORM_STRIDE: u64 = 256;
/// `reduce.wgsl` table geometry: slots of the bake's surfel table, slots of each probe's link table (more than
/// twice the cells a probe can see), the words of a slot, and the cells a probe's compacted link list can hold.
const GRID_SLOTS: u64 = 1 << 21;
const LINK_SLOTS: u64 = 1 << 19;
const GRID_STRIDE: usize = 20;
const LINK_STRIDE: usize = 9;
const MAX_CELLS: u64 = (VIEWS * PIXELS) as u64;
pub const POSITION_SCALE: f64 = 65536.0;
pub const NORMAL_SCALE: f64 = 4_194_304.0;
pub const LINK_SCALE: f64 = 137_438_953_472.0;
const FAR: f32 = 200_000.0;
const FORMATS: [wgpu::TextureFormat; 3] =
    [wgpu::TextureFormat::Rgba32Float, wgpu::TextureFormat::Rgba8Unorm, wgpu::TextureFormat::Rgba16Float];

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct CameraUniform {
    eye: [f32; 4],
    /// w: tan of the horizontal half-FOV.
    right: [f32; 4],
    /// w: tan of the vertical half-FOV.
    up: [f32; 4],
    /// w: near plane.
    forward: [f32; 4],
    jitter: [f32; 4],
}

/// `reduce.wgsl` `TileStats`: one 16x16 tile of one view.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct TileStats {
    /// Per octant: sky solid angle, surfel solid angle, distance x solid angle, distance^2 x solid angle.
    pub octant: [[f32; 4]; 8],
    pub accepted: u32,
    pub rejected: u32,
    pub sky: u32,
    pub count: u32,
    pub base: u32,
    pub pad: [u32; 3],
}

/// `reduce.wgsl` `Entry`: one (cell, facing) run of a tile.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Entry {
    pub key: [i32; 4],
    pub albedo: [u32; 3],
    pub samples: u32,
    /// Summed positions relative to the cell origin (`key * cell size`).
    pub position: [f32; 4],
    pub normal: [f32; 4],
    /// Link weight and direction x weight of the facing-free cell (zero on all but its first entry).
    pub link: [f32; 4],
}

/// How a table packs a cell into a 31-bit key: offsets from `base` in `bits` per axis (`reduce.wgsl` `pack`).
/// Cells outside it fold on the CPU.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyLayout {
    pub base: [i32; 3],
    pub bits: [u32; 3],
}

impl KeyLayout {
    /// The layout covering cells `lo..=hi` in at most `budget` bits; the top of the largest axes is cut to fit.
    pub fn new(lo: [i32; 3], hi: [i32; 3], budget: u32) -> Self {
        let mut bits: [u32; 3] = std::array::from_fn(|a| 32 - ((hi[a] - lo[a]).max(0) as u32).leading_zeros());
        while bits.iter().sum::<u32>() > budget {
            let widest = (0..3).max_by_key(|&a| (bits[a], std::cmp::Reverse(a))).unwrap_or(0);
            bits[widest] -= 1;
        }
        Self { base: lo, bits }
    }

    /// The cell and the bits above it of a stored key (stored + 1).
    pub fn unpack(&self, stored: u32) -> ([i32; 3], u32) {
        let mut v = stored - 1;
        let cell = std::array::from_fn(|a| {
            let d = v & ((1u32 << self.bits[a]) - 1);
            v >>= self.bits[a];
            self.base[a] + d as i32
        });
        (cell, v)
    }
}

/// The per-scene table setup: the link and surfel key layouts and, for an exterior block, the surfel cells
/// (x0, y0, x1, y1) it keeps.
#[derive(Clone, Copy, Debug)]
pub struct Merge {
    pub links: KeyLayout,
    pub grid: KeyLayout,
    pub keep: Option<[i32; 4]>,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct MergeUniform {
    link_base: [i32; 4],
    link_bits: [u32; 4],
    grid_base: [i32; 4],
    grid_bits: [u32; 4],
    keep: [i32; 4],
    keep_on: [u32; 4],
}

/// A 64-bit two's-complement sum the GPU kept as (lo, hi) words.
fn wide(words: &[u32]) -> f64 {
    ((u64::from(words[1]) << 32 | u64::from(words[0])) as i64) as f64
}

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct LinkCell {
    pub key: u32,
    words: [u32; 8],
}

impl LinkCell {
    pub fn weight(&self) -> f64 {
        wide(&self.words[0..2]) / LINK_SCALE
    }

    pub fn direction(&self) -> [f64; 3] {
        std::array::from_fn(|c| wide(&self.words[2 + c * 2..4 + c * 2]) / LINK_SCALE)
    }
}

/// One occupied surfel slot: samples, then the position (relative to the cell origin), normal and albedo-byte
/// sums.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct GridCell {
    pub key: u32,
    pub samples: u32,
    words: [u32; 18],
}

impl GridCell {
    pub fn position(&self) -> [f64; 3] {
        std::array::from_fn(|c| wide(&self.words[c * 2..c * 2 + 2]) / POSITION_SCALE)
    }

    pub fn normal(&self) -> [f64; 3] {
        std::array::from_fn(|c| wide(&self.words[6 + c * 2..8 + c * 2]) / NORMAL_SCALE)
    }

    pub fn albedo_bytes(&self) -> [f64; 3] {
        std::array::from_fn(|c| wide(&self.words[12 + c * 2..14 + c * 2]))
    }
}

const _: () = assert!(std::mem::size_of::<LinkCell>() == LINK_STRIDE * 4);
const _: () = assert!(std::mem::size_of::<GridCell>() == GRID_STRIDE * 4);

/// One view's camera basis: engine yaw/pitch to forward/right/up.
#[derive(Clone, Copy)]
pub struct Basis {
    pub forward: Vec3,
    pub right: Vec3,
    pub up: Vec3,
}

pub fn basis(yaw: f32, pitch: f32) -> Basis {
    let forward = Vec3::new(yaw.sin() * pitch.cos(), yaw.cos() * pitch.cos(), -pitch.sin());
    let right = Vec3::new(yaw.cos(), -yaw.sin(), 0.0);
    Basis { forward, right, up: right.cross(forward) }
}

/// The engine sample point of slot (x, y) in NDC: pixel `slot * stride + stride / 2` of the source, centre.
pub fn sample_ndc(x: u32, y: u32) -> [f32; 2] {
    let px = (x * STRIDE + STRIDE / 2) as f32 + 0.5;
    let py = (y * STRIDE + STRIDE / 2) as f32 + 0.5;
    [px / SOURCE[0] as f32 * 2.0 - 1.0, 1.0 - py / SOURCE[1] as f32 * 2.0]
}

/// `SurfelExtractCS` ray and solid angle of a slot, in camera space (x right, y up, z forward).
pub struct SlotRays {
    pub dir: Vec<[f32; 3]>,
    pub solid_angle: Vec<f32>,
}

pub fn slot_rays(tan_h: f32, tan_v: f32) -> SlotRays {
    let ray = |ndc: [f32; 2]| Vec3::new(ndc[0] * tan_h, ndc[1] * tan_v, 1.0).normalize();
    let step = [2.0 * STRIDE as f32 / SOURCE[0] as f32, 2.0 * STRIDE as f32 / SOURCE[1] as f32];
    let mut out = SlotRays { dir: Vec::with_capacity(PIXELS), solid_angle: Vec::with_capacity(PIXELS) };
    for y in 0..GRID[1] {
        for x in 0..GRID[0] {
            let ndc = sample_ndc(x, y);
            let c = ray(ndc);
            let u = ray([ndc[0] + step[0], ndc[1]]);
            let v = ray([ndc[0], ndc[1] + step[1]]);
            out.dir.push(c.to_array());
            out.solid_angle.push((u - c).cross(v - c).length());
        }
    }
    out
}

fn mip_chain(rgba: &[u8], edge: u32) -> Vec<Vec<u8>> {
    let mut levels = vec![rgba.to_vec()];
    let mut size = edge;
    while size > 1 {
        let prev = levels.last().unwrap();
        let half = size / 2;
        let mut next = vec![0u8; (half * half * 4) as usize];
        for y in 0..half {
            for x in 0..half {
                for ch in 0..4 {
                    let at = |dx: u32, dy: u32| prev[(((y * 2 + dy) * size + x * 2 + dx) * 4 + ch) as usize];
                    let texels = [at(0, 0), at(1, 0), at(0, 1), at(1, 1)];
                    next[((y * half + x) * 4 + ch) as usize] =
                        (texels.iter().map(|&t| u32::from(t)).sum::<u32>() as f32 / 4.0).round() as u8;
                }
            }
        }
        levels.push(next);
        size = half;
    }
    levels
}

pub struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pub adapter: String,
    max_layers: u32,
    scene_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    pipelines: [Option<(wgpu::RenderPipeline, wgpu::RenderPipeline)>; 2],
    reduce: wgpu::ComputePipeline,
    reduce_group: wgpu::BindGroup,
    compact: wgpu::ComputePipeline,
    compact_group: wgpu::BindGroup,
    merge: wgpu::Buffer,
    grid: wgpu::Buffer,
    links: wgpu::Buffer,
    link_out: wgpu::Buffer,
    link_counts: wgpu::Buffer,
    link_out_staging: wgpu::Buffer,
    link_counts_staging: wgpu::Buffer,
    uniforms: wgpu::Buffer,
    views: wgpu::Buffer,
    layer_views: Vec<[wgpu::TextureView; 3]>,
    depth: wgpu::TextureView,
    stats: wgpu::Buffer,
    entries: wgpu::Buffer,
    counter: wgpu::Buffer,
    stats_staging: wgpu::Buffer,
    entries_staging: wgpu::Buffer,
    batch: usize,
    tan_h: f32,
    tan_v: f32,
    near: f32,
}

pub struct GpuScene {
    bind_group: wgpu::BindGroup,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    index_count: u32,
    two_sided_start: u32,
    front_ccw: bool,
}

impl Gpu {
    pub fn new(tan_h: f32, near: f32, batch: usize) -> Result<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .context("no GPU adapter")?;
        let limits = adapter.limits();
        let info = adapter.get_info();
        let views_per_batch = (batch * VIEWS) as u64;
        let max_entries = views_per_batch * PIXELS as u64;
        let entries_size = max_entries * std::mem::size_of::<Entry>() as u64;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("transport bake"),
            required_limits: wgpu::Limits {
                max_texture_array_layers: limits.max_texture_array_layers,
                max_buffer_size: limits.max_buffer_size,
                max_storage_buffer_binding_size: limits.max_storage_buffer_binding_size,
                max_compute_workgroup_storage_size: limits.max_compute_workgroup_storage_size,
                ..wgpu::Limits::default()
            },
            ..Default::default()
        }))?;
        let links_size = batch as u64 * LINK_SLOTS * (LINK_STRIDE * 4) as u64;
        let grid_size = GRID_SLOTS * (GRID_STRIDE * 4) as u64;
        let link_out_size = batch as u64 * MAX_CELLS * (LINK_STRIDE * 4) as u64;
        for (what, size) in [("entry", entries_size), ("link table", links_size), ("surfel table", grid_size), ("link list", link_out_size)] {
            anyhow::ensure!(
                size <= u64::from(limits.max_storage_buffer_binding_size).min(limits.max_buffer_size),
                "batch {batch} needs a {size}-byte {what} buffer, over the adapter's binding limit"
            );
        }

        let scene_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("gbuffer"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(std::mem::size_of::<CameraUniform>() as u64),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("cameras"),
            size: UNIFORM_STRIDE * views_per_batch,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let layers = views_per_batch as u32;
        let target = |format, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some("gbuffer target"),
                size: wgpu::Extent3d { width: GRID[0], height: GRID[1], depth_or_array_layers: layers },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let targets = FORMATS.map(|f| target(f, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING));
        let layer_views = (0..layers)
            .map(|layer| {
                targets.each_ref().map(|t| {
                    t.create_view(&wgpu::TextureViewDescriptor {
                        dimension: Some(wgpu::TextureViewDimension::D2),
                        base_array_layer: layer,
                        array_layer_count: Some(1),
                        ..Default::default()
                    })
                })
            })
            .collect();
        let depth = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("depth"),
                size: wgpu::Extent3d { width: GRID[0], height: GRID[1], depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Depth32Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&Default::default());

        let aspect = SOURCE[1] as f32 / SOURCE[0] as f32;
        let tan_v = tan_h * aspect;
        let rays = slot_rays(tan_h, tan_v);
        let slot_data: Vec<[f32; 4]> =
            rays.dir.iter().zip(&rays.solid_angle).map(|(d, &s)| [d[0], d[1], d[2], s]).collect();
        let slots = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("slots"),
            contents: bytemuck::cast_slice(&slot_data),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let storage = |label, size, extra| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: wgpu::BufferUsages::STORAGE | extra,
                mapped_at_creation: false,
            })
        };
        let stats_size = views_per_batch * TILES_PER_VIEW as u64 * std::mem::size_of::<TileStats>() as u64;
        let views = storage("views", views_per_batch * 64, wgpu::BufferUsages::COPY_DST);
        let stats = storage("tile stats", stats_size, wgpu::BufferUsages::COPY_SRC);
        let entries = storage("entries", entries_size, wgpu::BufferUsages::COPY_SRC);
        let counter = storage("entry counter", 4, wgpu::BufferUsages::COPY_DST);
        let staging = |label, size| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let stats_staging = staging("stats readback", stats_size);
        let entries_staging = staging("entries readback", entries_size);
        let merge = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("merge"),
            size: std::mem::size_of::<MergeUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let grid = storage("surfel table", grid_size, wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC);
        let links = storage("link tables", links_size, wgpu::BufferUsages::COPY_DST);
        let link_out = storage("link lists", link_out_size, wgpu::BufferUsages::COPY_SRC);
        let link_counts = storage("link counts", batch as u64 * 4, wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC);
        let link_out_staging = staging("link lists readback", link_out_size);
        let link_counts_staging = staging("link counts readback", batch as u64 * 4);

        let reduce_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("reduce"),
            source: wgpu::ShaderSource::Wgsl(include_str!("reduce.wgsl").into()),
        });
        let reduce = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("reduce"),
            layout: None,
            module: &reduce_module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let array_views = targets.each_ref().map(|t| {
            t.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2Array),
                ..Default::default()
            })
        });
        let reduce_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("reduce"),
            layout: &reduce.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&array_views[0]) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&array_views[1]) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&array_views[2]) },
                wgpu::BindGroupEntry { binding: 3, resource: slots.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 4, resource: views.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 5, resource: stats.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 6, resource: entries.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 7, resource: counter.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 8, resource: merge.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 9, resource: grid.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 10, resource: links.as_entire_binding() },
            ],
        });
        let compact = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("compact links"),
            layout: None,
            module: &reduce_module,
            entry_point: Some("compact_links"),
            compilation_options: Default::default(),
            cache: None,
        });
        let compact_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("compact links"),
            layout: &compact.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 8, resource: merge.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 10, resource: links.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 11, resource: link_out.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 12, resource: link_counts.as_entire_binding() },
            ],
        });

        Ok(Self {
            device,
            queue,
            adapter: format!("{} ({:?})", info.name, info.backend),
            max_layers: limits.max_texture_array_layers,
            scene_layout,
            sampler,
            pipelines: [None, None],
            reduce,
            reduce_group,
            compact,
            compact_group,
            merge,
            grid,
            links,
            link_out,
            link_counts,
            link_out_staging,
            link_counts_staging,
            uniforms,
            views,
            layer_views,
            depth,
            stats,
            entries,
            counter,
            stats_staging,
            entries_staging,
            batch,
            tan_h,
            tan_v,
            near,
        })
    }

    fn render_pipelines(&self, front_ccw: bool) -> (wgpu::RenderPipeline, wgpu::RenderPipeline) {
        let layout = self.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("gbuffer"),
            bind_group_layouts: &[Some(&self.scene_layout)],
            immediate_size: 0,
        });
        let module = self.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("gbuffer"),
            source: wgpu::ShaderSource::Wgsl(include_str!("gbuffer.wgsl").into()),
        });
        let attributes =
            wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2, 3 => Unorm8x4, 4 => Uint32, 5 => Uint32];
        let pipeline = |cull: Option<wgpu::Face>| {
            self.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("gbuffer"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<Vertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &attributes,
                    })],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs_main"),
                    compilation_options: Default::default(),
                    targets: &FORMATS
                        .map(|format| Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })),
                }),
                primitive: wgpu::PrimitiveState {
                    front_face: if front_ccw { wgpu::FrontFace::Ccw } else { wgpu::FrontFace::Cw },
                    cull_mode: cull,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth32Float,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Less),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        (pipeline(Some(wgpu::Face::Back)), pipeline(None))
    }

    pub fn upload(&mut self, world: &World) -> Result<GpuScene> {
        let layers = world.layers.len() as u32;
        anyhow::ensure!(layers <= self.max_layers, "{layers} diffuse textures exceed the adapter's {} array layers", self.max_layers);
        let front_ccw = world.ccw_agreement >= 0.5;
        if self.pipelines[usize::from(front_ccw)].is_none() {
            self.pipelines[usize::from(front_ccw)] = Some(self.render_pipelines(front_ccw));
        }
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("diffuse array"),
            size: wgpu::Extent3d { width: TEXTURE_EDGE, height: TEXTURE_EDGE, depth_or_array_layers: layers },
            mip_level_count: TEXTURE_EDGE.ilog2() + 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            // lodgen's loader already linearises the gamma-authored UNORM diffuses, so the array stays UNORM: an
            // _SRGB view would linearise them twice. The albedo target is linear too, as the engine's G-buffer
            // albedo read through its _SRGB SRV is (SurfelExtractCS).
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        for (layer, rgba) in world.layers.iter().enumerate() {
            for (level, data) in mip_chain(rgba, TEXTURE_EDGE).iter().enumerate() {
                let edge = TEXTURE_EDGE >> level;
                self.queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &texture,
                        mip_level: level as u32,
                        origin: wgpu::Origin3d { x: 0, y: 0, z: layer as u32 },
                        aspect: wgpu::TextureAspect::All,
                    },
                    data,
                    wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(edge * 4), rows_per_image: Some(edge) },
                    wgpu::Extent3d { width: edge, height: edge, depth_or_array_layers: 1 },
                );
            }
        }
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("gbuffer"),
            layout: &self.scene_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &self.uniforms,
                        offset: 0,
                        size: wgpu::BufferSize::new(std::mem::size_of::<CameraUniform>() as u64),
                    }),
                },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        });
        Ok(GpuScene {
            bind_group,
            vertices: self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("vertices"),
                contents: bytemuck::cast_slice(&world.vertices),
                usage: wgpu::BufferUsages::VERTEX,
            }),
            indices: self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("indices"),
                contents: bytemuck::cast_slice(&world.indices),
                usage: wgpu::BufferUsages::INDEX,
            }),
            index_count: world.indices.len() as u32,
            two_sided_start: world.two_sided_start,
            front_ccw,
        })
    }

    fn camera(&self, eye: [f32; 3], b: &Basis) -> CameraUniform {
        // The engine samples pixel `2i + 1` of 512; this target's pixel i centre is half a source pixel left of
        // it (and half a source pixel up).
        let jitter = [-1.0 / SOURCE[0] as f32, 1.0 / SOURCE[1] as f32, FAR, 0.0];
        CameraUniform {
            eye: [eye[0], eye[1], eye[2], 1.0],
            right: b.right.extend(self.tan_h).to_array(),
            up: b.up.extend(self.tan_v).to_array(),
            forward: b.forward.extend(self.near).to_array(),
            jitter,
        }
    }

    /// Renders and reduces one batch; the tile stats land in `stats_staging`.
    fn encode(&self, scene: &GpuScene, probes: &[[f32; 3]], bases: &[Basis; VIEWS]) -> wgpu::SubmissionIndex {
        let cameras: Vec<CameraUniform> =
            probes.iter().flat_map(|&p| bases.iter().map(move |b| (p, b))).map(|(p, b)| self.camera(p, b)).collect();
        let mut uniform_bytes = Vec::with_capacity(cameras.len() * UNIFORM_STRIDE as usize);
        for camera in &cameras {
            uniform_bytes.extend_from_slice(bytemuck::bytes_of(camera));
            uniform_bytes.resize(uniform_bytes.len().next_multiple_of(UNIFORM_STRIDE as usize), 0);
        }
        self.queue.write_buffer(&self.uniforms, 0, &uniform_bytes);
        let view_bytes: Vec<[[f32; 4]; 4]> = cameras.iter().map(|c| [c.eye, c.right, c.up, c.forward]).collect();
        self.queue.write_buffer(&self.views, 0, bytemuck::cast_slice(&view_bytes));
        let (one_sided, two_sided) = self.pipelines[usize::from(scene.front_ccw)].as_ref().expect("uploaded scene");
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.clear_buffer(&self.counter, 0, None);
        encoder.clear_buffer(&self.links, 0, Some(probes.len() as u64 * LINK_SLOTS * (LINK_STRIDE * 4) as u64));
        encoder.clear_buffer(&self.link_counts, 0, None);
        for (v, targets) in self.layer_views.iter().enumerate().take(cameras.len()) {
            let clear = |view| {
                Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                })
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("gbuffer"),
                color_attachments: &[clear(&targets[0]), clear(&targets[1]), clear(&targets[2])],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.depth,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &scene.bind_group, &[(v as u64 * UNIFORM_STRIDE) as u32]);
            pass.set_vertex_buffer(0, scene.vertices.slice(..));
            pass.set_index_buffer(scene.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.set_pipeline(one_sided);
            pass.draw_indexed(0..scene.two_sided_start, 0, 0..1);
            pass.set_pipeline(two_sided);
            pass.draw_indexed(scene.two_sided_start..scene.index_count, 0, 0..1);
        }
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.reduce);
            pass.set_bind_group(0, &self.reduce_group, &[]);
            pass.dispatch_workgroups(GRID[0] / TILE, GRID[1] / TILE, cameras.len() as u32);
            pass.set_pipeline(&self.compact);
            pass.set_bind_group(0, &self.compact_group, &[]);
            pass.dispatch_workgroups((LINK_SLOTS / 256) as u32, probes.len() as u32, 1);
        }
        let stats_bytes = (cameras.len() * TILES_PER_VIEW * std::mem::size_of::<TileStats>()) as u64;
        encoder.copy_buffer_to_buffer(&self.stats, 0, &self.stats_staging, 0, stats_bytes);
        encoder.copy_buffer_to_buffer(&self.link_counts, 0, &self.link_counts_staging, 0, probes.len() as u64 * 4);
        self.queue.submit([encoder.finish()])
    }

    fn map(&self, buffer: &wgpu::Buffer, bytes: u64, submission: wgpu::SubmissionIndex) -> Result<()> {
        let (tx, rx) = std::sync::mpsc::channel();
        buffer.slice(..bytes).map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        self.device.poll(wgpu::PollType::Wait { submission_index: Some(submission), timeout: None })?;
        rx.recv()??;
        Ok(())
    }

    /// Renders every probe's six views and folds them on the GPU. Each batch goes to `fold` in order: its first
    /// probe's index, its tiles (6 x `TILES_PER_VIEW` per probe, view-major), the runs the tables could not hold
    /// (`Entry`, `normal[3]`: bit 0 its surfel half, bit 1 its link half), and each probe's link cells. The GPU
    /// renders batch k+1 while the CPU folds batch k. Returns the surfel table's cells.
    pub fn capture(
        &self,
        scene: &GpuScene,
        probes: &[[f32; 3]],
        bases: &[Basis; VIEWS],
        merge: &Merge,
        mut fold: impl FnMut(usize, &[TileStats], &[Entry], &[&[LinkCell]]),
    ) -> Result<Vec<GridCell>> {
        let layout = |l: &KeyLayout, slots: u64| ([l.base[0], l.base[1], l.base[2], 1], [l.bits[0], l.bits[1], l.bits[2], slots as u32]);
        let (link_base, link_bits) = layout(&merge.links, LINK_SLOTS);
        let (grid_base, grid_bits) = layout(&merge.grid, GRID_SLOTS);
        let uniform = MergeUniform {
            link_base,
            link_bits,
            grid_base,
            grid_bits,
            keep: merge.keep.unwrap_or_default(),
            keep_on: [u32::from(merge.keep.is_some()), 0, 0, 0],
        };
        self.queue.write_buffer(&self.merge, 0, bytemuck::bytes_of(&uniform));
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.clear_buffer(&self.grid, 0, None);
        self.queue.submit([encoder.finish()]);

        let chunks: Vec<&[[f32; 3]]> = probes.chunks(self.batch).collect();
        if let Some(first) = chunks.first() {
            let mut submission = self.encode(scene, first, bases);
            for (k, chunk) in chunks.iter().enumerate() {
                let tiles_len = chunk.len() * VIEWS * TILES_PER_VIEW;
                let stats_bytes = (tiles_len * std::mem::size_of::<TileStats>()) as u64;
                let counts_bytes = chunk.len() as u64 * 4;
                self.map(&self.link_counts_staging, counts_bytes, submission.clone())?;
                self.map(&self.stats_staging, stats_bytes, submission.clone())?;
                let tiles: Vec<TileStats> =
                    bytemuck::cast_slice(&self.stats_staging.slice(..stats_bytes).get_mapped_range()?).to_vec();
                self.stats_staging.unmap();
                let counts: Vec<u32> =
                    bytemuck::cast_slice(&self.link_counts_staging.slice(..counts_bytes).get_mapped_range()?).to_vec();
                self.link_counts_staging.unmap();
                let total: u64 = tiles.iter().map(|t| u64::from(t.count)).sum();
                let entry_bytes = (total * std::mem::size_of::<Entry>() as u64).max(4);
                let cell_region = MAX_CELLS * std::mem::size_of::<LinkCell>() as u64;
                let mut encoder = self.device.create_command_encoder(&Default::default());
                encoder.copy_buffer_to_buffer(&self.entries, 0, &self.entries_staging, 0, entry_bytes);
                for (p, &count) in counts.iter().enumerate().filter(|(_, c)| **c > 0) {
                    let offset = p as u64 * cell_region;
                    let bytes = u64::from(count) * std::mem::size_of::<LinkCell>() as u64;
                    encoder.copy_buffer_to_buffer(&self.link_out, offset, &self.link_out_staging, offset, bytes);
                }
                let copied = self.queue.submit([encoder.finish()]);
                if let Some(next) = chunks.get(k + 1) {
                    submission = self.encode(scene, next, bases);
                }
                let cell_bytes = (counts.len() as u64 - 1) * cell_region + u64::from(*counts.last().unwrap_or(&0)) * std::mem::size_of::<LinkCell>() as u64;
                let cell_bytes = cell_bytes.max(4);
                self.map(&self.entries_staging, entry_bytes, copied.clone())?;
                self.map(&self.link_out_staging, cell_bytes, copied)?;
                {
                    let mapped = self.entries_staging.slice(..entry_bytes).get_mapped_range()?;
                    let entries: &[Entry] = bytemuck::cast_slice(&mapped[..(total as usize) * std::mem::size_of::<Entry>()]);
                    let cells_mapped = self.link_out_staging.slice(..cell_bytes).get_mapped_range()?;
                    let cells: Vec<&[LinkCell]> = counts
                        .iter()
                        .enumerate()
                        .map(|(p, &count)| {
                            let start = p * cell_region as usize;
                            bytemuck::cast_slice(&cells_mapped[start..start + count as usize * std::mem::size_of::<LinkCell>()])
                        })
                        .collect();
                    fold(k * self.batch, &tiles, entries, &cells);
                }
                self.entries_staging.unmap();
                self.link_out_staging.unmap();
            }
        }

        let grid_bytes = GRID_SLOTS * (GRID_STRIDE * 4) as u64;
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("surfel table readback"),
            size: grid_bytes,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(&self.grid, 0, &staging, 0, grid_bytes);
        let copied = self.queue.submit([encoder.finish()]);
        self.map(&staging, grid_bytes, copied)?;
        let cells = bytemuck::cast_slice::<u8, GridCell>(&staging.slice(..).get_mapped_range()?)
            .iter()
            .filter(|c| c.key != 0)
            .copied()
            .collect();
        Ok(cells)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_layout_round_trips_and_cuts_to_its_budget() {
        let layout = KeyLayout::new([-300, 40, -9], [-100, 299, 1000], 28);
        assert_eq!(layout.bits, [8, 9, 10]);
        let cell = [-123, 250, 777];
        let d: [u32; 3] = std::array::from_fn(|a| (cell[a] - layout.base[a]) as u32);
        let packed = d[0] | d[1] << 8 | d[2] << 17 | 5 << 27;
        assert_eq!(layout.unpack(packed + 1), (cell, 5));
        assert_eq!(KeyLayout::new([0; 3], [4000, 4000, 4000], 31).bits, [10, 10, 11]);
    }

    #[test]
    fn wide_sums_decode_twos_complement() {
        let minus = (-3_000_000_000i64) as u64;
        assert_eq!(wide(&[minus as u32, (minus >> 32) as u32]), -3e9);
        assert_eq!(wide(&[7, 1]), 4_294_967_303.0);
    }
}
