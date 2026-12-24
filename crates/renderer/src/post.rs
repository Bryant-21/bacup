//! Shadow map, SSAO and composite passes.
//!
//! The shadow map is a 2048 px `R16Float` colour target (wgpu cannot linearly filter a depth texture, and the
//! FO4 program binds the map as a filterable float texture) with its own depth buffer. SSAO runs at half
//! resolution (`R8Unorm`), blurs twice and the composite pass multiplies the scene colour by the result.

use std::collections::HashMap;

use encase::ShaderType;
use glam::{Mat4, Vec3};
use wgpu::util::DeviceExt;

use crate::backend::fo4::uniform_buffer;
use crate::error::{RenderError, Result};
use crate::frame::{COLOR_FORMAT, DEPTH_FORMAT, FrameInfo, FrameState};
use crate::gpu::Gpu;
use crate::scene::{Mesh, SceneNode, SceneRenderer};
use crate::shader::{M4, V3, glsl_module};

macro_rules! shader_source {
    ($name:literal) => {
        include_str!(concat!("../shaders/", $name))
    };
}

const SHADOW_SIZE: u32 = 2048;
const SHADOW_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;
const AO_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;

const SSAO_RADIUS: f32 = 0.5;
const SSAO_BIAS: f32 = 0.025;
const SSAO_INTENSITY: f32 = 1.5;
const KERNEL_CAPACITY: usize = 32;

/// Hemisphere kernel: 16 recorded draws of a seeded Mersenne Twister, kept as constants so they never change.
const KERNEL: [[f64; 3]; 16] = [
    [0.02809176819095207, -0.09570102666820396, 0.02770650959067472],
    [-0.06352337366647011, 0.05427034704395831, 0.07765155720272672],
    [0.08499699891499264, -0.08952266381517901, 0.04572151560556373],
    [-0.1217570570868999, -0.07285752781594067, 0.06542982645618761],
    [-0.13719322142423693, -0.08726625515015783, 0.09415682487317892],
    [0.024917299544936464, -0.15499855963155537, 0.16335587256594442],
    [0.1189502843525051, -0.18971019690452826, 0.154885253008619],
    [0.24197377683912902, -0.1950908645327114, 0.09493811614987234],
    [0.36067971170712093, -0.12890495907232855, 0.03658200747731093],
    [-0.29757469320714763, 0.25640894774037526, 0.2227385123583154],
    [0.34481834293502267, 0.2579239389546372, 0.30101637983266005],
    [0.5112294387440067, -0.13125075699057093, 0.2982562023678466],
    [0.41187800234146865, 0.1481936479329843, 0.5387266107915094],
    [0.2775554664544367, 0.7340459819905262, 0.08221367447738967],
    [-0.699917511573449, -0.5417497914649573, 0.10262302097797953],
    [-0.534505999566545, -0.7981282033932562, 0.27801925720284476],
];

/// The 4x4 noise tile (red, green) from the same random sequence; blue is 0.
const NOISE: [[u8; 2]; 16] = [
    [43, 31],
    [43, 223],
    [40, 220],
    [159, 250],
    [113, 254],
    [245, 78],
    [51, 25],
    [28, 46],
    [188, 239],
    [110, 1],
    [193, 236],
    [34, 215],
    [254, 119],
    [46, 29],
    [8, 82],
    [76, 10],
];

#[derive(ShaderType)]
struct ShadowParams {
    u_light_mvp: M4,
}

#[derive(ShaderType)]
struct SsaoParams {
    projection: M4,
    inv_projection: M4,
    samples: [V3; KERNEL_CAPACITY],
    screen_width: f32,
    screen_height: f32,
    radius: f32,
    bias: f32,
    intensity: f32,
    num_samples: i32,
}

#[derive(ShaderType)]
struct BlurParams {
    texel_size_x: f32,
    texel_size_y: f32,
    blur_dir_x: f32,
    blur_dir_y: f32,
}

#[derive(ShaderType)]
struct CompositeParams {
    ao_enabled: f32,
}

/// Half-resolution AO targets; `a` holds the final blurred result.
struct AoTargets {
    size: (u32, u32),
    a: wgpu::TextureView,
    b: wgpu::TextureView,
}

pub(crate) struct PostResources {
    shadow_params_layout: wgpu::BindGroupLayout,
    shadow_pipeline_layout: wgpu::PipelineLayout,
    shadow_vert: wgpu::ShaderModule,
    shadow_frag: wgpu::ShaderModule,
    shadow_pipelines: HashMap<(u64, u64), wgpu::RenderPipeline>,
    shadow_color: wgpu::TextureView,
    shadow_depth: wgpu::TextureView,

