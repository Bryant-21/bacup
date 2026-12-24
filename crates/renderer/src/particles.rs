//! Particle billboards.
//!
//! The editor's particle runtime owns the simulation and hands the renderer one [`ParticleDrawBatch`] per
//! system (world-space positions, see [`ParticleDrawBatch::transformed`]). Batches are keyed by
//! `(nif_id, system_block_id)`. Quads are expanded on the CPU (4 vertices, 6 indices per particle) and drawn
//! after the grid, alpha-blended and depth-tested.

use std::collections::HashMap;
use std::sync::Arc;

use encase::{ShaderType, UniformBuffer};
use glam::Mat4;
use wgpu::util::DeviceExt;

use crate::error::{RenderError, Result};
use crate::frame::{COLOR_FORMAT, DEPTH_FORMAT, FrameInfo, NORMAL_FORMAT, Targets, begin_scene_pass};
use crate::gpu::Gpu;
use crate::scene::SceneRenderer;
use crate::shader::{M4, V3, glsl_module, resolve_includes};
use crate::texture::{DecodedTexture, Texture2d, upload_decoded};

const CORNERS: [[f32; 2]; 4] = [[-0.5, -0.5], [0.5, -0.5], [0.5, 0.5], [-0.5, 0.5]];
const BASE_INDICES: [u32; 6] = [0, 1, 2, 0, 2, 3];
/// center(3) corner(2) uv(2) color(4) size(1) rotation(1)
const FLOATS_PER_VERTEX: usize = 13;

/// A particle draw batch (editor runtime) as the renderer consumes it.
#[derive(Debug, Clone, Default)]
pub struct ParticleDrawBatch {
    pub nif_id: String,
    pub system_block_id: i32,
    pub positions: Vec<[f32; 3]>,
    pub colors: Vec<[f32; 4]>,
    pub sizes: Vec<f32>,
    pub rotations: Vec<f32>,
    pub atlas_indices: Vec<i32>,
    /// `(u0, u1, v0, v1)` per atlas cell.
    pub atlas_offsets: Vec<[f32; 4]>,
    pub texture: Option<Arc<Texture2d>>,
    pub greyscale_texture: Option<Arc<Texture2d>>,
    pub greyscale_color: bool,
    pub greyscale_alpha: bool,
}

impl ParticleDrawBatch {
    /// Positions moved by `transform` (the emitter or system node's world matrix).
    pub fn transformed(&self, transform: Mat4) -> Self {
        let mut out = self.clone();
        for position in &mut out.positions {
            *position = transform.transform_point3((*position).into()).into();
        }
        out
    }
}

/// Interleaved vertices (13 floats) and indices of the particle quads.
/// An out-of-range atlas index wraps around the atlas.
pub fn pack_particle_vertices(batch: &ParticleDrawBatch) -> (Vec<f32>, Vec<u32>) {
    let count = batch.positions.len();
    let mut vertices = Vec::with_capacity(count * 4 * FLOATS_PER_VERTEX);
    let mut indices = Vec::with_capacity(count * 6);
    for i in 0..count {
        let cell = batch.atlas_indices[i].rem_euclid(batch.atlas_offsets.len() as i32) as usize;
        let [u0, u1, v0, v1] = batch.atlas_offsets[cell];
        let uvs = [[u0, v1], [u1, v1], [u1, v0], [u0, v0]];
        for (corner, uv) in CORNERS.iter().zip(uvs) {
            vertices.extend_from_slice(&batch.positions[i]);
            vertices.extend_from_slice(corner);
            vertices.extend_from_slice(&uv);
            vertices.extend_from_slice(&batch.colors[i]);
            vertices.push(batch.sizes[i]);
            vertices.push(batch.rotations[i]);
        }
        let base = (i * 4) as u32;
        indices.extend(BASE_INDICES.iter().map(|index| index + base));
    }
    (vertices, indices)
}

/// Mirror of the `Params` block in `shaders/includes/particle_params.glsl` (member order is the layout).
#[derive(ShaderType)]
struct ParticleParams {
    u_vp: M4,
    u_camera_right: V3,
    u_camera_up: V3,
    has_particle_texture: i32,
    has_greyscale_texture: i32,
    greyscale_color: i32,
    greyscale_alpha: i32,
}

