//! Sky occlusion (`skyvis`) for one block of texels: ground, object tops and upper levels from vertical scans on the
//! CPU, then 64 rays per sample point on the GPU (`skyvis.wgsl`) or the CPU twin.

use crate::bvh::Bvh;
use anyhow::{Context, Result};
use rayon::prelude::*;
use wgpu::util::DeviceExt;

pub const TEXEL: f32 = 256.0;
pub const METRE: f32 = 70.0;
pub const Z_MIN: f32 = -14000.0;
pub const Z_RANGE: f32 = 84000.0;
pub const RAYS: usize = 64;
const RAY_LENGTH: f32 = 64.0 * METRE;
const EYE: f32 = 2.0 * METRE;
const TOP_RANGE: f32 = 256.0 * METRE;
const LEVEL_AIR: f32 = 1.2 * METRE;
const LEVEL_STEP: f32 = 0.25 * METRE;
const LEVEL_MAX_STEP: u32 = 255;
/// An origin inside a solid is raised at most this often, to at most the ray length above the ground.
const MAX_RAISES: usize = 4;
const INSIDE_NEAREST: f32 = 0.1 * METRE;
/// Hits closer than this to a candidate floor are the same surface (a doubled face), not the space above it.
const SAME_SURFACE: f32 = 0.01 * METRE;

/// Triangle tag bits 30..32: the class; bits 0..30: the ref (porous rays count distinct refs).
pub const SOLID: u32 = 0;
pub const POROUS: u32 = 1;
pub const LAND: u32 = 2;
pub const REF_MASK: u32 = 0x3FFF_FFFF;
const MAX_POROUS: usize = 8;

pub fn tag(class: u32, reference: usize) -> u32 {
    class << 30 | (reference as u32 & REF_MASK)
}

/// The fixed cosine-weighted Fibonacci hemisphere: ray i at radius sqrt((i + 0.5) / 64), golden-angle steps.
pub fn ray_set() -> [[f32; 4]; RAYS] {
    let golden = std::f64::consts::PI * (3.0 - 5f64.sqrt());
    std::array::from_fn(|i| {
        let r = ((i as f64 + 0.5) / RAYS as f64).sqrt();
        let phi = golden * i as f64;
        [(r * phi.cos()) as f32, (r * phi.sin()) as f32, (1.0 - r * r).sqrt() as f32, 0.0]
    })
}

/// The ray set's rotation about z for a texel, from a hash of its absolute texel coordinate.
pub fn texel_rotation(tx: i32, ty: i32) -> [f32; 2] {
    let mut h = (tx as u32).wrapping_mul(0x8DA6_B343) ^ (ty as u32).wrapping_mul(0xD816_3841);
    h ^= h >> 16;
    h = h.wrapping_mul(0x7FEB_352D);
    h ^= h >> 15;
    h = h.wrapping_mul(0x846C_A68B);
    h ^= h >> 16;
    let angle = f64::from(h >> 8) / f64::from(1u32 << 24) * std::f64::consts::TAU;
    [angle.cos() as f32, angle.sin() as f32]
}

#[derive(Clone, Copy)]
pub struct Point {
    pub position: [f32; 3],
    pub rotation: [f32; 2],
}

/// Per point: open fraction, the transmittance-weighted sum of ray directions, the number of rays whose first
/// solid or LAND hit is a back face, and the nearest such hit (the ray length when none).
pub type Cast = [f32; 8];

/// Hits within this of the nearest are one surface for the facing test (a doubled two-sided face).
pub const FACING_TIE: f32 = 0.5;

pub fn cast_cpu(bvh: &Bvh, points: &[Point]) -> Vec<Cast> {
    let rays = ray_set();
    points
        .par_iter()
        .map(|p| {
            let (mut sum, mut dir, mut back, mut nearest) = (0.0f32, [0.0f32; 3], 0.0f32, RAY_LENGTH);
            for r in &rays {
                let [c, s] = p.rotation;
                let d = [c * r[0] - s * r[1], s * r[0] + c * r[1], r[2]];
                let to = std::array::from_fn(|a| p.position[a] + d[a] * RAY_LENGTH);
                let t = match bvh.nearest(p.position, to, FACING_TIE, |tag| tag >> 30 != POROUS) {
                    Some((distance, behind)) => {
                        back += f32::from(u8::from(behind));
                        nearest = nearest.min(distance);
                        0.0
                    }
                    None => {
                        let mut seen = Vec::with_capacity(MAX_POROUS);
                        bvh.visit(p.position, to, |_, t| {
                            let id = bvh.tag(t) & REF_MASK;
                            if !seen.contains(&id) && seen.len() < MAX_POROUS {
                                seen.push(id);
                            }
                            true
                        });
                        (-(seen.len() as f32)).exp2()
                    }
                };
                sum += t;
                for a in 0..3 {
                    dir[a] += d[a] * t;
                }
            }
            [sum / RAYS as f32, dir[0], dir[1], dir[2], back, nearest, 0.0, 0.0]
        })
        .collect()
}