    post_params_layout: wgpu::BindGroupLayout,
    ssao_textures_layout: wgpu::BindGroupLayout,
    blur_textures_layout: wgpu::BindGroupLayout,
    composite_textures_layout: wgpu::BindGroupLayout,
    ssao_pipeline: wgpu::RenderPipeline,
    blur_pipeline: wgpu::RenderPipeline,
    composite_pipeline: wgpu::RenderPipeline,
    nearest: wgpu::Sampler,
    linear: wgpu::Sampler,
    noise: wgpu::TextureView,
    ao: Option<AoTargets>,
}

fn params_layout(device: &wgpu::Device, label: &str, visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(label),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }],
    })
}

/// One texture + sampler pair per slot (bindings 2k and 2k+1); `filtered` slots use the linear sampler.
fn textures_layout(device: &wgpu::Device, label: &str, filtered: &[bool]) -> wgpu::BindGroupLayout {
    let mut entries = Vec::new();
    for (slot, &filtering) in filtered.iter().enumerate() {
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: 2 * slot as u32,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: filtering },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        });
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: 2 * slot as u32 + 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(if filtering {
                wgpu::SamplerBindingType::Filtering
            } else {
                wgpu::SamplerBindingType::NonFiltering
            }),
            count: None,
        });
    }
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some(label), entries: &entries })
}

fn render_texture(device: &wgpu::Device, label: &str, size: (u32, u32), format: wgpu::TextureFormat) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

fn fullscreen_pipeline(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::PipelineLayout,
    vert: &wgpu::ShaderModule,
    frag: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: vert,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: frag,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
        }),
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}

/// Sampler for these textures: repeat wrap, no mipmaps.
fn sampler(device: &wgpu::Device, filter: wgpu::FilterMode) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        address_mode_u: wgpu::AddressMode::Repeat,
        address_mode_v: wgpu::AddressMode::Repeat,
        address_mode_w: wgpu::AddressMode::Repeat,
        mag_filter: filter,
        min_filter: filter,
        ..Default::default()
    })
}

fn params_group(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, buffer: &wgpu::Buffer) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("post params"),
        layout,
        entries: &[wgpu::BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() }],
    })
}

fn textures_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    slots: &[(&wgpu::TextureView, &wgpu::Sampler)],
) -> wgpu::BindGroup {
    let mut entries = Vec::new();
    for (slot, (view, sampler)) in slots.iter().enumerate() {
        entries.push(wgpu::BindGroupEntry { binding: 2 * slot as u32, resource: wgpu::BindingResource::TextureView(view) });
        entries.push(wgpu::BindGroupEntry {
            binding: 2 * slot as u32 + 1,
            resource: wgpu::BindingResource::Sampler(sampler),
        });
    }
    device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("post textures"), layout, entries: &entries })
}

fn fullscreen_pass(
    encoder: &mut wgpu::CommandEncoder,
    label: &str,
    target: &wgpu::TextureView,
    pipeline: &wgpu::RenderPipeline,
    groups: [&wgpu::BindGroup; 2],
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::WHITE), store: wgpu::StoreOp::Store },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, groups[0], &[]);
    pass.set_bind_group(1, groups[1], &[]);
    pass.draw(0..3, 0..1);
}

