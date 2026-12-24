//! Debug render modes and the selection outline: wireframe, UV-checker, normals and vertex points.
//!
//! The textured base is not drawn in these modes (`RenderMode` is exclusive), so every pass here starts from
//! the targets the opaque pass cleared. Wireframe reuses the FO4 programs with lighting and diffuse off:
//! `PolygonMode::Line` when the device has `POLYGON_MODE_LINE`, otherwise a line list of the front-facing
//! triangle edges built on the CPU.

use std::collections::HashMap;
use std::sync::Arc;

use encase::ShaderType;
use glam::{Mat3, Mat4, Vec3, Vec4};
use wgpu::util::DeviceExt;

use crate::backend::fo4::{
    BlendKey, Fo4Resources, Globals, VERTEX_INPUTS, blend_factor, effect_params, fo4_params, mesh_attrs,
    uniform_buffer,
};
use crate::error::{RenderError, Result};
use crate::frame::{COLOR_FORMAT, DEPTH_FORMAT, FrameInfo, FrameState, NORMAL_FORMAT, Targets, begin_scene_pass};
use crate::gpu::Gpu;
use crate::material::Material;
use crate::modes::RenderMode;
use crate::scene::{Mesh, SceneNode, SceneRenderer};
use crate::shader::{M4, V4, glsl_module};
use crate::texture::{Texture2d, TextureCache};
use crate::toggles::RenderToggles;

/// `u_normal_length` set while NORMALS is on.
const NORMAL_LENGTH: f32 = 0.5;
const POINT_SIZE_PX: f32 = 4.0;
/// Outline extrusion as fractions of the selected node's bounding radius.
const GLOW_WIDTH: f32 = 0.015;
const WIREFRAME_WIDTH: f32 = 0.002;
/// (width multiplier, colour multiplier, alpha) of the two glow draws and of the wireframe draw.
const OUTER_GLOW: (f32, f32, f32) = (4.0, 0.7, 0.25);
const CORE_GLOW: (f32, f32, f32) = (1.5, 1.0, 0.85);
const WIREFRAME_ALPHA: f32 = 0.9;
/// Polygon offset `-2.0 - render_layer` for blended triangles.
const BLENDED_DEPTH_BIAS: i32 = -2;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum OutlineStyle {
    #[default]
    Glow,
    Wireframe,
    None,
}

/// The selected node: the selection manager's selection plus the settings panel's outline style and colour.
#[derive(Debug, Clone, PartialEq)]
pub struct Selection {
    /// Child indices from the scene root to the selected node; all of its meshes are outlined.
    pub path: Vec<usize>,
    pub style: OutlineStyle,
    pub color: [f32; 3],
}

impl Selection {
    pub fn new(path: Vec<usize>) -> Self {
        Self { path, style: OutlineStyle::default(), color: [0.3, 0.6, 1.0] }
    }
}

#[derive(ShaderType)]
struct MvpParams {
    u_mvp: M4,
}

#[derive(ShaderType)]
struct NormalsParams {
    u_mvp: M4,
    u_model: M4,
    u_normal_length: f32,
    u_viewport: V4,
}

#[derive(ShaderType)]
struct PointsParams {
    u_mvp: M4,
    u_viewport_point: V4,
}

#[derive(ShaderType)]
struct OutlineParams {
    u_mvp: M4,
    u_color: V4,
    u_width: f32,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Program {
    UvChecker,
    Normals,
    Points,
    Outline,
}

impl Program {
    const ALL: [Program; 4] = [Program::UvChecker, Program::Normals, Program::Points, Program::Outline];