pub struct GpuCaster {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::ComputePipeline,
    rays: wgpu::Buffer,
    params: wgpu::Buffer,
    pub adapter: String,
    max_binding: u64,
}

/// Points per submission, so one dispatch stays far below the driver's timeout.
const CHUNK: usize = 16384;
const ROW: u32 = 256;

impl GpuCaster {
    pub fn new() -> Result<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .context("no GPU adapter")?;
        let limits = adapter.limits();
        let info = adapter.get_info();
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("skyvis"),
            required_limits: wgpu::Limits {
                max_buffer_size: limits.max_buffer_size,
                max_storage_buffer_binding_size: limits.max_storage_buffer_binding_size,
                ..wgpu::Limits::default()
            },
            ..Default::default()
        }))?;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("skyvis"),
            source: wgpu::ShaderSource::Wgsl(include_str!("skyvis.wgsl").into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("skyvis"),
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let rays = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("rays"),
            contents: bytemuck::cast_slice(&ray_set()),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("params"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Ok(Self {
            device,
            queue,
            pipeline,
            rays,
            params,
            adapter: format!("{} ({:?})", info.name, info.backend),
            max_binding: u64::from(limits.max_storage_buffer_binding_size).min(limits.max_buffer_size),
        })
    }

    /// A storage buffer of `count` items of `stride` bytes, filled 1M items at a time: each slice's staging copy
    /// is freed before the next is built, so the host never holds a second copy of a whole block's geometry.
    fn upload(&self, label: &str, count: usize, stride: u64, slice: impl Fn(std::ops::Range<usize>) -> Vec<u8>) -> Result<wgpu::Buffer> {
        const ITEMS: usize = 1 << 20;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: count as u64 * stride,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        for start in (0..count).step_by(ITEMS) {
            self.queue.write_buffer(&buffer, start as u64 * stride, &slice(start..(start + ITEMS).min(count)));
            let submission = self.queue.submit([]);
            self.device.poll(wgpu::PollType::Wait { submission_index: Some(submission), timeout: None })?;
        }
        Ok(buffer)
    }

    pub fn cast(&self, bvh: &Bvh, points: &[Point]) -> Result<Vec<Cast>> {
        if bvh.bounds().is_none() || points.is_empty() {
            return Ok(cast_cpu(bvh, points));
        }
        let tri_bytes = (bvh.len() * 48) as u64;
        anyhow::ensure!(tri_bytes <= self.max_binding, "{} triangles ({tri_bytes} bytes) exceed the GPU's binding limit; use smaller blocks", bvh.len());
        let storage = |label, contents: &[u8]| {
            self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents, usage: wgpu::BufferUsages::STORAGE })
        };
        let node_buffer = self.upload("nodes", bvh.node_count(), 32, |r| bytemuck::cast_slice(&bvh.gpu_nodes(r)).to_vec())?;
        let tri_buffer = self.upload("tris", bvh.len(), 48, |r| bytemuck::cast_slice(&bvh.gpu_tris(r)).to_vec())?;
        let mut out = Vec::with_capacity(points.len());
        for chunk in points.chunks(CHUNK) {
            let data: Vec<[f32; 4]> = chunk
                .iter()
                .flat_map(|p| [[p.position[0], p.position[1], p.position[2], 0.0], [p.rotation[0], p.rotation[1], 0.0, 0.0]])
                .collect();
            let point_buffer = storage("points", bytemuck::cast_slice(&data));
            let bytes = (chunk.len() * std::mem::size_of::<Cast>()) as u64;
            let results = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("results"),
                size: bytes,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("results readback"),
                size: bytes,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let params: [u32; 4] = [chunk.len() as u32, RAY_LENGTH.to_bits(), 0, 0];
            self.queue.write_buffer(&self.params, 0, bytemuck::cast_slice(&params));
            let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("skyvis"),
                layout: &self.pipeline.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: node_buffer.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: tri_buffer.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 2, resource: self.rays.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 3, resource: point_buffer.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 4, resource: results.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 5, resource: self.params.as_entire_binding() },
                ],
            });
            let mut encoder = self.device.create_command_encoder(&Default::default());
            {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &group, &[]);
                let n = chunk.len() as u32;
                pass.dispatch_workgroups(ROW.min(n), n.div_ceil(ROW), 1);
            }
            encoder.copy_buffer_to_buffer(&results, 0, &staging, 0, bytes);
            let submission = self.queue.submit([encoder.finish()]);
            let (tx, rx) = std::sync::mpsc::channel();
            staging.slice(..).map_async(wgpu::MapMode::Read, move |r| {
                let _ = tx.send(r);
            });
            self.device.poll(wgpu::PollType::Wait { submission_index: Some(submission), timeout: None })?;
            rx.recv()??;
            out.extend_from_slice(bytemuck::cast_slice::<u8, Cast>(&staging.slice(..).get_mapped_range()?));
            staging.unmap();
        }
        Ok(out)
    }
}

