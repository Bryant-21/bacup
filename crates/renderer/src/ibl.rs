//! Image-based lighting, LUTs and procedural environment. One implementation serves both the FO76 and Starfield engines.
//!
//! GPU passes render fullscreen triangles through the GLSL 450 sources under `shaders/`. Cubes are
//! `Rgba16Float`, the Epic LUT is `Rg16Float`, the Starfield LUTs are `Rgba16Float`. Row 0 of every texture is
//! GL row 0 (see `shaders/brdf_lut.vert`), so shaders that sample them stay unchanged.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use encase::{ShaderType, UniformBuffer};
use half::f16;
use wgpu::naga::ShaderStage;
use wgpu::util::DeviceExt;

use crate::error::{RenderError, Result};
use crate::gpu::Gpu;
use crate::shader::{glsl_module, resolve_includes};
use crate::texture::{DecodedTexture, Texture2d, decode_texture, upload_decoded};

const FULLSCREEN_VERT: &str = include_str!("../shaders/brdf_lut.vert");
const BRDF_LUT_FRAG: &str = include_str!("../shaders/brdf_lut.frag");
const SF_PBR_LUT_FRAG: &str = include_str!("../shaders/sf_pbr_lut.frag");
const CUBE_MIP_FRAG: &str = include_str!("../shaders/ibl/cube_mip.frag");
const EQUIRECT_FRAG: &str = include_str!("../shaders/ibl/equirect.frag");
const PREFILTER_FRAG: &str = include_str!("../shaders/ibl/prefilter.frag");
const IRRADIANCE_FRAG: &str = include_str!("../shaders/ibl/irradiance.frag");
const CUBE_FACE_DIR: &str = include_str!("../shaders/ibl/cube_face_dir.glsl");

/// The bundled Starfield HDR environment (`build_environment_cubes` input).
pub const STARFIELD_ENVIRONMENT_EXR: &[u8] = include_bytes!("../assets/monochrome_studio_02_1k.exr");

pub const PREFILTER_ROUGHNESS_LEVELS: u32 = 6;
pub const IRRADIANCE_FACE_SIZE: u32 = 32;

const CUBE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// A GPU texture with the view shaders bind (2D for LUTs, cube for environments).
#[derive(Debug)]
pub struct IblTexture {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
}

/// A specular (GGX mip chain) and diffuse (irradiance) cube pair.
#[derive(Debug)]
pub struct EnvCubes {
    pub specular: IblTexture,
    pub irradiance: IblTexture,
}

/// HDR equirect image, RGB f32, top row first.
#[derive(Debug, Clone)]
pub struct Equirect {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<f32>,
}

type Vec3d = [f64; 3];

fn normalized(v: Vec3d) -> Vec3d {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    [v[0] / len, v[1] / len, v[2] / len]
}

fn lobe(d: Vec3d, axis: Vec3d, power: f64) -> f64 {
    let a = normalized(axis);
    (d[0] * a[0] + d[1] * a[1] + d[2] * a[2]).max(0.0).powf(power)
}

fn clamp01(c: Vec3d) -> Vec3d {
    c.map(|v| v.clamp(0.0, 1.0))
}

fn blend(sky: Vec3d, gnd: Vec3d, hor: Vec3d, d: Vec3d) -> Vec3d {
    let sky_t = d[1].max(0.0);
    let ground_t = (-d[1]).max(0.0);
    let horizon = 1.0 - sky_t - ground_t;
    std::array::from_fn(|i| sky[i] * sky_t + gnd[i] * ground_t + hor[i] * horizon)
}