    fn sources(self) -> (&'static str, &'static str) {
        match self {
            Program::UvChecker => (
                include_str!("../shaders/debug/uv_checker.vert"),
                include_str!("../shaders/debug/uv_checker.frag"),
            ),
            Program::Normals => (
                include_str!("../shaders/debug/normals.vert"),
                include_str!("../shaders/debug/normals.frag"),
            ),
            Program::Points => (
                include_str!("../shaders/vertex_points.vert"),
                include_str!("../shaders/vertex_points.frag"),
            ),
            Program::Outline => (
                include_str!("../shaders/debug/outline.vert"),
                include_str!("../shaders/debug/outline.frag"),
            ),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum DepthMode {
    /// Depth test `<`, depth write on.
    Opaque,
    /// Depth test `<=`, depth write on: the blended-mesh state, so blended meshes write depth too.
    Blended,
    /// No depth test (the selection outline).
    Off,
}

/// How triangles are drawn as lines.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Fill {
    Solid,
    PolygonLine,
    EdgeList,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct SimpleKey {
    program: Program,
    stride: u64,
    blend: Option<BlendKey>,
    depth: DepthMode,
    cull: Option<wgpu::Face>,
    /// Constant depth bias (triangles only); 0 for none.
    bias: i32,
    fill: Fill,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct WireKey {
    effect: bool,
    blend: Option<BlendKey>,
    cull_back: bool,
    fill: Fill,
    stride: u64,
    attrs: Vec<(u32, u64, wgpu::VertexFormat)>,
}

/// CPU copy of a mesh's positions and indices, read back once for the edge-list wireframe.
struct MeshCpu {
    positions: Vec<[f32; 3]>,
    indices: Vec<u32>,
}

struct Resources {
    modules: HashMap<Program, (wgpu::ShaderModule, wgpu::ShaderModule)>,
    simple: HashMap<SimpleKey, wgpu::RenderPipeline>,
    wire: HashMap<WireKey, wgpu::RenderPipeline>,
    uv_checker: Arc<Texture2d>,
    uv_sampler: wgpu::Sampler,
    mesh_cpu: HashMap<wgpu::Buffer, Arc<MeshCpu>>,
}

#[derive(Default)]
pub struct DebugState {
    /// Draw wireframes as CPU-built edge lists even when the device supports `PolygonMode::Line`.
    pub force_edge_list_wireframe: bool,
    resources: Option<Resources>,
}

struct PassCtx<'a> {
    gpu: &'a Gpu,
    view_proj: Mat4,
    transparent: bool,
    fill: Fill,
}

fn validated<T>(device: &wgpu::Device, what: &str, build: impl FnOnce() -> T) -> Result<T> {
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let built = build();
    match pollster::block_on(scope.pop()) {
        Some(err) => Err(RenderError::Asset(format!("{what} failed validation: {err}"))),
        None => Ok(built),
    }
}

fn attr(shader_location: u32, offset: u64, format: wgpu::VertexFormat) -> wgpu::VertexAttribute {
    wgpu::VertexAttribute { format, offset, shader_location }
}

fn depth_state(mode: DepthMode, bias: i32) -> wgpu::DepthStencilState {
    let (write, compare) = match mode {
        DepthMode::Opaque => (true, wgpu::CompareFunction::Less),
        DepthMode::Blended => (true, wgpu::CompareFunction::LessEqual),
        DepthMode::Off => (false, wgpu::CompareFunction::Always),
    };
    wgpu::DepthStencilState {
        format: DEPTH_FORMAT,
        depth_write_enabled: Some(write),
        depth_compare: Some(compare),
        stencil: Default::default(),
        bias: if bias != 0 {
            wgpu::DepthBiasState { constant: bias, slope_scale: bias as f32, clamp: 0.0 }
        } else {
            Default::default()
        },
    }
}

fn blend_state(blend: Option<BlendKey>) -> Option<wgpu::BlendState> {
    blend.map(|b| {
        let component = wgpu::BlendComponent { src_factor: b.src, dst_factor: b.dst, operation: wgpu::BlendOperation::Add };
        wgpu::BlendState { color: component, alpha: component }
    })
}

fn primitive(topology: wgpu::PrimitiveTopology, fill: Fill, cull: Option<wgpu::Face>) -> wgpu::PrimitiveState {
    wgpu::PrimitiveState {
        topology,
        cull_mode: cull,
        polygon_mode: if fill == Fill::PolygonLine { wgpu::PolygonMode::Line } else { wgpu::PolygonMode::Fill },
        ..Default::default()
    }
}

/// Reads `size` bytes of a `COPY_SRC` buffer.
fn read_buffer(gpu: &Gpu, buffer: &wgpu::Buffer, size: u64) -> Result<Vec<u8>> {
    let staging = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("debug readback"),
        size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("debug readback") });
    encoder.copy_buffer_to_buffer(buffer, 0, &staging, 0, size);
    gpu.queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    staging.slice(..).map_async(wgpu::MapMode::Read, move |result| {
        let _ = tx.send(result);
    });
    gpu.device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| RenderError::Device(e.to_string()))?;
    rx.recv().map_err(|e| RenderError::Device(e.to_string()))?.map_err(|e| RenderError::Device(e.to_string()))?;
    let mapped = staging.slice(..).get_mapped_range().map_err(|e| RenderError::Device(e.to_string()))?;
    Ok(mapped.to_vec())
}

/// Triangle edges as a line-list index buffer. With `cull`, back-facing triangles (counter-clockwise is front)
/// contribute none, as `PolygonMode::Line` would.
fn triangle_edges(cpu: &MeshCpu, mvp: Mat4, cull: bool) -> Vec<u32> {
    let clip: Vec<Vec4> = cpu.positions.iter().map(|p| mvp * Vec4::new(p[0], p[1], p[2], 1.0)).collect();
    let mut edges = Vec::with_capacity(cpu.indices.len() * 2);
    for tri in cpu.indices.chunks_exact(3) {
        let (a, b, c) = (tri[0], tri[1], tri[2]);
        let (p, q, r) = (clip[a as usize], clip[b as usize], clip[c as usize]);
        // w0*w1*w2 times twice the signed NDC area: positive for counter-clockwise triangles.
        let facing = Mat3::from_cols(Vec3::new(p.x, p.y, p.w), Vec3::new(q.x, q.y, q.w), Vec3::new(r.x, r.y, r.w))
            .determinant();
        if !cull || facing > 0.0 {
            edges.extend([a, b, b, c, c, a]);
        }
    }
    edges
}

struct MeshState {
    blended: bool,
    blend: Option<BlendKey>,
    cull_back: bool,
}

impl MeshState {
    fn of(mat: &Material) -> Self {
        let blended = mat.alpha_flags & 8 != 0;
        let blend = blended.then(|| {
            if mat.blend_src != 0 || mat.blend_dst != 0 {
                BlendKey { src: blend_factor(mat.blend_src), dst: blend_factor(mat.blend_dst) }
            } else {
                alpha_over()
            }
        });
        Self { blended, blend, cull_back: !mat.double_sided }
    }

