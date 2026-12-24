//! SFScene draw side: mesh draws, vertex points and shadow casters, using the shaders under `shaders/sf_scene/`.
//!
//! Each draw has one uniform block (`Params`, set 0) and one bind group of fixed texture slots (set 1, see
//! `sf_params.glsl`). A wgpu stage offers 16 sampled textures, so each layer's maps are packed into two RGBA
//! textures when a mesh is uploaded, and the blender masks, opacity, emissive and transmissive maps of the whole
//! material into two more. A map the material lacks becomes its constant.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use encase::ShaderType;
use glam::{Mat3, Mat4, Vec3};
use wgpu::util::DeviceExt;

use super::load::{AlphaMode, LayerDef, MAX_LAYERS, MatDef, SfScene, SfVertex, TexKind};
use super::material::UvTarget;
use crate::backend::fo4::uniform_buffer;
use crate::backend::sf::SfLighting;
use crate::error::{RenderError, Result};
use crate::frame::{COLOR_FORMAT, DEPTH_FORMAT, FrameInfo, FrameState, NORMAL_FORMAT, begin_scene_pass};
use crate::gpu::Gpu;
use crate::ibl::{self, EnvCubes, IblTexture};
use crate::scene::SceneRenderer;
use crate::shader::{M4, V4, glsl_module, resolve_includes};
use crate::texture::{
    DecodedTexture, Texture2d, decode_texture, file_decodes_srgb_to_linear, srgb_bytes_to_linear, upload_decoded,
};
use image::imageops::{FilterType, resize};
use crate::toggles::RenderToggles;

macro_rules! shader_files {
    ($($name:literal),* $(,)?) => {
        [$(($name, include_str!(concat!("../../../shaders/", $name)))),*]
    };
}

const SHADER_FILES: [(&str, &str); 12] = shader_files![
    "compose/starfield_default.vert",
    "includes/lighting.glsl",
    "includes/color_space.glsl",
    "includes/output.glsl",
    "includes/studio_rig.glsl",
    "materials/starfield_brdf.glsl",
    "materials/starfield_layered.glsl",
    "sf_scene/sf_params.glsl",
    "sf_scene/sf_scene.vert",
    "sf_scene/sf_scene.frag",
    "sf_scene/sf_points.vert",
    "sf_scene/sf_points.frag",
];

const LUT_SIZE: u32 = 512;
const LUT_SAMPLES: u32 = 1024;


/// Polygon offset `(-2, -2)` of the transparent pass.
const BLENDED_DEPTH_BIAS: i32 = -2;
const POINT_SIZE_PX: f32 = 3.0;

const VERTEX_STRIDE: u64 = std::mem::size_of::<SfVertex>() as u64;
const VERTEX_ATTRIBUTES: [wgpu::VertexAttribute; 7] = wgpu::vertex_attr_array![
    0 => Float32x3, 1 => Float32x3, 2 => Float32x3, 3 => Float32x3, 4 => Float32x4, 5 => Float32x2, 6 => Float32x2
];

// Texture slots of set 1 (surface A 0..3, surface B 4..7, masks 8, effects 9..11, then the rest).
const SLOT_LUT: u32 = 12;
const SLOT_SPECULAR_CUBE: u32 = 13;
const SLOT_IRRADIANCE_CUBE: u32 = 14;
const SLOT_SHADOW: u32 = 15;
const SLOT_REPEAT_SAMPLER: u32 = 16;
const SLOT_CLAMP_SAMPLER: u32 = 17;

/// A shader of this program with its includes resolved (`sf_scene/…`, or the FO4 backend's vertex stage
/// `compose/starfield_default.vert`).
pub(crate) fn compose(name: &str) -> Result<String> {
    let files: HashMap<String, String> =
        SHADER_FILES.iter().map(|(name, text)| ((*name).to_owned(), text.replace("\r\n", "\n"))).collect();
    resolve_includes(&files[name], &files)
}