pub enum Caster {
    Gpu(GpuCaster),
    Cpu,
}

impl Caster {
    pub fn cast(&self, bvh: &Bvh, points: &[Point]) -> Result<Vec<Cast>> {
        match self {
            Caster::Gpu(gpu) => gpu.cast(bvh, points),
            Caster::Cpu => Ok(cast_cpu(bvh, points)),
        }
    }
}

pub fn unorm8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// R open fraction, G/B bent x/y as (v + 1) / 2; all rays blocked reads straight up.
fn encode_sky(cast: &Cast) -> [u8; 3] {
    let length = (cast[1] * cast[1] + cast[2] * cast[2] + cast[3] * cast[3]).sqrt();
    let (x, y) = if length > 1e-6 { (cast[1] / length, cast[2] / length) } else { (0.0, 0.0) };
    [unorm8(cast[0]), unorm8((x + 1.0) * 0.5), unorm8((y + 1.0) * 0.5)]
}

pub fn encode_ground(z: f32) -> u16 {
    ((z - Z_MIN) / Z_RANGE * 65535.0).round().clamp(0.0, 65535.0) as u16
}

/// One texel of a block: the base RGBA and up to 3 level words (ascending height, unused 0).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Texel {
    pub base: [u8; 4],
    pub levels: [u32; 3],
}

/// A block of texels `w x h` from absolute texel `(tx0, ty0)`, with each texel's ground height (row-major, south
/// row first).
pub struct Block<'a> {
    pub tx0: i32,
    pub ty0: i32,
    pub w: usize,
    pub h: usize,
    pub ground: &'a [f32],
}

struct Hit {
    z: f32,
    class: u32,
    up: bool,
}

fn column(bvh: &Bvh, x: f32, y: f32, top: f32, bottom: f32) -> Vec<Hit> {
    let mut hits = Vec::new();
    bvh.visit([x, y, top], [x, y, bottom], |d, t| {
        let [a, b, c] = bvh.triangle(t);
        let (u, v) = ([b[0] - a[0], b[1] - a[1], b[2] - a[2]], [c[0] - a[0], c[1] - a[1], c[2] - a[2]]);
        let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
        let length = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        // Faces count from either side, so a floor is up-facing whatever its winding.
        hits.push(Hit { z: top - d, class: bvh.tag(t) >> 30, up: length > 0.0 && (n[2] / length).abs() > 0.7 });
        true
    });
    hits.sort_by(|a, b| a.z.total_cmp(&b.z).then(a.class.cmp(&b.class)));
    hits
}