impl PostResources {
    fn new(gpu: &Gpu) -> Result<Self> {
        let device = &gpu.device;
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let (vertex, fragment) = (wgpu::naga::ShaderStage::Vertex, wgpu::naga::ShaderStage::Fragment);
        // Shaders are LF; a CRLF checkout must not reach naga.
        let module = |label: &str, source: &str, stage| glsl_module(device, label, &source.replace("\r\n", "\n"), stage);
        let shadow_vert = module("shadow_depth.vert", shader_source!("shadow_depth.vert"), vertex);
        let shadow_frag = module("shadow_depth.frag", shader_source!("shadow_depth.frag"), fragment);
        let fullscreen_vert = module("ssao.vert", shader_source!("ssao.vert"), vertex);
        let ssao_frag = module("ssao.frag", shader_source!("ssao.frag"), fragment);
        let blur_frag = module("ssao_blur.frag", shader_source!("ssao_blur.frag"), fragment);
        let composite_frag = module("composite.frag", shader_source!("composite.frag"), fragment);

        let shadow_params_layout = params_layout(device, "shadow params", wgpu::ShaderStages::VERTEX);
        let post_params_layout = params_layout(device, "post params", wgpu::ShaderStages::FRAGMENT);
        let ssao_textures_layout = textures_layout(device, "ssao textures", &[false, false, false]);
        let blur_textures_layout = textures_layout(device, "ssao blur textures", &[true, false]);
        let composite_textures_layout = textures_layout(device, "composite textures", &[true, true]);
        let pipeline_layout = |label, textures: &wgpu::BindGroupLayout| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: &[Some(&post_params_layout), Some(textures)],
                immediate_size: 0,
            })
        };
        let shadow_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("shadow"),
            bind_group_layouts: &[Some(&shadow_params_layout)],
            immediate_size: 0,
        });
        let ssao_pipeline = fullscreen_pipeline(
            device,
            "ssao",
            &pipeline_layout("ssao", &ssao_textures_layout),
            &fullscreen_vert,
            &ssao_frag,
            AO_FORMAT,
        );
        let blur_pipeline = fullscreen_pipeline(
            device,
            "ssao blur",
            &pipeline_layout("ssao blur", &blur_textures_layout),
            &fullscreen_vert,
            &blur_frag,
            AO_FORMAT,
        );
        let composite_pipeline = fullscreen_pipeline(
            device,
            "composite",
            &pipeline_layout("composite", &composite_textures_layout),
            &fullscreen_vert,
            &composite_frag,
            COLOR_FORMAT,
        );
        if let Some(err) = pollster::block_on(scope.pop()) {
            return Err(RenderError::Asset(format!("post shaders failed validation: {err}")));
        }

        let noise_bytes: Vec<u8> = NOISE.iter().flat_map(|[r, g]| [*r, *g, 0, 255]).collect();
        let noise = device
            .create_texture_with_data(
                &gpu.queue,
                &wgpu::TextureDescriptor {
                    label: Some("ssao noise"),
                    size: wgpu::Extent3d { width: 4, height: 4, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                &noise_bytes,
            )
            .create_view(&wgpu::TextureViewDescriptor::default());

        let shadow_size = (SHADOW_SIZE, SHADOW_SIZE);
        Ok(Self {
            shadow_params_layout,
            shadow_pipeline_layout,
            shadow_vert,
            shadow_frag,
            shadow_pipelines: HashMap::new(),
            shadow_color: render_texture(device, "shadow map", shadow_size, SHADOW_FORMAT),
            shadow_depth: render_texture(device, "shadow depth", shadow_size, DEPTH_FORMAT),
            post_params_layout,
            ssao_textures_layout,
            blur_textures_layout,
            composite_textures_layout,
            ssao_pipeline,
            blur_pipeline,
            composite_pipeline,
            nearest: sampler(device, wgpu::FilterMode::Nearest),
            linear: sampler(device, wgpu::FilterMode::Linear),
            noise,
            ao: None,
        })
    }

    /// Depth-only pipeline for meshes whose vertex buffer has this stride and position offset.
    fn shadow_pipeline(&mut self, device: &wgpu::Device, stride: u64, position_offset: u64) -> Result<wgpu::RenderPipeline> {
        if let Some(pipeline) = self.shadow_pipelines.get(&(stride, position_offset)) {
            return Ok(pipeline.clone());
        }
        let attributes =
            [wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: position_offset, shader_location: 0 }];
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shadow depth"),
            layout: Some(&self.shadow_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &self.shadow_vert,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: stride,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &attributes,
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &self.shadow_frag,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: SHADOW_FORMAT,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            // Front-face culling reduces peter-panning.
            primitive: wgpu::PrimitiveState { cull_mode: Some(wgpu::Face::Front), ..Default::default() },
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
            return Err(RenderError::Asset(format!("shadow pipeline failed validation: {err}")));
        }
        self.shadow_pipelines.insert((stride, position_offset), pipeline.clone());
        Ok(pipeline)
    }

    /// Half-resolution AO targets for a full-resolution size.
    fn ensure_ao(&mut self, device: &wgpu::Device, full: (u32, u32)) {
        let size = ((full.0 / 2).max(1), (full.1 / 2).max(1));
        if self.ao.as_ref().is_none_or(|ao| ao.size != size) {
            self.ao = Some(AoTargets {
                size,
                a: render_texture(device, "ssao", size, AO_FORMAT),
                b: render_texture(device, "ssao blur", size, AO_FORMAT),
            });
        }
    }
}

fn resources<'a>(slot: &'a mut Option<PostResources>, gpu: &Gpu) -> Result<&'a mut PostResources> {
    if slot.is_none() {
        *slot = Some(PostResources::new(gpu)?);
    }
    slot.as_mut().ok_or_else(|| RenderError::Asset("post resources missing".to_owned()))
}