/// The set-1 layout of `sf_scene.frag`.
pub(crate) fn textures_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let mut entries: Vec<_> = (0..=SLOT_LUT).map(|b| texture_entry(b, wgpu::TextureViewDimension::D2)).collect();
    entries.push(texture_entry(SLOT_SPECULAR_CUBE, wgpu::TextureViewDimension::Cube));
    entries.push(texture_entry(SLOT_IRRADIANCE_CUBE, wgpu::TextureViewDimension::Cube));
    entries.push(texture_entry(SLOT_SHADOW, wgpu::TextureViewDimension::D2));
    entries.push(sampler_entry(SLOT_REPEAT_SAMPLER));
    entries.push(sampler_entry(SLOT_CLAMP_SAMPLER));
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("sf textures"), entries: &entries })
}

/// What set 1 binds besides the material: BRDF LUT, specular and irradiance cubes, shadow map, samplers.
pub(crate) struct SharedViews<'a> {
    pub lut: &'a wgpu::TextureView,
    pub specular: &'a wgpu::TextureView,
    pub irradiance: &'a wgpu::TextureView,
    pub shadow: &'a wgpu::TextureView,
    pub repeat: &'a wgpu::Sampler,
    pub clamp: &'a wgpu::Sampler,
}

/// Set 1: the packed material textures in slot order, then `shared`.
pub(crate) fn textures_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    packed: &PackedTextures,
    shared: &SharedViews,
) -> wgpu::BindGroup {
    let mut views: Vec<&wgpu::TextureView> = Vec::new();
    views.extend(packed.views());
    views.extend([shared.lut, shared.specular, shared.irradiance, shared.shadow]);
    let mut entries: Vec<wgpu::BindGroupEntry> = views
        .into_iter()
        .enumerate()
        .map(|(binding, view)| wgpu::BindGroupEntry { binding: binding as u32, resource: wgpu::BindingResource::TextureView(view) })
        .collect();
    entries.push(wgpu::BindGroupEntry { binding: SLOT_REPEAT_SAMPLER, resource: wgpu::BindingResource::Sampler(shared.repeat) });
    entries.push(wgpu::BindGroupEntry { binding: SLOT_CLAMP_SAMPLER, resource: wgpu::BindingResource::Sampler(shared.clamp) });
    device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("sf textures"), layout, entries: &entries })
}

fn flag(value: bool) -> f32 {
    f32::from(u8::from(value))
}

/// Mirror of the `Params` block in `shaders/sf_scene/sf_params.glsl` (member order is the layout).
#[derive(ShaderType)]
pub(crate) struct SfSceneParams {
    model: M4,
    view: M4,
    proj: M4,
    normal_mat: M4,
    light_space: M4,
    key_dir_world: V4,
    key_color: V4,
    fill_dir_world: V4,
    fill_color: V4,
    mirror_dir_world: V4,
    mirror_color: V4,
    ambient_sky: V4,
    ambient_ground: V4,
    scalars0: V4,
    scalars1: V4,
    toggles0: V4,
    toggles1: V4,
    mesh: V4,
    layer_uv: [V4; MAX_LAYERS],
    layer_tint: [V4; MAX_LAYERS],
    layer_misc: [V4; MAX_LAYERS],
    blend_a: [V4; MAX_LAYERS],
    blend_b: [V4; MAX_LAYERS],
    blend_c: [V4; MAX_LAYERS],
    mask_uv: [V4; MAX_LAYERS],
    mask_misc: [V4; MAX_LAYERS],
    emissive: V4,
    effect_sel: V4,
    translucency: V4,
    emissive2: V4,
    emissive3: V4,
    emitter2: V4,
    emitter3: V4,
}

/// Mirror of the `Params` block in `shaders/sf_scene/sf_points.vert`.
#[derive(ShaderType)]
struct PointParams {
    mvp: M4,
    point: V4,
}

fn v4(xyz: Vec3, w: f32) -> V4 {
    V4([xyz.x, xyz.y, xyz.z, w])
}

// GPU buffers and packed textures of one `RenderMesh`; `SfBackend` keeps them parallel to `scene.meshes`.
pub(crate) struct MeshBuffers {
    pub vertex: wgpu::Buffer,
    pub index: wgpu::Buffer,
    pub index_count: u32,
    pub vertex_count: u32,
    textures: PackedTextures,
}