/// The highest object surface over the texel's 4 x 4 sub-samples, above ground, in game units.
fn object_top(bvh: &Bvh, x0: f32, y0: f32, top: f32, bottom: f32) -> Option<f32> {
    let mut best: Option<f32> = None;
    for i in 0..16 {
        let x = x0 + ((i % 4) as f32 + 0.5) * TEXEL / 4.0;
        let y = y0 + ((i / 4) as f32 + 0.5) * TEXEL / 4.0;
        bvh.visit([x, y, top], [x, y, bottom], |d, t| {
            if bvh.tag(t) >> 30 != LAND {
                best = Some(best.map_or(top - d, |b: f32| b.max(top - d)));
            }
            true
        });
    }
    best
}

/// Floors under cover with at least 1.2 m of air above: the 3 highest within 63.75 m of the ground, as (height, step),
/// ascending.
fn levels(hits: &[Hit], ground: f32) -> Vec<(f32, u32)> {
    let mut found: Vec<(f32, u32)> = Vec::new();
    for (i, hit) in hits.iter().enumerate().rev() {
        if hit.class != SOLID || !hit.up || hit.z <= ground {
            continue;
        }
        let Some(next) = hits[i + 1..].iter().find(|h| h.class != POROUS && h.z > hit.z + SAME_SURFACE) else { continue };
        let air = next.z - hit.z;
        if air < LEVEL_AIR || air > RAY_LENGTH {
            continue;
        }
        let step = ((hit.z - ground) / LEVEL_STEP).round() as u32;
        if !(1..=LEVEL_MAX_STEP).contains(&step) || found.iter().any(|&(_, s)| s == step) {
            continue;
        }
        found.push((hit.z, step));
        if found.len() == 3 {
            break;
        }
    }
    found.reverse();
    found
}

/// More than half the rays first meet a back face, or the nearest first hit is within 0.1 m.
fn inside(cast: &Cast) -> bool {
    cast[4] > (RAYS / 2) as f32 || cast[5] < INSIDE_NEAREST
}

/// The first up-facing solid or LAND surface straight above `p`, below `top`: the top of the solid `p` is in.
fn exit_above(bvh: &Bvh, p: [f32; 3], top: f32) -> Option<f32> {
    let mut best: Option<f32> = None;
    bvh.visit(p, [p[0], p[1], top.max(p[2] + 1.0)], |d, t| {
        let [a, b, c] = bvh.triangle(t);
        let nz = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        if bvh.tag(t) >> 30 != POROUS && nz > 0.0 && best.is_none_or(|z| d < z) {
            best = Some(d);
        }
        true
    });
    best.map(|d| p[2] + d)
}

/// Texels of a block whose ground origin started inside a solid, and those still inside after the raises.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Raises {
    pub raised: u64,
    pub still_inside: u64,
}