#[derive(Debug)]
struct GpuBatch {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    index_count: u32,
    texture: Option<Arc<Texture2d>>,
    greyscale_texture: Option<Arc<Texture2d>>,
    greyscale_color: bool,
    greyscale_alpha: bool,
}

#[derive(Debug)]
struct Resources {
    params_layout: wgpu::BindGroupLayout,
    textures_layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    linear: wgpu::Sampler,
    trilinear: wgpu::Sampler,
    placeholder: Arc<Texture2d>,
}

fn texture_entries(binding: u32) -> [wgpu::BindGroupLayoutEntry; 2] {
    [
        wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: binding + 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        },
    ]
}

impl Resources {
    fn new(gpu: &Gpu) -> Result<Self> {
        let device = &gpu.device;
        let lf = |text: &str| text.replace("\r\n", "\n");
        let files: HashMap<String, String> = [(
            "includes/particle_params.glsl".to_owned(),
            lf(include_str!("../shaders/includes/particle_params.glsl")),
        )]
        .into();
        let vert = resolve_includes(&lf(include_str!("../shaders/particle.vert")), &files)?;
        let frag = resolve_includes(&lf(include_str!("../shaders/particle.frag")), &files)?;

        let params_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("particle params"),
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
        let entries: Vec<_> = [0, 2].into_iter().flat_map(texture_entries).collect();
        let textures_layout = device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("particle textures"), entries: &entries });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("particle"),
            bind_group_layouts: &[Some(&params_layout), Some(&textures_layout)],
            immediate_size: 0,
        });

        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let vs = glsl_module(device, "particle.vert", &vert, wgpu::naga::ShaderStage::Vertex);
        let fs = glsl_module(device, "particle.frag", &frag, wgpu::naga::ShaderStage::Fragment);
        let attributes = wgpu::vertex_attr_array![
            0 => Float32x3, 1 => Float32x2, 2 => Float32x2, 3 => Float32x4, 4 => Float32, 5 => Float32
        ];
        // Both attachments blend with (SRC_ALPHA, ONE_MINUS_SRC_ALPHA). Particles write depth.
        let factor = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::SrcAlpha,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        };
        let target = |format| {
            Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState { color: factor, alpha: factor }),
                write_mask: wgpu::ColorWrites::ALL,
            })
        };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("particle"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &vs,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: (FLOATS_PER_VERTEX * 4) as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &attributes,
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &fs,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                targets: &[target(COLOR_FORMAT), target(NORMAL_FORMAT)],
            }),
            primitive: wgpu::PrimitiveState { cull_mode: Some(wgpu::Face::Back), ..Default::default() },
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
            return Err(RenderError::Asset(format!("particle shaders failed validation: {err}")));
        }

        let sampler = |mipmap_filter| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                address_mode_u: wgpu::AddressMode::Repeat,
                address_mode_v: wgpu::AddressMode::Repeat,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter,
                ..Default::default()
            })
        };
        Ok(Self {
            params_layout,
            textures_layout,
            pipeline,
            linear: sampler(wgpu::MipmapFilterMode::Nearest),
            trilinear: sampler(wgpu::MipmapFilterMode::Linear),
            placeholder: upload_decoded(gpu, &DecodedTexture { width: 1, height: 1, rgba: vec![255; 4] }, false),
        })
    }

    fn sampler_for(&self, texture: &Texture2d) -> &wgpu::Sampler {
        if texture.texture.mip_level_count() > 1 { &self.trilinear } else { &self.linear }
    }
}

#[derive(Debug, Default)]
pub struct ParticleRenderer {
    batches: Vec<((String, i32), GpuBatch)>,
    resources: Option<Resources>,
}

impl ParticleRenderer {
    pub fn clear(&mut self) {
        self.batches.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.batches.is_empty()
    }