/// The packed material textures of set 1 (see `sf_params.glsl`); shared with the FO4 backend's Starfield path.
#[derive(Debug, Clone)]
pub struct PackedTextures {
    surface_a: [Arc<Texture2d>; MAX_LAYERS],
    surface_b: [Arc<Texture2d>; MAX_LAYERS],
    masks: Arc<Texture2d>,
    /// Emissive of the first, second and third emitter layer (rgb); the first also carries transmissive (a).
    effects: [Arc<Texture2d>; 3],
}

impl PackedTextures {
    /// The packed maps in binding order.
    pub(crate) fn views(&self) -> impl Iterator<Item = &wgpu::TextureView> {
        self.surface_a.iter().chain(&self.surface_b).chain([&self.masks]).chain(&self.effects).map(|t| &t.view)
    }
}

/// One channel of a packed texture: channel `channel` of the map at material path `path`, or `value` (0..1)
/// without one. `colour` maps (albedo, emissive) must reach the shader linear.
#[derive(Debug, Clone, PartialEq)]
struct ChannelSource {
    path: Option<String>,
    channel: usize,
    value: f32,
    colour: bool,
}

/// A decoded map and whether the decoder already made it linear (an sRGB-flagged DDS).
pub(crate) type LoadedMap = (Arc<DecodedTexture>, bool);

/// Decodes each material texture path once (through `load`) and packs each distinct channel layout once.
pub(crate) struct PackCache<'a, F: FnMut(&str) -> Option<LoadedMap>> {
    gpu: &'a Gpu,
    load: F,
    decoded: HashMap<String, Option<LoadedMap>>,
    packed: HashMap<String, Arc<Texture2d>>,
}

impl<'a, F: FnMut(&str) -> Option<LoadedMap>> PackCache<'a, F> {
    pub fn new(gpu: &'a Gpu, load: F) -> Self {
        Self { gpu, load, decoded: HashMap::new(), packed: HashMap::new() }
    }

    /// `source`'s map, linearised when it is a colour map the decoder left encoded (no sRGB flag), so every
    /// colour map is decoded exactly once.
    fn linear_colour(&mut self, source: &ChannelSource) -> Option<Arc<DecodedTexture>> {
        let path = source.path.as_ref()?;
        let load = &mut self.load;
        let (map, linear) = self.decoded.entry(path.clone()).or_insert_with(|| load(path)).clone()?;
        if !source.colour || linear {
            return Some(map);
        }
        let mut converted = (*map).clone();
        srgb_bytes_to_linear(&mut converted.rgba);
        Some(Arc::new(converted))
    }

    /// Packs four channels at the size of the largest map among them (1x1 when all are constants).
    fn pack(&mut self, sources: [ChannelSource; 4]) -> Arc<Texture2d> {
        let id = format!("{sources:?}");
        if let Some(hit) = self.packed.get(&id) {
            return hit.clone();
        }
        let maps: Vec<Option<Arc<DecodedTexture>>> = sources.iter().map(|s| self.linear_colour(s)).collect();
        let size = maps
            .iter()
            .flatten()
            .map(|m| (m.width, m.height))
            .max_by_key(|&(w, h)| u64::from(w) * u64::from(h))
            .unwrap_or((1, 1));
        let texels = (size.0 * size.1) as usize;
        let planes: Vec<Vec<u8>> = sources
            .iter()
            .zip(&maps)
            .map(|(source, map)| match map {
                Some(map) => channel_plane(map, size, source.channel),
                None => vec![unorm8(source.value); texels],
            })
            .collect();
        let mut rgba = Vec::with_capacity(texels * 4);
        for texel in 0..texels {
            rgba.extend(planes.iter().map(|plane| plane[texel]));
        }
        let texture = upload_decoded(self.gpu, &DecodedTexture { width: size.0, height: size.1, rgba }, true);
        self.packed.insert(id, texture.clone());
        texture
    }