    fn depth(&self) -> DepthMode {
        if self.blended { DepthMode::Blended } else { DepthMode::Opaque }
    }
}

fn alpha_over() -> BlendKey {
    BlendKey { src: wgpu::BlendFactor::SrcAlpha, dst: wgpu::BlendFactor::OneMinusSrcAlpha }
}

fn vertex_count(mesh: &Mesh) -> u32 {
    (mesh.vertex_buffer.size() / mesh.layout.stride.max(1)) as u32
}

fn params_group(device: &wgpu::Device, pipeline: &wgpu::RenderPipeline, params: &wgpu::Buffer) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("debug params"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() }],
    })
}

impl Resources {
    fn new(gpu: &Gpu) -> Result<Self> {
        let device = &gpu.device;
        let (vertex, fragment) = (wgpu::naga::ShaderStage::Vertex, wgpu::naga::ShaderStage::Fragment);
        let modules = validated(device, "debug shaders", || {
            Program::ALL
                .iter()
                .map(|&program| {
                    let (vert, frag) = program.sources();
                    let label = format!("{program:?}");
                    (program, (glsl_module(device, &label, vert, vertex), glsl_module(device, &label, frag, fragment)))
                })
                .collect::<HashMap<_, _>>()
        })?;
        let uv_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        Ok(Self {
            modules,
            simple: HashMap::new(),
            wire: HashMap::new(),
            uv_checker: TextureCache::default().uv_checker(gpu),
            uv_sampler,
            mesh_cpu: HashMap::new(),
        })
    }