    /// Replaces every stored batch. Batches without particles are dropped, and a later
    /// batch with the same `(nif_id, system_block_id)` replaces an earlier one in place.
    pub fn update_batches(&mut self, gpu: &Gpu, draw_batches: &[ParticleDrawBatch]) {
        let mut next: Vec<((String, i32), GpuBatch)> = Vec::new();
        for draw in draw_batches {
            let (vertices, indices) = pack_particle_vertices(draw);
            if indices.is_empty() {
                continue;
            }
            let buffer = |label, contents: &[u8], usage| {
                gpu.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents, usage })
            };
            let batch = GpuBatch {
                vertices: buffer("particle vertices", bytemuck::cast_slice(&vertices), wgpu::BufferUsages::VERTEX),
                indices: buffer("particle indices", bytemuck::cast_slice(&indices), wgpu::BufferUsages::INDEX),
                index_count: indices.len() as u32,
                texture: draw.texture.clone(),
                greyscale_texture: draw.greyscale_texture.clone(),
                greyscale_color: draw.greyscale_color,
                greyscale_alpha: draw.greyscale_alpha,
            };
            let key = (draw.nif_id.clone(), draw.system_block_id);
            match next.iter_mut().find(|(k, _)| *k == key) {
                Some(slot) => slot.1 = batch,
                None => next.push((key, batch)),
            }
        }
        self.batches = next;
    }

    fn render(&mut self, gpu: &Gpu, targets: &Targets, frame: &FrameInfo) -> Result<()> {
        if self.resources.is_none() {
            self.resources = Some(Resources::new(gpu)?);
        }
        let Some(res) = self.resources.as_ref() else { return Ok(()) };
        let view_inverse = frame.view.inverse();
        let device = &gpu.device;
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("particles") });
        {
            let mut pass = begin_scene_pass(&mut encoder, targets, false);
            pass.set_pipeline(&res.pipeline);
            for (_, batch) in &self.batches {
                let params = ParticleParams {
                    u_vp: (frame.proj * frame.view).into(),
                    u_camera_right: view_inverse.x_axis.truncate().into(),
                    u_camera_up: view_inverse.y_axis.truncate().into(),
                    has_particle_texture: i32::from(batch.texture.is_some()),
                    has_greyscale_texture: i32::from(batch.greyscale_texture.is_some()),
                    greyscale_color: i32::from(batch.greyscale_color),
                    greyscale_alpha: i32::from(batch.greyscale_alpha),
                };
                let mut bytes = UniformBuffer::new(Vec::<u8>::new());
                bytes.write(&params).expect("uniform block encodes");
                let params_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("particle params"),
                    contents: bytes.as_ref(),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
                let params_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("particle params"),
                    layout: &res.params_layout,
                    entries: &[wgpu::BindGroupEntry { binding: 0, resource: params_buffer.as_entire_binding() }],
                });
                let source = batch.texture.as_ref().unwrap_or(&res.placeholder);
                let palette = batch.greyscale_texture.as_ref().unwrap_or(&res.placeholder);
                let textures_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("particle textures"),
                    layout: &res.textures_layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&source.view) },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(res.sampler_for(source)),
                        },
                        wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&palette.view) },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::Sampler(res.sampler_for(palette)),
                        },
                    ],
                });
                pass.set_bind_group(0, &params_group, &[]);
                pass.set_bind_group(1, &textures_group, &[]);
                pass.set_vertex_buffer(0, batch.vertices.slice(..));
                pass.set_index_buffer(batch.indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..batch.index_count, 0, 0..1);
            }
        }
        gpu.queue.submit([encoder.finish()]);
        Ok(())
    }
}

pub(crate) fn draw(renderer: &mut SceneRenderer, gpu: &Gpu, frame: &FrameInfo) -> Result<()> {
    if renderer.particles().is_empty() {
        return Ok(());
    }
    // The renderer's `particles` field is private to `scene`, so it is moved out for the pass.
    let mut particles = std::mem::take(renderer.particles());
    let result = match renderer.frame.targets.as_ref() {
        Some(targets) => particles.render(gpu, targets, frame),
        None => Ok(()),
    };
    *renderer.particles() = particles;
    result
}