/// Studio IBL for the PBR games. `d` is unit length.
fn studio_color(d: Vec3d, with_lights: bool) -> Vec3d {
    let (sky_t, ground_t) = (d[1].max(0.0), (-d[1]).max(0.0));
    let sky = [0.55 + sky_t * 0.30, 0.55 + sky_t * 0.28, 0.58 + sky_t * 0.25];
    let gnd = [0.40 + ground_t * 0.10, 0.38 + ground_t * 0.08, 0.35 + ground_t * 0.05];
    let mut c = blend(sky, gnd, [0.55, 0.55, 0.58], d);
    if with_lights {
        let key = lobe(d, [0.5, 0.6, 0.6], 3.0) * 0.35 + lobe(d, [0.5, 0.6, 0.6], 32.0) * 0.50;
        let fill = lobe(d, [-0.7, 0.3, 0.3], 4.0) * 0.25;
        let rim = lobe(d, [0.0, 0.4, -0.9], 8.0) * 0.30;
        c[0] += key * 1.00 + fill * 0.80 + rim * 0.95;
        c[1] += key * 0.95 + fill * 0.85 + rim * 0.95;
        c[2] += key * 0.88 + fill * 1.00 + rim * 1.00;
    }
    clamp01(c)
}

/// Outdoor sky IBL for the spec-gloss games. `d` is unit length.
fn sky_color(d: Vec3d, with_lights: bool) -> Vec3d {
    let (sky_t, ground_t) = (d[1].max(0.0), (-d[1]).max(0.0));
    let sky = [0.75 + sky_t * 0.20, 0.82 + sky_t * 0.15, 0.95 + sky_t * 0.05];
    let gnd = [0.25 - ground_t * 0.08, 0.23 - ground_t * 0.06, 0.20 - ground_t * 0.05];
    let mut c = blend(sky, gnd, [0.65, 0.65, 0.70], d);
    if with_lights {
        let sun = lobe(d, [0.3, 0.5, 0.8], 4.0) * 0.3 + lobe(d, [0.3, 0.5, 0.8], 64.0) * 0.8;
        c[0] += sun * 1.00;
        c[1] += sun * 0.95;
        c[2] += sun * 0.85;
    }
    clamp01(c)
}

fn is_pbr_game(game_id: &str) -> bool {
    matches!(game_id, "starfield" | "fo76")
}

/// Any direction, normalised here; near-zero vectors give flat grey.
pub fn procedural_studio_color(dx: f64, dy: f64, dz: f64) -> [f64; 3] {
    if (dx * dx + dy * dy + dz * dz).sqrt() < 0.001 {
        return [0.6, 0.6, 0.6];
    }
    studio_color(normalized([dx, dy, dz]), true)
}

/// Any direction, normalised here; near-zero vectors give flat grey.
pub fn procedural_sky_color(dx: f64, dy: f64, dz: f64) -> [f64; 3] {
    if (dx * dx + dy * dy + dz * dz).sqrt() < 0.001 {
        return [0.5, 0.5, 0.5];
    }
    sky_color(normalized([dx, dy, dz]), true)
}

/// `size * size` unit directions of an OpenGL cube face, row (t) major.
pub fn cubemap_face_dirs(face: u32, size: u32) -> Vec<[f64; 3]> {
    let n = size as usize;
    let half = 1.0 - 1.0 / f64::from(size);
    let at = |i: usize| if n == 1 { -half } else { -half + 2.0 * half * i as f64 / (n - 1) as f64 };
    let mut dirs = Vec::with_capacity(n * n);
    for ti in 0..n {
        for si in 0..n {
            let (s, t) = (at(si), at(ti));
            let v = match face {
                0 => [1.0, -t, -s],
                1 => [-1.0, -t, s],
                2 => [s, 1.0, t],
                3 => [s, -1.0, -t],
                4 => [s, -t, 1.0],
                _ => [-s, -t, -1.0],
            };
            dirs.push(normalized(v));
        }
    }
    dirs
}

/// RGB in [0,1] per unit direction.
pub fn studio_cubemap_colors(dirs: &[[f64; 3]], game_id: &str, with_lights: bool) -> Vec<[f64; 3]> {
    let color: fn(Vec3d, bool) -> Vec3d = if is_pbr_game(game_id) { studio_color } else { sky_color };
    dirs.iter().map(|d| color(*d, with_lights)).collect()
}