    /// The material's set-1 textures; a map the material lacks or that fails to load becomes its constant.
    pub fn pack_material(&mut self, mat: &MatDef) -> PackedTextures {
        let surface_a = std::array::from_fn(|i| {
            self.pack([
                source(mat, i, TexKind::Albedo, 0),
                source(mat, i, TexKind::Albedo, 1),
                source(mat, i, TexKind::Albedo, 2),
                source(mat, i, TexKind::Ao, 0),
            ])
        });
        let surface_b = std::array::from_fn(|i| {
            self.pack([
                source(mat, i, TexKind::Normal, 0),
                source(mat, i, TexKind::Normal, 1),
                source(mat, i, TexKind::Roughness, 0),
                source(mat, i, TexKind::Metalness, 0),
            ])
        });
        let mask = |layer: usize| {
            let blender = mat.blenders.get(layer - 1);
            let path = blender.map(|b| b.mask.path.clone()).filter(|p| !p.is_empty());
            ChannelSource { path, channel: 0, value: blender.map_or(1.0, |b| b.mask.value[0]), colour: false }
        };
        let masks = self.pack([mask(1), mask(2), mask(3), source(mat, clamp_layer(mat.opacity_layer), TexKind::Opacity, 0)]);
        let e = &mat.emissive;
        let emitters = [e.layer, e.extra[0].layer, e.extra[1].layer].map(clamp_layer);
        let effects = std::array::from_fn(|i| {
            let alpha = if i == 0 {
                source(mat, clamp_layer(mat.translucency.layer), TexKind::Transmissive, 0)
            } else {
                ChannelSource { path: None, channel: 0, value: 0.0, colour: false }
            };
            self.pack([
                source(mat, emitters[i], TexKind::Emissive, 0),
                source(mat, emitters[i], TexKind::Emissive, 1),
                source(mat, emitters[i], TexKind::Emissive, 2),
                alpha,
            ])
        });
        PackedTextures { surface_a, surface_b, masks, effects }
    }
}

fn clamp_layer(layer: usize) -> usize {
    layer.min(MAX_LAYERS - 1)
}

fn unorm8(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Channel `channel` of `map` at `size`, resampled when the sizes differ.
fn channel_plane(map: &DecodedTexture, size: (u32, u32), channel: usize) -> Vec<u8> {
    let resized;
    let rgba = if (map.width, map.height) == size {
        &map.rgba
    } else {
        let image = image::RgbaImage::from_raw(map.width, map.height, map.rgba.clone())
            .expect("decoded texture has width * height * 4 bytes");
        resized = resize(&image, size.0, size.1, FilterType::Triangle).into_raw();
        &resized
    };
    rgba.chunks_exact(4).map(|px| px[channel]).collect()
}

fn source(mat: &MatDef, layer: usize, kind: TexKind, channel: usize) -> ChannelSource {
    let default = LayerDef::default();
    let def = mat.layers.get(layer).unwrap_or(&default).texture(kind);
    let colour = matches!(kind, TexKind::Albedo | TexKind::Emissive);
    let path = Some(def.path.clone()).filter(|p| !p.is_empty());
    ChannelSource { path, channel, value: def.value[channel], colour }
}

pub(crate) fn upload_meshes(gpu: &Gpu, scene: &SfScene, range: Range<usize>) -> Vec<MeshBuffers> {
    let mut cache = PackCache::new(gpu, |path: &str| {
        let file = scene.texture_paths.get(&path.to_lowercase())?;
        Some((Arc::new(decode_texture(file)?), file_decodes_srgb_to_linear(file)))
    });
    scene.meshes[range]
        .iter()
        .map(|mesh| {
            let indices: Vec<u32> = mesh.triangles.iter().flatten().copied().collect();
            let vertex = gpu.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("sf vertices"),
                contents: bytemuck::cast_slice(&mesh.vertices),
                usage: wgpu::BufferUsages::VERTEX,
            });
            let index = gpu.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("sf indices"),
                contents: bytemuck::cast_slice(&indices),
                usage: wgpu::BufferUsages::INDEX,
            });
            MeshBuffers {
                vertex,
                index,
                index_count: indices.len() as u32,
                vertex_count: mesh.vertices.len() as u32,
                textures: cache.pack_material(&mesh.mat),
            }
        })
        .collect()
}