pub fn bake_block(caster: &Caster, bvh: &Bvh, block: &Block) -> Result<(Vec<Texel>, Raises)> {
    let (top, bottom) = match bvh.bounds() {
        Some((lo, hi)) => (hi[2] + METRE, lo[2] - METRE),
        None => (0.0, 0.0),
    };
    let texel = |i: usize| (block.tx0 + (i % block.w) as i32, block.ty0 + (i / block.w) as i32);
    let scans: Vec<(f32, Vec<(f32, u32)>)> = (0..block.w * block.h)
        .into_par_iter()
        .map(|i| {
            let (tx, ty) = texel(i);
            let (x0, y0) = (tx as f32 * TEXEL, ty as f32 * TEXEL);
            let g = block.ground[i];
            if bvh.bounds().is_none() {
                return (0.0, Vec::new());
            }
            let h = object_top(bvh, x0, y0, top, bottom).map_or(0.0, |z| (z - g).clamp(0.0, TOP_RANGE));
            let hits = column(bvh, x0 + TEXEL * 0.5, y0 + TEXEL * 0.5, top, bottom);
            (h, levels(&hits, g))
        })
        .collect();
    let mut points = Vec::with_capacity(block.w * block.h);
    for (i, &g) in block.ground.iter().enumerate() {
        let (tx, ty) = texel(i);
        let centre = [(tx as f32 + 0.5) * TEXEL, (ty as f32 + 0.5) * TEXEL];
        points.push(Point { position: [centre[0], centre[1], g + EYE], rotation: texel_rotation(tx, ty) });
    }
    for (i, (_, levels)) in scans.iter().enumerate() {
        let (tx, ty) = texel(i);
        let centre = [(tx as f32 + 0.5) * TEXEL, (ty as f32 + 0.5) * TEXEL];
        for &(z, _) in levels {
            points.push(Point { position: [centre[0], centre[1], z + EYE], rotation: texel_rotation(tx, ty) });
        }
    }
    let mut casts = caster.cast(bvh, &points)?;
    let ground_points = block.w * block.h;
    let mut pending: Vec<usize> = (0..ground_points).filter(|&i| inside(&casts[i])).collect();
    let mut raises = Raises { raised: pending.len() as u64, still_inside: 0 };
    for _ in 0..MAX_RAISES {
        let moved: Vec<(usize, Point)> = pending
            .par_iter()
            .filter_map(|&i| {
                let p = points[i];
                let z = exit_above(bvh, p.position, top)? + EYE;
                (z - block.ground[i] <= RAY_LENGTH).then_some((i, Point { position: [p.position[0], p.position[1], z], ..p }))
            })
            .collect();
        if moved.is_empty() {
            break;
        }
        let recast = caster.cast(bvh, &moved.iter().map(|&(_, p)| p).collect::<Vec<_>>())?;
        pending.clear();
        for ((i, p), cast) in moved.into_iter().zip(recast) {
            points[i] = p;
            casts[i] = cast;
            if inside(&cast) {
                pending.push(i);
            }
        }
    }
    raises.still_inside = (0..ground_points).filter(|&i| inside(&casts[i])).count() as u64;
    let mut next_level = block.w * block.h;
    let texels = scans
        .iter()
        .enumerate()
        .map(|(i, (h, levels))| {
            let [r, g, b] = encode_sky(&casts[i]);
            let metres = h / METRE;
            let a = if metres < 0.1 { 0 } else { unorm8((metres / 256.0).sqrt()) };
            let mut words = [0u32; 3];
            for (slot, &(_, step)) in levels.iter().enumerate() {
                let [r, g, b] = encode_sky(&casts[next_level]);
                next_level += 1;
                words[slot] = u32::from(r) | u32::from(g) << 8 | u32::from(b) << 16 | step << 24;
            }
            Texel { base: [r, g, b, a], levels: words }
        })
        .collect();
    Ok((texels, raises))
}

#[cfg(test)]
mod tests {
    use super::*;

    type Tri = [[f32; 3]; 3];

    fn quad(x0: f32, y0: f32, x1: f32, y1: f32, z: f32) -> [Tri; 2] {
        [[[x0, y0, z], [x1, y0, z], [x1, y1, z]], [[x0, y0, z], [x1, y1, z], [x0, y1, z]]]
    }

    /// Flat LAND at 0 over 2 x 2 cells, a 20 m tower (8 x 8 m, floor at 3 m and roof at 20 m, walls) in the
    /// north-east cell only, and a porous canopy in the south-west.
    fn fixture() -> (Bvh, Vec<f32>) {
        let mut tris: Vec<Tri> = Vec::new();
        let mut tags = Vec::new();
        for t in quad(0.0, 0.0, 8192.0, 8192.0, 0.0) {
            tris.push(t);
            tags.push(tag(LAND, 0));
        }
        let (x0, y0, x1, y1) = (6000.0, 6000.0, 6000.0 + 8.0 * METRE, 6000.0 + 8.0 * METRE);
        let (floor, roof) = (3.0 * METRE, 20.0 * METRE);
        for z in [floor, roof] {
            for t in quad(x0, y0, x1, y1, z) {
                tris.push(t);
                tags.push(tag(SOLID, 1));
            }
        }
        for (a, b) in [([x0, y0], [x1, y0]), ([x1, y0], [x1, y1]), ([x1, y1], [x0, y1]), ([x0, y1], [x0, y0])] {
            tris.push([[a[0], a[1], 0.0], [b[0], b[1], 0.0], [b[0], b[1], roof]]);
            tris.push([[a[0], a[1], 0.0], [b[0], b[1], roof], [a[0], a[1], roof]]);
            tags.extend([tag(SOLID, 1); 2]);
        }
        for t in quad(1000.0, 1000.0, 2000.0, 2000.0, 5.0 * METRE) {
            tris.push(t);
            tags.push(tag(POROUS, 2));
        }
        (Bvh::with_tags(tris, tags), vec![0.0; 32 * 32])
    }

    fn bake(caster: &Caster) -> Vec<Texel> {
        let (bvh, ground) = fixture();
        bake_block(caster, &bvh, &Block { tx0: 0, ty0: 0, w: 32, h: 32, ground: &ground }).unwrap().0
    }