/// RGBA8 texels of all six faces (`6 * size * size * 4`); colours are truncated, not rounded, to u8.
pub fn procedural_cube_rgba8(game_id: &str, face_size: u32, with_lights: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(6 * (face_size * face_size * 4) as usize);
    for face in 0..6 {
        let colors = studio_cubemap_colors(&cubemap_face_dirs(face, face_size), game_id, with_lights);
        for c in colors {
            out.extend(c.iter().map(|v| (v * 255.0) as u8));
            out.push(255);
        }
    }
    out
}

fn mip_level_count(size: u32) -> u32 {
    32 - size.leading_zeros()
}

fn include_map() -> HashMap<String, String> {
    HashMap::from([("ibl/cube_face_dir.glsl".to_owned(), CUBE_FACE_DIR.to_owned())])
}

fn build_pipeline(gpu: &Gpu, label: &str, frag: &str, format: wgpu::TextureFormat) -> Result<wgpu::RenderPipeline> {
    let fragment = resolve_includes(frag, &include_map())?;
    let scope = gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
    let vs = glsl_module(&gpu.device, label, FULLSCREEN_VERT, ShaderStage::Vertex);
    let fs = glsl_module(&gpu.device, label, &fragment, ShaderStage::Fragment);
    let pipeline = gpu.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: None,
        vertex: wgpu::VertexState {
            module: &vs,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &fs,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            targets: &[Some(format.into())],
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });
    match pollster::block_on(scope.pop()) {
        Some(err) => Err(RenderError::Asset(format!("{label} shader failed validation: {err}"))),
        None => Ok(pipeline),
    }
}

fn draw_fullscreen(
    encoder: &mut wgpu::CommandEncoder,
    pipeline: &wgpu::RenderPipeline,
    target: &wgpu::TextureView,
    groups: &[&wgpu::BindGroup],
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: None,
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(pipeline);
    for (index, group) in groups.iter().enumerate() {
        pass.set_bind_group(index as u32, *group, &[]);
    }
    pass.draw(0..3, 0..1);
}

fn uniform_group<T: ShaderType + encase::internal::WriteInto>(
    gpu: &Gpu,
    pipeline: &wgpu::RenderPipeline,
    params: &T,
) -> wgpu::BindGroup {
    let mut bytes = UniformBuffer::new(Vec::<u8>::new());
    bytes.write(params).expect("uniform block fits a Vec");
    let buffer = gpu.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("ibl params"),
        contents: bytes.as_ref(),
        usage: wgpu::BufferUsages::UNIFORM,
    });
    gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[wgpu::BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() }],
    })
}

fn texture_group(
    gpu: &Gpu,
    pipeline: &wgpu::RenderPipeline,
    index: u32,
    view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(index),
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
        ],
    })
}

fn linear_sampler(gpu: &Gpu, address_u: wgpu::AddressMode) -> wgpu::Sampler {
    gpu.device.create_sampler(&wgpu::SamplerDescriptor {
        address_mode_u: address_u,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Linear,
        ..Default::default()
    })
}

fn texture_2d(gpu: &Gpu, label: &str, (width, height): (u32, u32), layers: u32, mips: u32, usage: wgpu::TextureUsages) -> wgpu::Texture {
    gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width, height, depth_or_array_layers: layers },
        mip_level_count: mips,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: CUBE_FORMAT,
        usage,
        view_formats: &[],
    })
}

const TARGET_USAGE: wgpu::TextureUsages = wgpu::TextureUsages::TEXTURE_BINDING
    .union(wgpu::TextureUsages::RENDER_ATTACHMENT)
    .union(wgpu::TextureUsages::COPY_DST)
    .union(wgpu::TextureUsages::COPY_SRC);

fn create_cube(gpu: &Gpu, label: &str, size: u32, mips: u32) -> IblTexture {
    let texture = texture_2d(gpu, label, (size, size), 6, mips, TARGET_USAGE);
    let view = texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::Cube),
        ..Default::default()
    });
    IblTexture { texture, view }
}

fn create_lut(gpu: &Gpu, label: &str, size: u32, format: wgpu::TextureFormat) -> IblTexture {
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: TARGET_USAGE,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    IblTexture { texture, view }
}