    fn simple_pipeline(&mut self, device: &wgpu::Device, key: &SimpleKey) -> Result<wgpu::RenderPipeline> {
        if let Some(pipeline) = self.simple.get(key) {
            return Ok(pipeline.clone());
        }
        use wgpu::VertexFormat::{Float32x2, Float32x3};
        let (attrs, step_mode, topology) = match key.program {
            Program::UvChecker => (
                vec![attr(0, 0, Float32x3), attr(1, 24, Float32x2)],
                wgpu::VertexStepMode::Vertex,
                wgpu::PrimitiveTopology::TriangleList,
            ),
            Program::Normals => (
                vec![attr(0, 0, Float32x3), attr(1, 12, Float32x3)],
                wgpu::VertexStepMode::Instance,
                wgpu::PrimitiveTopology::TriangleList,
            ),
            Program::Points => {
                (vec![attr(0, 0, Float32x3)], wgpu::VertexStepMode::Instance, wgpu::PrimitiveTopology::TriangleList)
            }
            Program::Outline => (
                vec![attr(0, 0, Float32x3), attr(1, 12, Float32x3)],
                wgpu::VertexStepMode::Vertex,
                if key.fill == Fill::EdgeList {
                    wgpu::PrimitiveTopology::LineList
                } else {
                    wgpu::PrimitiveTopology::TriangleList
                },
            ),
        };
        let (vert, frag) = &self.modules[&key.program];
        let pipeline = validated(device, "debug pipeline", || {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("debug"),
                layout: None,
                vertex: wgpu::VertexState {
                    module: vert,
                    entry_point: Some("main"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout { array_stride: key.stride, step_mode, attributes: &attrs })],
                },
                fragment: Some(wgpu::FragmentState {
                    module: frag,
                    entry_point: Some("main"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: COLOR_FORMAT,
                        blend: blend_state(key.blend),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: primitive(topology, key.fill, key.cull),
                depth_stencil: Some(depth_state(key.depth, key.bias)),
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        })?;
        self.simple.insert(key.clone(), pipeline.clone());
        Ok(pipeline)
    }

    /// The FO4 default or effect program in wireframe: `fo4.rs`'s pipeline with a polygon mode or line topology.
    fn wire_pipeline(&mut self, device: &wgpu::Device, fo4: &Fo4Resources, key: &WireKey) -> Result<wgpu::RenderPipeline> {
        if let Some(pipeline) = self.wire.get(key) {
            return Ok(pipeline.clone());
        }
        let mesh_attributes: Vec<wgpu::VertexAttribute> =
            key.attrs.iter().map(|&(location, offset, format)| attr(location, offset, format)).collect();
        let missing_attributes: Vec<wgpu::VertexAttribute> = VERTEX_INPUTS
            .iter()
            .enumerate()
            .filter(|(location, _)| !key.attrs.iter().any(|a| a.0 == *location as u32))
            .map(|(location, (_, format))| attr(location as u32, 0, *format))
            .collect();
        let buffers = [
            Some(wgpu::VertexBufferLayout {
                array_stride: key.stride,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &mesh_attributes,
            }),
            Some(wgpu::VertexBufferLayout {
                array_stride: 16,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &missing_attributes,
            }),
        ];
        let (vert, frag, layout) = if key.effect {
            (&fo4.effect_vert, &fo4.effect_frag, &fo4.effect_pipeline_layout)
        } else {
            (&fo4.default_vert, &fo4.default_frag, &fo4.default_pipeline_layout)
        };
        let blend = blend_state(key.blend);
        let target = |format| Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL });
        let (topology, cull) = if key.fill == Fill::EdgeList {
            (wgpu::PrimitiveTopology::LineList, None)
        } else {
            (wgpu::PrimitiveTopology::TriangleList, key.cull_back.then_some(wgpu::Face::Back))
        };
        // The wireframe pass sets `depth_func <=` for every mesh.
        let depth_stencil = depth_state(DepthMode::Blended, 0);
        let pipeline = validated(device, "wireframe pipeline", || {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("wireframe"),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: vert,
                    entry_point: Some("main"),
                    compilation_options: Default::default(),
                    buffers: &buffers,
                },
                fragment: Some(wgpu::FragmentState {
                    module: frag,
                    entry_point: Some("main"),
                    compilation_options: Default::default(),
                    targets: &[target(COLOR_FORMAT), target(NORMAL_FORMAT)],
                }),
                primitive: primitive(topology, key.fill, cull),
                depth_stencil: Some(depth_stencil),
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        })?;
        self.wire.insert(key.clone(), pipeline.clone());
        Ok(pipeline)
    }

    fn cpu_mesh(&mut self, gpu: &Gpu, mesh: &Mesh) -> Result<Arc<MeshCpu>> {
        if let Some(cpu) = self.mesh_cpu.get(&mesh.vertex_buffer) {
            return Ok(cpu.clone());
        }
        let stride = mesh.layout.stride as usize;
        let vertices = validated(&gpu.device, "mesh readback", || {
            read_buffer(gpu, &mesh.vertex_buffer, mesh.vertex_buffer.size())
        })??;
        let indices = read_buffer(gpu, &mesh.index_buffer, u64::from(mesh.index_count) * 4)?;
        let positions = vertices
            .chunks_exact(stride)
            .map(|v| std::array::from_fn(|i| f32::from_le_bytes(v[i * 4..i * 4 + 4].try_into().expect("4 bytes"))))
            .collect();
        let indices = indices.chunks_exact(4).map(|b| u32::from_le_bytes(b.try_into().expect("4 bytes"))).collect();
        let cpu = Arc::new(MeshCpu { positions, indices });
        self.mesh_cpu.insert(mesh.vertex_buffer.clone(), cpu.clone());
        Ok(cpu)
    }

    /// The mesh's triangles, or (edge-list fill) the line-list index buffer of its edges.
    fn draw_mesh(
        &mut self,
        gpu: &Gpu,
        mesh: &Mesh,
        fill: Fill,
        mvp: Mat4,
        cull_back: bool,
        pass: &mut wgpu::RenderPass<'_>,
    ) -> Result<()> {
        if fill == Fill::EdgeList {
            let cpu = self.cpu_mesh(gpu, mesh)?;
            let edges = triangle_edges(&cpu, mvp, cull_back);
            if edges.is_empty() {
                return Ok(());
            }
            let buffer = gpu.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("wireframe edges"),
                contents: bytemuck::cast_slice(&edges),
                usage: wgpu::BufferUsages::INDEX,
            });
            pass.set_index_buffer(buffer.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..edges.len() as u32, 0, 0..1);
        } else {
            pass.set_index_buffer(mesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..mesh.index_count, 0, 0..1);
        }
        Ok(())
    }

    /// The wireframe of every mesh of one pass type, through the FO4 programs. `globals` is the (default,
    /// effect) program pair.
    fn draw_wireframe(
        &mut self,
        c: &PassCtx,
        fo4: &Fo4Resources,
        globals: [&Globals; 2],
        meshes: &[(Mat4, &Mesh)],
        pass: &mut wgpu::RenderPass<'_>,
    ) -> Result<()> {
        let device = &c.gpu.device;
        for &(model, mesh) in meshes {
            let mat = &mesh.material;
            let globals = globals[usize::from(mat.is_effect_shader)];
            let state = MeshState::of(mat);
            if state.blended != c.transparent {
                continue;
            }
            let key = WireKey {
                effect: mat.is_effect_shader,
                blend: state.blend,
                cull_back: state.cull_back,
                fill: c.fill,
                stride: mesh.layout.stride,
                attrs: mesh_attrs(mesh),
            };
            let pipeline = self.wire_pipeline(device, fo4, &key)?;
            let (params, textures) = if mat.is_effect_shader {
                (
                    uniform_buffer(device, &effect_params(globals, model, mat)),
                    fo4.textures_group(device, &fo4.effect_textures_layout, &fo4.effect_slots(mat), None, &[]),
                )
            } else {
                let shadow = globals.shadow.map.as_ref().unwrap_or(&fo4.shadow_placeholder.view);
                (
                    uniform_buffer(device, &fo4_params(globals, model, mat)),
                    fo4.textures_group(device, &fo4.default_textures_layout, &fo4.default_slots(mat), Some(shadow), &[]),
                )
            };
            let params_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("wireframe params"),
                layout: &fo4.params_layout,
                entries: &[wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() }],
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &params_group, &[]);
            pass.set_bind_group(1, &textures, &[]);
            pass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
            pass.set_vertex_buffer(1, fo4.missing_attributes.slice(..));
            self.draw_mesh(c.gpu, mesh, c.fill, c.view_proj * model, state.cull_back, pass)?;
        }
        Ok(())
    }

    fn draw_uv_checker(&mut self, c: &PassCtx, meshes: &[(Mat4, &Mesh)], pass: &mut wgpu::RenderPass<'_>) -> Result<()> {
        let device = &c.gpu.device;
        for &(model, mesh) in meshes {
            let state = MeshState::of(&mesh.material);
            if state.blended != c.transparent {
                continue;
            }
            let key = SimpleKey {
                program: Program::UvChecker,
                stride: mesh.layout.stride,
                blend: state.blend,
                depth: state.depth(),
                cull: state.cull_back.then_some(wgpu::Face::Back),
                bias: if state.blended { BLENDED_DEPTH_BIAS } else { 0 },
                fill: Fill::Solid,
            };
            let pipeline = self.simple_pipeline(device, &key)?;
            let params = uniform_buffer(device, &MvpParams { u_mvp: (c.view_proj * model).into() });
            let textures = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("uv checker"),
                layout: &pipeline.get_bind_group_layout(1),
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&self.uv_checker.view) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.uv_sampler) },
                ],
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &params_group(device, &pipeline, &params), &[]);
            pass.set_bind_group(1, &textures, &[]);
            pass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
            self.draw_mesh(c.gpu, mesh, Fill::Solid, Mat4::IDENTITY, false, pass)?;
        }
        Ok(())
    }

    fn draw_normals(
        &mut self,
        c: &PassCtx,
        viewport: (u32, u32),
        meshes: &[(Mat4, &Mesh)],
        pass: &mut wgpu::RenderPass<'_>,
    ) -> Result<()> {
        let device = &c.gpu.device;
        for &(model, mesh) in meshes {
            let state = MeshState::of(&mesh.material);
            if state.blended != c.transparent {
                continue;
            }
            let key = SimpleKey {
                program: Program::Normals,
                stride: mesh.layout.stride,
                blend: state.blend,
                depth: state.depth(),
                cull: None,
                bias: 0,
                fill: Fill::Solid,
            };
            let pipeline = self.simple_pipeline(device, &key)?;
            let params = uniform_buffer(
                device,
                &NormalsParams {
                    u_mvp: (c.view_proj * model).into(),
                    u_model: model.into(),
                    u_normal_length: NORMAL_LENGTH,
                    u_viewport: V4([viewport.0 as f32, viewport.1 as f32, 0.0, 0.0]),
                },
            );
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &params_group(device, &pipeline, &params), &[]);
            pass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
            pass.draw(0..6, 0..vertex_count(mesh));
        }
        Ok(())
    }

    fn draw_points(
        &mut self,
        c: &PassCtx,
        viewport: (u32, u32),
        meshes: &[(Mat4, &Mesh)],
        pass: &mut wgpu::RenderPass<'_>,
    ) -> Result<()> {
        let device = &c.gpu.device;
        for &(model, mesh) in meshes {
            let key = SimpleKey {
                program: Program::Points,
                stride: mesh.layout.stride,
                blend: None,
                depth: DepthMode::Opaque,
                cull: None,
                bias: 0,
                fill: Fill::Solid,
            };
            let pipeline = self.simple_pipeline(device, &key)?;
            let params = uniform_buffer(
                device,
                &PointsParams {
                    u_mvp: (c.view_proj * model).into(),
                    u_viewport_point: V4([viewport.0 as f32, viewport.1 as f32, POINT_SIZE_PX, 0.0]),
                },
            );
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &params_group(device, &pipeline, &params), &[]);
            pass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
            pass.draw(0..6, 0..vertex_count(mesh));
        }
        Ok(())
    }

    /// The outline of every mesh of the selected node: no depth test, alpha blended.
    fn draw_outline(
        &mut self,
        c: &PassCtx,
        node: &SceneNode,
        selection: &Selection,
        pass: &mut wgpu::RenderPass<'_>,
    ) -> Result<()> {
        let device = &c.gpu.device;
        let [r, g, b] = selection.color;
        let (draws, fill, cull): (Vec<(f32, f32, f32)>, Fill, Option<wgpu::Face>) = match selection.style {
            OutlineStyle::Glow => (
                vec![
                    (GLOW_WIDTH * OUTER_GLOW.0, OUTER_GLOW.1, OUTER_GLOW.2),
                    (GLOW_WIDTH * CORE_GLOW.0, CORE_GLOW.1, CORE_GLOW.2),
                ],
                Fill::Solid,
                Some(wgpu::Face::Front),
            ),
            OutlineStyle::Wireframe => (vec![(WIREFRAME_WIDTH, 1.0, WIREFRAME_ALPHA)], c.fill, None),
            OutlineStyle::None => return Ok(()),
        };
        let mvp = c.view_proj * node.world;
        for mesh in &node.meshes {
            let key = SimpleKey {
                program: Program::Outline,
                stride: mesh.layout.stride,
                blend: Some(alpha_over()),
                depth: DepthMode::Off,
                cull,
                bias: 0,
                fill,
            };
            let pipeline = self.simple_pipeline(device, &key)?;
            for &(width, scale, alpha) in &draws {
                let params = uniform_buffer(
                    device,
                    &OutlineParams {
                        u_mvp: mvp.into(),
                        u_color: V4([r * scale, g * scale, b * scale, alpha]),
                        u_width: node.bound_radius * width,
                    },
                );
                pass.set_pipeline(&pipeline);
                pass.set_bind_group(0, &params_group(device, &pipeline, &params), &[]);
                pass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
                self.draw_mesh(c.gpu, mesh, fill, mvp, false, pass)?;
            }
        }
        Ok(())
    }
}