pub(crate) struct SfResources {
    params_layout: wgpu::BindGroupLayout,
    textures_layout: wgpu::BindGroupLayout,
    scene_layout: wgpu::PipelineLayout,
    scene_vert: wgpu::ShaderModule,
    scene_frag: wgpu::ShaderModule,
    points_layout: wgpu::PipelineLayout,
    points_vert: wgpu::ShaderModule,
    points_frag: wgpu::ShaderModule,
    /// Opaque, then blended.
    scene_pipelines: [Option<wgpu::RenderPipeline>; 2],
    points_pipeline: Option<wgpu::RenderPipeline>,
    repeat: wgpu::Sampler,
    clamp: wgpu::Sampler,
    shadow_placeholder: wgpu::TextureView,
    empty_cube: wgpu::TextureView,
    brdf_lut: IblTexture,
}

fn texture_entry(binding: u32, dimension: wgpu::TextureViewDimension) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: dimension,
            multisampled: false,
        },
        count: None,
    }
}

fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

fn uniform_layout(device: &wgpu::Device, label: &str, visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(label),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility,
            ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        }],
    })
}

impl SfResources {
    pub fn new(gpu: &Gpu) -> Result<Self> {
        let device = &gpu.device;
        let params_layout = uniform_layout(device, "sf params", wgpu::ShaderStages::VERTEX_FRAGMENT);
        let textures_layout = textures_layout(device);
        let scene_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("sf scene"),
            bind_group_layouts: &[Some(&params_layout), Some(&textures_layout)],
            immediate_size: 0,
        });
        let points_params_layout = uniform_layout(device, "sf points params", wgpu::ShaderStages::VERTEX);
        let points_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("sf points"),
            bind_group_layouts: &[Some(&points_params_layout)],
            immediate_size: 0,
        });

        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let (vertex, fragment) = (wgpu::naga::ShaderStage::Vertex, wgpu::naga::ShaderStage::Fragment);
        let scene_vert = glsl_module(device, "sf_scene.vert", &compose("sf_scene/sf_scene.vert")?, vertex);
        let scene_frag = glsl_module(device, "sf_scene.frag", &compose("sf_scene/sf_scene.frag")?, fragment);
        let points_vert = glsl_module(device, "sf_points.vert", &compose("sf_scene/sf_points.vert")?, vertex);
        let points_frag = glsl_module(device, "sf_points.frag", &compose("sf_scene/sf_points.frag")?, fragment);
        if let Some(err) = pollster::block_on(scope.pop()) {
            return Err(RenderError::Asset(format!("sf scene shaders failed validation: {err}")));
        }

        let repeat = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            address_mode_w: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 16,
            ..Default::default()
        });
        let clamp = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let shadow_placeholder = device
            .create_texture_with_data(
                &gpu.queue,
                &wgpu::TextureDescriptor {
                    label: Some("sf shadow placeholder"),
                    size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::R16Float,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                &half::f16::ONE.to_le_bytes(),
            )
            .create_view(&wgpu::TextureViewDescriptor::default());
        let empty_cube = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("sf empty cube"),
                size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 6 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::Cube), ..Default::default() });

        Ok(Self {
            params_layout,
            textures_layout,
            scene_layout,
            scene_vert,
            scene_frag,
            points_layout,
            points_vert,
            points_frag,
            scene_pipelines: [None, None],
            points_pipeline: None,
            repeat,
            clamp,
            shadow_placeholder,
            empty_cube,
            brdf_lut: ibl::generate_sf_brdf_lut(gpu, LUT_SIZE, LUT_SAMPLES),
        })
    }

    fn scene_pipeline(&mut self, device: &wgpu::Device, blended: bool) -> Result<wgpu::RenderPipeline> {
        let slot = usize::from(blended);
        if let Some(pipeline) = &self.scene_pipelines[slot] {
            return Ok(pipeline.clone());
        }
        // The shader writes premultiplied colour and normal for blended draws.
        let blend = blended.then_some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING);
        let target = |format| Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL });
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("sf scene"),
            layout: Some(&self.scene_layout),
            vertex: wgpu::VertexState {
                module: &self.scene_vert,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: VERTEX_STRIDE,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &VERTEX_ATTRIBUTES,
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &self.scene_frag,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                targets: &[target(COLOR_FORMAT), target(NORMAL_FORMAT)],
            }),
            // Starfield .mesh winding is culled by the editor's default state, so both sides are drawn.
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                // Blended meshes keep writing depth, so later decals lose to earlier ones.
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: if blended {
                    wgpu::DepthBiasState { constant: BLENDED_DEPTH_BIAS, slope_scale: BLENDED_DEPTH_BIAS as f32, clamp: 0.0 }
                } else {
                    Default::default()
                },
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        if let Some(err) = pollster::block_on(scope.pop()) {
            return Err(RenderError::Asset(format!("sf scene pipeline failed validation: {err}")));
        }
        self.scene_pipelines[slot] = Some(pipeline.clone());
        Ok(pipeline)
    }

    fn points_pipeline(&mut self, device: &wgpu::Device) -> Result<wgpu::RenderPipeline> {
        if let Some(pipeline) = &self.points_pipeline {
            return Ok(pipeline.clone());
        }
        let position = [wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 0, shader_location: 0 }];
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("sf points"),
            layout: Some(&self.points_layout),
            vertex: wgpu::VertexState {
                module: &self.points_vert,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: VERTEX_STRIDE,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &position,
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &self.points_frag,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                // The points program has one output, so the normal attachment is left alone.
                targets: &[
                    Some(wgpu::ColorTargetState { format: COLOR_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL }),
                    Some(wgpu::ColorTargetState { format: NORMAL_FORMAT, blend: None, write_mask: wgpu::ColorWrites::empty() }),
                ],
            }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        if let Some(err) = pollster::block_on(scope.pop()) {
            return Err(RenderError::Asset(format!("sf points pipeline failed validation: {err}")));
        }
        self.points_pipeline = Some(pipeline.clone());
        Ok(pipeline)
    }

    fn textures_group(
        &self,
        device: &wgpu::Device,
        buffers: &MeshBuffers,
        env: Option<&EnvCubes>,
        shadow: Option<&wgpu::TextureView>,
    ) -> wgpu::BindGroup {
        let shared = SharedViews {
            lut: &self.brdf_lut.view,
            specular: env.map_or(&self.empty_cube, |e| &e.specular.view),
            irradiance: env.map_or(&self.empty_cube, |e| &e.irradiance.view),
            shadow: shadow.unwrap_or(&self.shadow_placeholder),
            repeat: &self.repeat,
            clamp: &self.clamp,
        };
        textures_group(device, &self.textures_layout, &buffers.textures, &shared)
    }
}