fn face_view(cube: &wgpu::Texture, level: u32, face: u32) -> wgpu::TextureView {
    cube.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2),
        base_mip_level: level,
        mip_level_count: Some(1),
        base_array_layer: face,
        array_layer_count: Some(1),
        ..Default::default()
    })
}

/// Fills mip levels 1.. of a cube from level 0 with 2x2 box filtering.
pub fn build_cube_mipmaps(gpu: &Gpu, cube: &IblTexture) -> Result<()> {
    let mips = cube.texture.mip_level_count();
    if mips < 2 {
        return Ok(());
    }
    let pipeline = build_pipeline(gpu, "ibl cube mip", CUBE_MIP_FRAG, CUBE_FORMAT)?;
    let sampler = linear_sampler(gpu, wgpu::AddressMode::ClampToEdge);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    for level in 0..mips - 1 {
        for face in 0..6 {
            let group = texture_group(gpu, &pipeline, 0, &face_view(&cube.texture, level, face), &sampler);
            draw_fullscreen(&mut encoder, &pipeline, &face_view(&cube.texture, level + 1, face), &[&group]);
        }
    }
    gpu.queue.submit([encoder.finish()]);
    Ok(())
}

fn f16_bytes(values: impl IntoIterator<Item = f32>) -> Vec<u8> {
    values.into_iter().flat_map(|v| f16::from_f32(v).to_le_bytes()).collect()
}

fn write_rgba16(gpu: &Gpu, texture: &wgpu::Texture, layer: u32, (width, height): (u32, u32), bytes: &[u8]) {
    gpu.queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d { x: 0, y: 0, z: layer },
            aspect: wgpu::TextureAspect::All,
        },
        bytes,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(width * 8), rows_per_image: Some(height) },
        wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
    );
}

fn render_lut(gpu: &Gpu, label: &str, frag: &str, size: u32, format: wgpu::TextureFormat) -> Result<IblTexture> {
    let pipeline = build_pipeline(gpu, label, frag, format)?;
    let lut = create_lut(gpu, label, size, format);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    draw_fullscreen(&mut encoder, &pipeline, &lut.view, &[]);
    gpu.queue.submit([encoder.finish()]);
    Ok(lut)
}

/// Epic split-sum BRDF LUT, `Rg16Float` (R scale, G bias); x = N.V, y = roughness.
pub fn generate_brdf_lut_epic(gpu: &Gpu, size: u32) -> Result<IblTexture> {
    render_lut(gpu, "brdf lut epic", BRDF_LUT_FRAG, size, wgpu::TextureFormat::Rg16Float)
}

/// NifSkope's Starfield PBR LUT, `Rgba16Float`.
pub fn generate_sf_pbr_lut(gpu: &Gpu, size: u32) -> Result<IblTexture> {
    render_lut(gpu, "sf pbr lut", SF_PBR_LUT_FRAG, size, wgpu::TextureFormat::Rgba16Float)
}

fn fresnel_n(x: f64) -> f64 {
    let y = ((((x * -1.03202882 + 3.64690610) * x - 5.46708684) * x + 4.84513712) * x - 2.99292756) * x + 1.0;
    y * y
}

fn hammersley(i: u32, n: u32) -> (f64, f64) {
    (f64::from(i) / f64::from(n), f64::from(i.reverse_bits()) * 2.3283064365386963e-10)
}