    #[test]
    fn land_faces_up_so_a_ray_from_below_meets_its_back() {
        let mut heights = [[0.0f32; 33]; 33];
        heights[5][7] = 300.0;
        let land = previs_native::scene::land_geometry(0, 0, &heights, 0);
        let tris: Vec<Tri> = land.triangles.iter().map(|t| t.map(|i| land.vertices[i as usize])).collect();
        assert!(tris.iter().all(|[a, b, c]| (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]) > 0.0));
        let bvh = Bvh::new(tris);
        assert_eq!(bvh.nearest([100.0, 100.0, -50.0], [100.0, 100.0, 50.0], FACING_TIE, |_| true), Some((50.0, true)));
        assert_eq!(bvh.nearest([100.0, 100.0, 50.0], [100.0, 100.0, -50.0], FACING_TIE, |_| true), Some((50.0, false)));
    }

    #[test]
    fn ray_set_is_a_cosine_hemisphere() {
        let rays = ray_set();
        assert!(rays.iter().all(|r| r[2] > 0.0 && ((r[0] * r[0] + r[1] * r[1] + r[2] * r[2]) - 1.0).abs() < 1e-5));
        let mean_z: f32 = rays.iter().map(|r| r[2]).sum::<f32>() / RAYS as f32;
        assert!((mean_z - 2.0 / 3.0).abs() < 0.01, "cosine-weighted mean cos is 2/3, got {mean_z}");
    }

    #[test]
    fn tower_reads_its_top_shelter_and_level_in_the_north_east_only() {
        let texels = bake(&Caster::Cpu);
        let at = |x: f32, y: f32| texels[(y / TEXEL) as usize * 32 + (x / TEXEL) as usize];
        let inside = at(6100.0, 6100.0);
        let height = 256.0 * (f32::from(inside.base[3]) / 255.0).powi(2);
        assert!((height - 20.0).abs() < 0.8, "object top {height} m");
        let mirrored = at(8192.0 - 6100.0, 8192.0 - 6100.0);
        assert!(mirrored.base[3] == 0 && mirrored.base[0] > 240 && mirrored.levels == [0; 3], "open ground: {mirrored:?}");
        assert!(inside.base[0] > 240, "the sealed tower is a solid: its origin rises 2 m above the roof (§4.1.1): {inside:?}");
        let far = at(100.0, 7900.0);
        // 64 rays' mean direction is up to within a step.
        assert!(far.base[0] == 255 && far.base[3] == 0 && far.base[1].abs_diff(128) <= 1 && far.base[2].abs_diff(128) <= 1, "{far:?}");
        assert_eq!(inside.levels[0] >> 24, 12, "the 3 m floor under the roof, in 0.25 m steps");
        assert_eq!(inside.levels[1], 0, "the roof has no cover: not a level");
        let canopy = at(1500.0, 1500.0);
        assert!(canopy.base[0] > 0 && canopy.base[0] < 255, "a porous canopy lets part of the sky through");
        assert!(canopy.levels == [0; 3], "porous surfaces are never levels");
    }

    #[test]
    fn a_rebake_is_identical_and_the_gpu_agrees_with_the_cpu() {
        let cpu = bake(&Caster::Cpu);
        assert_eq!(cpu, bake(&Caster::Cpu));
        let Ok(gpu) = GpuCaster::new() else {
            eprintln!("no GPU adapter: GPU half skipped");
            return;
        };
        let caster = Caster::Gpu(gpu);
        let first = bake(&caster);
        assert_eq!(first, bake(&caster), "GPU rebake");
        let close = |a: u32, b: u32| (0..4).all(|k| ((a >> (8 * k)) & 0xFF).abs_diff((b >> (8 * k)) & 0xFF) <= 1);
        let agree = cpu
            .iter()
            .zip(&first)
            .filter(|(c, g)| {
                close(u32::from_le_bytes(c.base), u32::from_le_bytes(g.base)) && (0..3).all(|k| close(c.levels[k], g.levels[k]))
            })
            .count();
        assert!(agree as f64 >= 0.999 * cpu.len() as f64, "GPU within 1/255 of the CPU on {agree} of {} texels", cpu.len());
    }
}