pub(crate) struct FrameGlobals {
    pub view: Mat4,
    pub proj: Mat4,
    pub light_space: Mat4,
    pub lighting: SfLighting,
    pub toggles: RenderToggles,
    pub has_cube: bool,
    pub shadow: bool,
    /// Seconds for UV scroll controllers.
    pub time: f32,
    /// The FO4 backend blends straight alpha; SFScene blends premultiplied.
    pub straight_alpha: bool,
}

fn uv_v4(uv: &super::material::UvStream) -> V4 {
    V4([uv.scale[0], uv.scale[1], uv.offset[0], uv.offset[1]])
}

fn alpha_mode_code(mode: AlphaMode) -> f32 {
    match mode {
        AlphaMode::Opaque => 0.0,
        AlphaMode::Test => 1.0,
        AlphaMode::Blend => 2.0,
    }
}

fn layer_index(index: usize) -> f32 {
    index.min(MAX_LAYERS - 1) as f32
}

fn mask_index(mask: Option<usize>) -> f32 {
    mask.map_or(-1.0, layer_index)
}

/// The draw's uniform block: frame lighting and toggles, then the resolved material.
pub(crate) fn mesh_params(g: &FrameGlobals, model: Mat4, mat: &MatDef) -> SfSceneParams {
    let l = &g.lighting.0;
    let t = &g.toggles;
    let model_view = Mat3::from_mat4(g.view * model);
    let normal_mat = Mat4::from_mat3(model_view.inverse().transpose());
    let emitter = &mat.emissive;
    let emissive_scale = emitter.scale();
    let [er, eg, eb, _] = emitter.tint;
    let extra = |i: usize| {
        let x = &emitter.extra[i];
        let [r, g, b, _] = x.tint;
        let s = if x.active { emissive_scale } else { 0.0 };
        (V4([r * s, g * s, b * s, flag(x.active)]), V4([layer_index(x.layer), mask_index(x.mask_layer), layer_index(x.blender + 1), x.mode as f32]))
    };
    let (emissive2, emitter2) = extra(0);
    let (emissive3, emitter3) = extra(1);

    let mut out = SfSceneParams {
        model: model.into(),
        view: g.view.into(),
        proj: g.proj.into(),
        normal_mat: normal_mat.into(),
        light_space: g.light_space.into(),
        key_dir_world: v4(l.light_dir0, 0.0),
        key_color: v4(l.light_col0, 0.0),
        fill_dir_world: v4(l.light_dir1, 0.0),
        fill_color: v4(l.studio_fill_col, 0.0),
        mirror_dir_world: v4(l.light_dir2, 0.0),
        mirror_color: v4(if l.mirror_light_enabled > 0.5 { l.light_col2 } else { Vec3::ZERO }, 0.0),
        ambient_sky: v4(l.ambient_sky, 0.0),
        ambient_ground: v4(l.ambient_ground, 0.0),
        scalars0: V4([t.shading.exposure, 0.0, mat.alpha_test_threshold, mat.overall_alpha]),
        scalars1: V4([flag(g.has_cube), flag(g.straight_alpha), flag(t.ssao), flag(g.shadow)]),
        toggles0: V4([flag(t.diffuse), flag(t.normal), flag(t.specular), flag(t.lighting)]),
        toggles1: V4([flag(t.vertex_colors), flag(t.env_map), 0.0, 0.0]),
        mesh: V4([
            mat.layers.len().min(MAX_LAYERS) as f32,
            alpha_mode_code(mat.alpha_mode()),
            flag(mat.is_glass || mat.is_effect),
            mat.blenders.len().min(MAX_LAYERS - 1) as f32,
        ]),
        layer_uv: [V4::default(); MAX_LAYERS],
        layer_tint: [V4::default(); MAX_LAYERS],
        layer_misc: [V4::default(); MAX_LAYERS],
        blend_a: [V4::default(); MAX_LAYERS],
        blend_b: [V4::default(); MAX_LAYERS],
        blend_c: [V4::default(); MAX_LAYERS],
        mask_uv: [V4([1.0, 1.0, 0.0, 0.0]); MAX_LAYERS],
        mask_misc: [V4::default(); MAX_LAYERS],
        emissive: V4([er * emissive_scale, eg * emissive_scale, eb * emissive_scale, flag(emissive_scale > 0.0)]),
        effect_sel: V4([
            layer_index(emitter.layer),
            mask_index(emitter.mask_layer),
            layer_index(mat.opacity_layer),
            layer_index(mat.translucency.layer),
        ]),
        translucency: V4([flag(mat.translucency.enabled), mat.translucency.scale, mat.translucency.width, emitter.clip_threshold]),
        emissive2,
        emissive3,
        emitter2,
        emitter3,
    };
    for (i, layer) in mat.layers.iter().take(MAX_LAYERS).enumerate() {
        out.layer_uv[i] = uv_v4(&layer.uv);
        out.layer_tint[i] = V4(layer.tint);
        out.layer_misc[i] = V4([layer.uv.channel as f32, layer.normal_intensity, flag(layer.vertex_tint), 0.0]);
    }
    for (i, b) in mat.blenders.iter().take(MAX_LAYERS - 1).enumerate() {
        let layer = i + 1;
        let vertex = b.vertex_channel.map_or(-1.0, |c| c as f32);
        out.blend_a[layer] = V4([b.mode as f32, b.mask_intensity, vertex, flag(b.additive_normal)]);
        let gates = &b.gates;
        out.blend_b[layer] = V4([flag(gates.albedo), flag(gates.normal), flag(gates.roughness), flag(gates.metalness)]);
        out.blend_c[layer] = V4([flag(gates.ao), flag(gates.opacity), b.position, b.contrast]);
        out.mask_uv[layer] = uv_v4(&b.mask_uv);
        out.mask_misc[layer] = V4([b.mask_uv.channel as f32, 0.0, 0.0, 0.0]);
    }
    for anim in &mat.uv_anims {
        let uv = match anim.target {
            UvTarget::Layer(i) if i < MAX_LAYERS => &mut out.layer_uv[i],
            UvTarget::Blender(i) if i + 1 < MAX_LAYERS => &mut out.mask_uv[i + 1],
            _ => continue,
        };
        let [x, y] = anim.offset(g.time, [uv.0[2], uv.0[3]]);
        (uv.0[2], uv.0[3]) = (x, y);
    }
    out
}