fn sf_brdf_lut_row(row: usize, size: usize, n_samples: u32, out: &mut [f32]) {
    let roughness = (row as f64 + 0.5) / size as f64;
    let a = roughness * roughness;
    let (a2, k) = (a * a, a * 0.5);
    let samples: Vec<(f64, f64)> = (0..n_samples)
        .map(|i| {
            let (xi0, xi1) = hammersley(i, n_samples);
            let cos_theta = ((1.0 - xi1) / (a2 * xi1 + (1.0 - xi1))).sqrt();
            let sin_theta = (1.0 - cos_theta * cos_theta).clamp(0.0, 1.0).sqrt();
            ((xi0 * 2.0 * std::f64::consts::PI).cos() * sin_theta, cos_theta)
        })
        .collect();
    for (col, texel_out) in out.chunks_exact_mut(4).enumerate() {
        let x = (col as f64 + 0.5) / size as f64;
        let v_x = (1.0 - x * x).max(0.0).sqrt();
        let (mut s1, mut s2) = (0.0, 0.0);
        for &(h_x, h_z) in &samples {
            let v_dot_h = (h_x * v_x + h_z * x).max(0.0);
            let n_dot_h = h_z.max(0.0);
            let n_dot_l = (n_dot_h * (v_dot_h + v_dot_h) - x).max(0.0);
            let denom = (n_dot_l * (1.0 - k) + k) * n_dot_h;
            let g = if denom > 0.0 { n_dot_l * v_dot_h / denom.max(1e-20) } else { 0.0 };
            s1 += fresnel_n(v_dot_h) * g;
            s2 += g;
        }
        let norm = f64::from(n_samples) * (x * (1.0 - k) + k);
        if norm > 0.0 {
            s1 /= norm;
            s2 /= norm;
        } else {
            (s1, s2) = (0.0, 0.0);
        }
        let texel = [if s2 > 0.0 { s1 / s2.max(1e-20) } else { 0.0 }, s2, fresnel_n(x), fresnel_n(roughness)];
        for (dst, value) in texel_out.iter_mut().zip(texel) {
            *dst = f16::from_f32(value as f32).to_f32();
        }
    }
}

/// `generate_sf_brdf_lut` data: `size * size * 4` f32 values already rounded through f16, row 0 first.
pub fn sf_brdf_lut_data(size: u32, n_samples: u32) -> Vec<f32> {
    let size = size as usize;
    let mut out = vec![0.0f32; size * size * 4];
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let rows_per_chunk = size.div_ceil(threads).max(1);
    std::thread::scope(|scope| {
        for (chunk_index, chunk) in out.chunks_mut(rows_per_chunk * size * 4).enumerate() {
            scope.spawn(move || {
                for (i, row) in chunk.chunks_mut(size * 4).enumerate() {
                    sf_brdf_lut_row(chunk_index * rows_per_chunk + i, size, n_samples, row);
                }
            });
        }
    });
    out
}

/// Starfield's CPU-integrated BRDF LUT, `Rgba16Float`.
pub fn generate_sf_brdf_lut(gpu: &Gpu, size: u32, n_samples: u32) -> IblTexture {
    let lut = create_lut(gpu, "sf brdf lut", size, wgpu::TextureFormat::Rgba16Float);
    write_rgba16(gpu, &lut.texture, 0, (size, size), &f16_bytes(sf_brdf_lut_data(size, n_samples)));
    lut
}

fn procedural_cube(gpu: &Gpu, game_id: &str, face_size: u32, with_lights: bool, label: &str) -> Result<IblTexture> {
    let cube = create_cube(gpu, label, face_size, mip_level_count(face_size));
    let rgba = procedural_cube_rgba8(game_id, face_size, with_lights);
    let face_len = (face_size * face_size * 4) as usize;
    for (face, texels) in rgba.chunks_exact(face_len).enumerate() {
        let bytes = f16_bytes(texels.iter().map(|b| f32::from(*b) / 255.0));
        write_rgba16(gpu, &cube.texture, face as u32, (face_size, face_size), &bytes);
    }
    build_cube_mipmaps(gpu, &cube)?;
    Ok(cube)
}

/// Procedural prefiltered specular cube with sharp lights and a full mip chain.
pub fn create_default_specular_cubemap(gpu: &Gpu, game_id: &str, face_size: u32) -> Result<IblTexture> {
    procedural_cube(gpu, game_id, face_size, true, "procedural specular cube")
}

/// Procedural irradiance cube: smooth ambient without the lights.
pub fn create_default_irradiance_cubemap(gpu: &Gpu, game_id: &str, face_size: u32) -> Result<IblTexture> {
    procedural_cube(gpu, game_id, face_size, false, "procedural irradiance cube")
}