/// Union of the visible mesh nodes' bounding spheres.
fn scene_bounds(node: &SceneNode, lo: &mut Vec3, hi: &mut Vec3) {
    if !node.visible {
        return;
    }
    if !node.meshes.is_empty() && node.bound_radius > 0.0 {
        *lo = lo.min(node.bound_center - Vec3::splat(node.bound_radius));
        *hi = hi.max(node.bound_center + Vec3::splat(node.bound_radius));
    }
    for child in &node.children {
        scene_bounds(child, lo, hi);
    }
}

struct ShadowDraw<'a, 'p> {
    device: &'a wgpu::Device,
    res: &'a mut PostResources,
    light_vp: Mat4,
    pass: &'a mut wgpu::RenderPass<'p>,
    error: Option<RenderError>,
}

impl ShadowDraw<'_, '_> {
    fn node(&mut self, node: &SceneNode) {
        if !node.visible {
            return;
        }
        for mesh in &node.meshes {
            // Blended meshes cast no shadow.
            if self.error.is_none()
                && mesh.material.alpha_flags & 8 == 0
                && let Err(err) = self.mesh(node.world, mesh)
            {
                self.error = Some(err);
            }
        }
        for child in &node.children {
            self.node(child);
        }
    }

    fn mesh(&mut self, model: Mat4, mesh: &Mesh) -> Result<()> {
        let Some(position) = mesh.layout.attrs.iter().find(|a| a.name == "in_position") else { return Ok(()) };
        let buffers = (&mesh.vertex_buffer, &mesh.index_buffer, mesh.index_count);
        self.draw(model, buffers, mesh.layout.stride, position.offset)
    }

    fn draw(
        &mut self,
        model: Mat4,
        (vertex, index, index_count): (&wgpu::Buffer, &wgpu::Buffer, u32),
        stride: u64,
        position_offset: u64,
    ) -> Result<()> {
        let pipeline = self.res.shadow_pipeline(self.device, stride, position_offset)?;
        let params = uniform_buffer(self.device, &ShadowParams { u_light_mvp: (self.light_vp * model).into() });
        let group = params_group(self.device, &self.res.shadow_params_layout, &params);
        self.pass.set_pipeline(&pipeline);
        self.pass.set_bind_group(0, &group, &[]);
        self.pass.set_vertex_buffer(0, vertex.slice(..));
        self.pass.set_index_buffer(index.slice(..), wgpu::IndexFormat::Uint32);
        self.pass.draw_indexed(0..index_count, 0, 0..1);
        Ok(())
    }
}

/// Renders the scene from the key light into the shadow map and publishes it on `FrameState::shadow`.
/// It re-renders every frame instead of caching on the light direction.
pub(crate) fn render_shadows(renderer: &mut SceneRenderer, gpu: &Gpu, _frame: &FrameInfo) -> Result<()> {
    let SceneRenderer { scene_root, toggles, frame: state, .. } = renderer;
    let Some(root) = scene_root.as_ref().filter(|_| toggles.shadows) else { return Ok(()) };
    let (mut lo, mut hi) = (Vec3::splat(1e10), Vec3::splat(-1e10));
    scene_bounds(root, &mut lo, &mut hi);
    if lo.x > hi.x {
        return Ok(());
    }
    let center = (lo + hi) * 0.5;
    let mut extent = (hi - lo).length() * 0.5;
    if extent < 0.01 {
        extent = 10.0;
    }
    let light_pos = center + state.lighting.light_dir0.normalize() * extent * 2.0;
    let light_view = glam::camera::rh::view::look_at_mat4(light_pos, center, Vec3::Z);
    let light_proj = glam::camera::rh::proj::directx::orthographic(-extent, extent, -extent, extent, 0.1, extent * 4.0);
    let light_vp = light_proj * light_view;

    let FrameState { post, shadow, sf, .. } = state;
    let res = resources(post, gpu)?;
    let (map, depth) = (res.shadow_color.clone(), res.shadow_depth.clone());
    let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("shadow map") });
    let error = {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("shadow map"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &map,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::WHITE), store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let mut draw = ShadowDraw { device: &gpu.device, res, light_vp, pass: &mut pass, error: None };
        if sf.has_scene() {
            // The Starfield backend casts from its own meshes; the FO4-shaped scene only supplies the bounds.
            for caster in sf.shadow_casters() {
                if draw.error.is_none()
                    && let Err(err) = draw.draw(caster.model, (caster.vertex, caster.index, caster.index_count), caster.stride, 0)
                {
                    draw.error = Some(err);
                }
            }
        } else {
            draw.node(root);
        }
        draw.error
    };
    gpu.queue.submit([encoder.finish()]);
    shadow.map = Some(map);
    shadow.light_space = light_vp;
    error.map_or(Ok(()), Err)
}