/// Opaque and alpha-tested meshes, then decals, effects and blended-opacity meshes.
pub(crate) fn draw_scene(renderer: &mut SceneRenderer, gpu: &Gpu, frame: &FrameInfo) -> Result<()> {
    let SceneRenderer { toggles, frame: state, .. } = renderer;
    let FrameState { targets, shadow, sf, .. } = state;
    let time = sf.animation_time();
    let Some(targets) = targets.as_ref() else { return Ok(()) };
    let Some(scene) = sf.scene.as_ref() else { return Ok(()) };
    let Some(res) = sf.resources.as_mut() else { return Ok(()) };
    let device = &gpu.device;

    let shadow_map = shadow.map.as_ref().filter(|_| toggles.shadows);
    let globals = FrameGlobals {
        view: frame.view,
        proj: frame.proj,
        light_space: shadow.light_space,
        lighting: sf.lighting,
        toggles: *toggles,
        has_cube: sf.env.is_some(),
        shadow: shadow_map.is_some(),
        time,
        straight_alpha: false,
    };
    let opaque = res.scene_pipeline(device, false)?;
    let blended = res.scene_pipeline(device, true)?;
    let env = sf.env.as_ref();

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("sf scene") });
    {
        let mut pass = begin_scene_pass(&mut encoder, targets, true);
        for (transparent, pipeline) in [(false, &opaque), (true, &blended)] {
            pass.set_pipeline(pipeline);
            for (mesh, buffers) in scene.meshes.iter().zip(&sf.buffers) {
                if !mesh.visible || (mesh.mat.alpha_mode() == AlphaMode::Blend) != transparent {
                    continue;
                }
                let params = uniform_buffer(device, &mesh_params(&globals, mesh.model, &mesh.mat));
                let params_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("sf params"),
                    layout: &res.params_layout,
                    entries: &[wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() }],
                });
                let textures = res.textures_group(device, buffers, env, shadow_map);
                pass.set_bind_group(0, &params_group, &[]);
                pass.set_bind_group(1, &textures, &[]);
                pass.set_vertex_buffer(0, buffers.vertex.slice(..));
                pass.set_index_buffer(buffers.index.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..buffers.index_count, 0, 0..1);
            }
        }
    }
    gpu.queue.submit([encoder.finish()]);
    Ok(())
}