/// 512x256 latlong fallback env map with a mip chain.
pub fn generate_procedural_envmap(gpu: &Gpu, game_id: &str) -> Arc<Texture2d> {
    let color: fn(f64, f64, f64) -> [f64; 3] =
        if is_pbr_game(game_id) { procedural_studio_color } else { procedural_sky_color };
    let (w, h) = (512u32, 256u32);
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let theta = f64::from(x) / f64::from(w) * 2.0 * std::f64::consts::PI;
            let phi = (0.5 - f64::from(y) / f64::from(h)) * std::f64::consts::PI;
            let [r, g, b] = color(theta.sin() * phi.cos(), phi.sin(), theta.cos() * phi.cos());
            rgba.extend([r, g, b].map(|v| (v * 255.0).clamp(0.0, 255.0) as u8));
            rgba.push(255);
        }
    }
    upload_decoded(gpu, &DecodedTexture { width: w, height: h, rgba }, true)
}

/// The game's loose default cubemap if it exists and is larger than 1x1 (`true`), else the procedural one.
pub fn create_default_env(gpu: &Gpu, texture_dirs: &[PathBuf], game_id: &str) -> (Arc<Texture2d>, bool) {
    const CANDIDATES: [&str; 2] =
        ["textures/shared/cubemaps/mipblur_DefaultOutside1.dds", "Shared/Cubemaps/mipblur_DefaultOutside1.dds"];
    let found = texture_dirs.iter().flat_map(|dir| CANDIDATES.map(|c| dir.join(c))).find(|p| source_vfs::is_file(&p));
    if let Some(decoded) = found.and_then(|path| decode_texture(&path)).filter(|d| d.width > 1) {
        return (upload_decoded(gpu, &decoded, false), true);
    }
    (generate_procedural_envmap(gpu, game_id), false)
}

#[derive(ShaderType)]
struct FaceParams {
    face: i32,
}

#[derive(ShaderType)]
struct PrefilterParams {
    face: i32,
    roughness: f32,
    src_face_size: f32,
}

/// Decodes an EXR into an RGB f32 equirect.
pub fn load_exr_equirect(bytes: &[u8]) -> Result<Equirect> {
    let img = image::load_from_memory_with_format(bytes, image::ImageFormat::OpenExr)
        .map_err(|e| RenderError::Asset(format!("failed to load EXR: {e}")))?
        .into_rgb32f();
    Ok(Equirect { width: img.width(), height: img.height(), rgb: img.as_raw().clone() })
}

/// Renders an equirect into a 6-face `Rgba16Float` cube with a full mip chain.
pub fn equirect_to_cubemap(gpu: &Gpu, equirect: &Equirect, face_size: u32) -> Result<IblTexture> {
    let dims = (equirect.width, equirect.height);
    let src = texture_2d(gpu, "equirect source", dims, 1, 1, wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST);
    let texels = equirect.rgb.chunks_exact(3).flat_map(|c| [c[0], c[1], c[2], 1.0]);
    write_rgba16(gpu, &src, 0, dims, &f16_bytes(texels));
    let src_view = src.create_view(&Default::default());
    let sampler = linear_sampler(gpu, wgpu::AddressMode::Repeat);

    let pipeline = build_pipeline(gpu, "equirect to cube", EQUIRECT_FRAG, CUBE_FORMAT)?;
    let cube = create_cube(gpu, "equirect cube", face_size, mip_level_count(face_size));
    let textures = texture_group(gpu, &pipeline, 1, &src_view, &sampler);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    for face in 0..6u32 {
        let params = uniform_group(gpu, &pipeline, &FaceParams { face: face as i32 });
        draw_fullscreen(&mut encoder, &pipeline, &face_view(&cube.texture, 0, face), &[&params, &textures]);
    }
    gpu.queue.submit([encoder.finish()]);
    build_cube_mipmaps(gpu, &cube)?;
    Ok(cube)
}