fn collect<'a>(node: &'a SceneNode, out: &mut Vec<(Mat4, &'a Mesh)>) {
    if !node.visible {
        return;
    }
    out.extend(node.meshes.iter().map(|mesh| (node.world, mesh)));
    for child in &node.children {
        collect(child, out);
    }
}

fn node_at<'a>(root: &'a SceneNode, path: &[usize]) -> Option<&'a SceneNode> {
    path.iter().try_fold(root, |node, &index| node.children.get(index))
}

/// A pass over colour and depth only: the programs here have one colour output, so the normals target stays
/// as the earlier passes left it (the fragment shaders write only attachment 0).
fn color_pass<'e>(encoder: &'e mut wgpu::CommandEncoder, targets: &Targets) -> wgpu::RenderPass<'e> {
    let keep_color = wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store };
    let keep_depth = wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store };
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("debug"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &targets.color_view,
            depth_slice: None,
            resolve_target: None,
            ops: keep_color,
        })],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &targets.depth_view,
            depth_ops: Some(keep_depth),
            stencil_ops: None,
        }),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}

pub(crate) fn draw(renderer: &mut SceneRenderer, gpu: &Gpu, frame: &FrameInfo) -> Result<()> {
    let SceneRenderer { scene_root, toggles, mode, selection, debug, frame: state, .. } = renderer;
    let mode = *mode;
    if matches!(mode, RenderMode::Textured | RenderMode::Unlit) && !toggles.show_vertices && selection.is_none() {
        return Ok(());
    }
    let FrameState { targets, fo4, lighting, shadow, .. } = state;
    let (Some(root), Some(targets)) = (scene_root.as_ref(), targets.as_ref()) else { return Ok(()) };
    if mode == RenderMode::Wireframe && fo4.is_none() {
        *fo4 = Some(Fo4Resources::new(gpu)?);
    }
    if debug.resources.is_none() {
        debug.resources = Some(Resources::new(gpu)?);
    }
    let polygon_line =
        gpu.device.features().contains(wgpu::Features::POLYGON_MODE_LINE) && !debug.force_edge_list_wireframe;
    let Some(res) = debug.resources.as_mut() else { return Ok(()) };

    let mut meshes = Vec::new();
    collect(root, &mut meshes);
    let mut ctx = PassCtx {
        gpu,
        view_proj: frame.proj * frame.view,
        transparent: false,
        fill: if polygon_line { Fill::PolygonLine } else { Fill::EdgeList },
    };
    let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("debug modes") });
    for transparent in [false, true] {
        ctx.transparent = transparent;
        match mode {
            RenderMode::Wireframe => {
                // The wireframe pass turns lighting and diffuse off on the default program only; its
                // effect program keeps the toggles of the last textured frame, which are the current ones.
                let globals = |toggles| Globals {
                    view: frame.view,
                    view_proj: ctx.view_proj,
                    camera_pos: frame.view.inverse().w_axis.truncate(),
                    toggles,
                    family: crate::families::ShaderFamily::Fo4,
                    unlit: false,
                    light: *lighting,
                    shadow,
                };
                let default = globals(RenderToggles { diffuse: false, lighting: false, ..*toggles });
                let effect = globals(*toggles);
                if let Some(fo4) = fo4.as_ref() {
                    let mut pass = begin_scene_pass(&mut encoder, targets, false);
                    res.draw_wireframe(&ctx, fo4, [&default, &effect], &meshes, &mut pass)?;
                }
            }
            RenderMode::UvChecker => {
                let mut pass = color_pass(&mut encoder, targets);
                res.draw_uv_checker(&ctx, &meshes, &mut pass)?;
            }
            RenderMode::Normals => {
                let mut pass = color_pass(&mut encoder, targets);
                res.draw_normals(&ctx, (frame.width, frame.height), &meshes, &mut pass)?;
            }
            RenderMode::Textured | RenderMode::Unlit => {}
        }
    }
    if toggles.show_vertices {
        let mut pass = color_pass(&mut encoder, targets);
        res.draw_points(&ctx, (frame.width, frame.height), &meshes, &mut pass)?;
    }
    if let Some((selection, node)) = selection.as_ref().and_then(|s| node_at(root, &s.path).map(|node| (s, node))) {
        let mut pass = color_pass(&mut encoder, targets);
        res.draw_outline(&ctx, node, selection, &mut pass)?;
    }
    gpu.queue.submit([encoder.finish()]);
    Ok(())
}