/// Every visible mesh's vertices as small dots.
pub(crate) fn draw_points(renderer: &mut SceneRenderer, gpu: &Gpu, frame: &FrameInfo) -> Result<()> {
    let FrameState { targets, sf, .. } = &mut renderer.frame;
    let Some(targets) = targets.as_ref() else { return Ok(()) };
    let Some(scene) = sf.scene.as_ref() else { return Ok(()) };
    let Some(res) = sf.resources.as_mut() else { return Ok(()) };
    let device = &gpu.device;
    let pipeline = res.points_pipeline(device)?;
    let view_proj = frame.proj * frame.view;
    let params_layout = pipeline.get_bind_group_layout(0);

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("sf points") });
    {
        let mut pass = begin_scene_pass(&mut encoder, targets, false);
        pass.set_pipeline(&pipeline);
        for (mesh, buffers) in scene.meshes.iter().zip(&sf.buffers) {
            if !mesh.visible {
                continue;
            }
            let params = uniform_buffer(
                device,
                &PointParams {
                    mvp: (view_proj * mesh.model).into(),
                    point: V4([POINT_SIZE_PX, frame.width as f32, frame.height as f32, 0.0]),
                },
            );
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("sf points params"),
                layout: &params_layout,
                entries: &[wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() }],
            });
            pass.set_bind_group(0, &group, &[]);
            pass.set_vertex_buffer(0, buffers.vertex.slice(..));
            pass.draw(0..4, 0..buffers.vertex_count);
        }
    }
    gpu.queue.submit([encoder.finish()]);
    Ok(())
}