/// One GGX-prefiltered single-level cube per roughness step; step `i` has size `max(base_size >> i, 8)`.
pub fn prefilter_cubemap_ggx(gpu: &Gpu, src: &IblTexture, levels: u32, base_size: u32) -> Result<Vec<IblTexture>> {
    build_cube_mipmaps(gpu, src)?;
    let pipeline = build_pipeline(gpu, "ggx prefilter", PREFILTER_FRAG, CUBE_FORMAT)?;
    let sampler = linear_sampler(gpu, wgpu::AddressMode::ClampToEdge);
    let textures = texture_group(gpu, &pipeline, 1, &src.view, &sampler);
    let src_face_size = src.texture.width() as f32;
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    let mut out = Vec::new();
    for level in 0..levels {
        let roughness = level as f32 / levels.saturating_sub(1).max(1) as f32;
        let cube = create_cube(gpu, "ggx prefiltered cube", (base_size >> level).max(8), 1);
        for face in 0..6u32 {
            let params = uniform_group(gpu, &pipeline, &PrefilterParams { face: face as i32, roughness, src_face_size });
            draw_fullscreen(&mut encoder, &pipeline, &face_view(&cube.texture, 0, face), &[&params, &textures]);
        }
        out.push(cube);
    }
    gpu.queue.submit([encoder.finish()]);
    Ok(out)
}

/// Cosine-weighted hemispherical convolution of `src` (diffuse IBL), single level.
pub fn compute_irradiance_cube(gpu: &Gpu, src: &IblTexture, face_size: u32) -> Result<IblTexture> {
    let pipeline = build_pipeline(gpu, "irradiance", IRRADIANCE_FRAG, CUBE_FORMAT)?;
    let sampler = linear_sampler(gpu, wgpu::AddressMode::ClampToEdge);
    let textures = texture_group(gpu, &pipeline, 1, &src.view, &sampler);
    let cube = create_cube(gpu, "irradiance cube", face_size, 1);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    for face in 0..6u32 {
        let params = uniform_group(gpu, &pipeline, &FaceParams { face: face as i32 });
        draw_fullscreen(&mut encoder, &pipeline, &face_view(&cube.texture, 0, face), &[&params, &textures]);
    }
    gpu.queue.submit([encoder.finish()]);
    Ok(cube)
}

/// Copies each prefiltered cube into the matching mip of one cube with a full mip chain. Level sizes must
/// match (`base_size >> i`), which holds for the 256 base and six levels.
pub fn stitch_prefiltered_into_cube(gpu: &Gpu, prefiltered: &[IblTexture], base_size: u32) -> Result<IblTexture> {
    let dst = create_cube(gpu, "specular env cube", base_size, mip_level_count(base_size));
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    for (level, src) in prefiltered.iter().enumerate() {
        let size = src.texture.width();
        let expected = (base_size >> level).max(1);
        if size != expected {
            return Err(RenderError::Asset(format!("prefiltered level {level} has size {size}, expected {expected}")));
        }
        let mut dst_copy = dst.texture.as_image_copy();
        dst_copy.mip_level = level as u32;
        encoder.copy_texture_to_texture(
            src.texture.as_image_copy(),
            dst_copy,
            wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 6 },
        );
    }
    gpu.queue.submit([encoder.finish()]);
    Ok(dst)
}

/// Specular (GGX mip chain) and irradiance cubes from an HDR equirect EXR.
pub fn build_environment_cubes(gpu: &Gpu, exr: &[u8]) -> Result<EnvCubes> {
    let equirect = load_exr_equirect(exr)?;
    let src = equirect_to_cubemap(gpu, &equirect, 512)?;
    let prefiltered = prefilter_cubemap_ggx(gpu, &src, PREFILTER_ROUGHNESS_LEVELS, 256)?;
    let specular = stitch_prefiltered_into_cube(gpu, &prefiltered, 256)?;
    let irradiance = compute_irradiance_cube(gpu, &src, IRRADIANCE_FACE_SIZE)?;
    Ok(EnvCubes { specular, irradiance })
}