/// Half-resolution SSAO of the scene depth and normals, blurred horizontally then vertically.
pub(crate) fn render_ssao(renderer: &mut SceneRenderer, gpu: &Gpu, frame: &FrameInfo) -> Result<()> {
    let SceneRenderer { scene_root, toggles, frame: state, .. } = renderer;
    if !toggles.ssao || (scene_root.is_none() && !state.sf.has_scene()) {
        return Ok(());
    }
    let FrameState { targets, post, .. } = state;
    let Some(targets) = targets.as_ref() else { return Ok(()) };
    let device = &gpu.device;
    let res = resources(post, gpu)?;
    res.ensure_ao(device, targets.size);
    let Some(ao) = res.ao.as_ref() else { return Ok(()) };
    let (ao_w, ao_h) = (ao.size.0 as f32, ao.size.1 as f32);

    let mut samples = [V3::from(Vec3::Z); KERNEL_CAPACITY];
    for (slot, k) in samples.iter_mut().zip(KERNEL) {
        *slot = V3([k[0] as f32, k[1] as f32, k[2] as f32]);
    }
    let ssao_params = uniform_buffer(
        device,
        &SsaoParams {
            projection: frame.proj.into(),
            inv_projection: frame.proj.inverse().into(),
            samples,
            screen_width: ao_w,
            screen_height: ao_h,
            radius: SSAO_RADIUS,
            bias: SSAO_BIAS,
            intensity: SSAO_INTENSITY,
            num_samples: KERNEL.len() as i32,
        },
    );
    let blur_params = |dir: [f32; 2]| {
        uniform_buffer(
            device,
            &BlurParams { texel_size_x: 1.0 / ao_w, texel_size_y: 1.0 / ao_h, blur_dir_x: dir[0], blur_dir_y: dir[1] },
        )
    };
    let (blur_h, blur_v) = (blur_params([1.0, 0.0]), blur_params([0.0, 1.0]));
    let params = |buffer| params_group(device, &res.post_params_layout, buffer);
    let ssao_textures = textures_group(
        device,
        &res.ssao_textures_layout,
        &[(&targets.depth_view, &res.nearest), (&targets.normal_view, &res.nearest), (&res.noise, &res.nearest)],
    );
    let blur_textures = |source| {
        textures_group(device, &res.blur_textures_layout, &[(source, &res.linear), (&targets.depth_view, &res.nearest)])
    };

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("ssao") });
    fullscreen_pass(&mut encoder, "ssao", &ao.a, &res.ssao_pipeline, [&params(&ssao_params), &ssao_textures]);
    fullscreen_pass(&mut encoder, "ssao blur h", &ao.b, &res.blur_pipeline, [&params(&blur_h), &blur_textures(&ao.a)]);
    fullscreen_pass(&mut encoder, "ssao blur v", &ao.a, &res.blur_pipeline, [&params(&blur_v), &blur_textures(&ao.b)]);
    gpu.queue.submit([encoder.finish()]);
    Ok(())
}

/// Multiplies the scene colour by the AO into the composite target, which `color_view` then shows.
pub(crate) fn composite(renderer: &mut SceneRenderer, gpu: &Gpu, _frame: &FrameInfo) -> Result<()> {
    let SceneRenderer { scene_root, toggles, frame: state, .. } = renderer;
    if !toggles.ssao || (scene_root.is_none() && !state.sf.has_scene()) {
        return Ok(());
    }
    let FrameState { targets, post, composited, .. } = state;
    let (Some(targets), Some(res)) = (targets.as_ref(), post.as_ref()) else { return Ok(()) };
    let Some(ao) = res.ao.as_ref() else { return Ok(()) };
    let device = &gpu.device;
    let params = uniform_buffer(device, &CompositeParams { ao_enabled: 1.0 });
    let params = params_group(device, &res.post_params_layout, &params);
    let textures = textures_group(
        device,
        &res.composite_textures_layout,
        &[(&targets.color_view, &res.linear), (&ao.a, &res.linear)],
    );
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("composite") });
    fullscreen_pass(&mut encoder, "composite", &targets.composite_view, &res.composite_pipeline, [&params, &textures]);
    gpu.queue.submit([encoder.finish()]);
    *composited = true;
    Ok(())
}
