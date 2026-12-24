//! Overlay primitives: [`LineBatch`] and [`Cross`] geometry, the GPU program wrapper ([`OverlayPrograms`]) that
//! draws it, [`Labels`] projection and [`HoverPick`], plus the frame's overlay pass.
//!
//! wgpu lines are one pixel wide, so every segment is an instanced screen-space quad (`shaders/overlay/line.vert`)
//! that grows along the minor axis, like GL's aliased wide lines.

pub mod collision;
pub mod connect_point;
pub mod lights;

use std::collections::HashMap;

use encase::{ShaderType, UniformBuffer};
use glam::{Mat4, Vec2, Vec3, Vec4};
use wgpu::util::DeviceExt;

use crate::error::{RenderError, Result};
use crate::frame::{COLOR_FORMAT, DEPTH_FORMAT, FrameInfo, NORMAL_FORMAT, begin_scene_pass};
use crate::gpu::Gpu;
use crate::picking::{MeshPicker, Triangle, unproject_ray};
use crate::scene::SceneRenderer;
use crate::shader::{M4, V4, glsl_module, resolve_includes};

pub trait Overlay {
    fn draw(&mut self, gpu: &Gpu, pass: &mut wgpu::RenderPass<'_>, frame: &FrameInfo);
}

const PARAMS_INCLUDE: &str = "overlay/overlay_params.glsl";
const PARAMS_SOURCE: &str = include_str!("../../shaders/overlay/overlay_params.glsl");
const LINE_VERT: &str = include_str!("../../shaders/overlay/line.vert");
const SOLID_VERT: &str = include_str!("../../shaders/overlay/solid.vert");
const OVERLAY_FRAG: &str = include_str!("../../shaders/overlay/overlay.frag");

/// Mirror of the `Params` block in `shaders/overlay/overlay_params.glsl` (member order is the layout).
#[derive(ShaderType)]
struct OverlayParams {
    u_mvp: M4,
    u_screen: V4,
}

/// One line segment with a colour at each end; colours interpolate linearly along it.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Segment {
    pub p0: [f32; 3],
    pub c0: [f32; 4],
    pub p1: [f32; 3],
    pub c1: [f32; 4],
}

/// CPU-side list of segments drawn at one pixel width.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LineBatch {
    pub width: f32,
    segments: Vec<Segment>,
}

impl LineBatch {
    pub fn new(width: f32) -> Self {
        Self { width, segments: Vec::new() }
    }

    pub fn push(&mut self, a: [f32; 3], b: [f32; 3], color: [f32; 4]) {
        self.push_gradient(a, color, b, color);
    }

    pub fn push_gradient(&mut self, p0: [f32; 3], c0: [f32; 4], p1: [f32; 3], c1: [f32; 4]) {
        self.segments.push(Segment { p0, c0, p1, c1 });
    }

    /// Line-list vertices, two per segment.
    pub fn push_pairs(&mut self, positions: &[[f32; 3]], color: [f32; 4]) {
        for pair in positions.chunks_exact(2) {
            self.push(pair[0], pair[1], color);
        }
    }

    pub fn segments(&self) -> &[Segment] {
        &self.segments
    }

    pub fn len(&self) -> usize {
        self.segments.len()
    }

    pub fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }

    pub fn clear(&mut self) {
        self.segments.clear();
    }
}

/// A 3D cross marker.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cross {
    pub center: [f32; 3],
    pub size: f32,
    pub color: [f32; 4],
}

impl Cross {
    pub fn new(center: [f32; 3], size: f32, color: [f32; 4]) -> Self {
        Self { center, size, color }
    }

    /// Six segments from the centre outwards: +X, -X, +Y, -Y, +Z, -Z.
    pub fn push_rays(&self, batch: &mut LineBatch) {
        let [x, y, z] = self.center;
        let s = self.size;
        for d in [[s, 0.0, 0.0], [-s, 0.0, 0.0], [0.0, s, 0.0], [0.0, -s, 0.0], [0.0, 0.0, s], [0.0, 0.0, -s]] {
            batch.push(self.center, [x + d[0], y + d[1], z + d[2]], self.color);
        }
    }

    /// Three axis-spanning segments: -d to +d on X, Y and Z.
    pub fn push_axes(&self, batch: &mut LineBatch) {
        let [x, y, z] = self.center;
        let s = self.size;
        for d in [[s, 0.0, 0.0], [0.0, s, 0.0], [0.0, 0.0, s]] {
            batch.push([x - d[0], y - d[1], z - d[2]], [x + d[0], y + d[1], z + d[2]], self.color);
        }
    }
}

/// World points to viewport pixels; the UI draws the text. Points behind the camera or outside the depth range
/// project to `None`.
pub struct Labels;

impl Labels {
    pub fn project(
        world: Vec3,
        view_proj: Mat4,
        viewport_pos: Vec2,
        viewport_size: Vec2,
        y_offset: f32,
    ) -> Option<Vec2> {
        let clip = view_proj * world.extend(1.0);
        if clip.w <= 0.001 {
            return None;
        }
        let ndc = clip.truncate() / clip.w;
        // Depth is 0..1 here, unlike GL's -1..1.
        if !(0.0..=1.0).contains(&ndc.z) {
            return None;
        }
        Some(Vec2::new(
            viewport_pos.x + (ndc.x * 0.5 + 0.5) * viewport_size.x,
            viewport_pos.y + (1.0 - (ndc.y * 0.5 + 0.5)) * viewport_size.y - y_offset,
        ))
    }
}

/// Surface point and face normal under the mouse.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HoverPick {
    pub point: Vec3,
    pub normal: Vec3,
    pub triangle: usize,
}

impl HoverPick {
    /// `mouse` is viewport-local (0,0 = top-left). Outside the viewport, or off the mesh, nothing is hit.
    pub fn at(
        mouse: Vec2,
        size: Vec2,
        view: &Mat4,
        proj: &Mat4,
        picker: &MeshPicker,
        vertices: &[[f32; 3]],
        triangles: &[Triangle],
    ) -> Option<HoverPick> {
        if mouse.x < 0.0 || mouse.y < 0.0 || mouse.x > size.x || mouse.y > size.y {
            return None;
        }
        let (origin, direction) = unproject_ray(mouse.x, mouse.y, size.x, size.y, view, proj);
        let (point, triangle) = picker.pick_surface_point(origin, direction)?;
        let [a, b, c] = triangles.get(triangle)?.map(|i| Vec3::from(vertices[i as usize]));
        let normal = (b - a).cross(c - a);
        let normal = if normal.length() > 1e-6 { normal.normalize() } else { Vec3::Z };
        Some(HoverPick { point: point.as_vec3(), normal, triangle })
    }
}

/// Depth test and blending state of an overlay draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DrawStyle {
    pub depth_test: bool,
    pub blend: bool,
}

impl DrawStyle {
    const ALL: [DrawStyle; 4] = [
        DrawStyle { depth_test: false, blend: false },
        DrawStyle { depth_test: false, blend: true },
        DrawStyle { depth_test: true, blend: false },
        DrawStyle { depth_test: true, blend: true },
    ];

    fn index(self) -> usize {
        usize::from(self.depth_test) * 2 + usize::from(self.blend)
    }
}

/// Vertex of a world-space coloured triangle list.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct SolidVertex {
    pub position: [f32; 3],
    pub color: [f32; 4],
}

/// Uploaded [`LineBatch`].
#[derive(Debug, Clone)]
pub struct LineBuffer {
    buffer: wgpu::Buffer,
    segments: u32,
    width: f32,
}

/// Uploaded triangle list.
#[derive(Debug, Clone)]
pub struct SolidBuffer {
    buffer: wgpu::Buffer,
    vertices: u32,
}

/// The overlay programs: one params layout, a line and a solid pipeline per [`DrawStyle`]. Targets are the
/// scene pass of [`begin_scene_pass`] (colour, normals with writes masked off, depth).
pub struct OverlayPrograms {
    params_layout: wgpu::BindGroupLayout,
    lines: [wgpu::RenderPipeline; 4],
    solids: [wgpu::RenderPipeline; 4],
}

fn attribute(shader_location: u32, format: wgpu::VertexFormat, offset: u64) -> wgpu::VertexAttribute {
    wgpu::VertexAttribute { format, offset, shader_location }
}

impl OverlayPrograms {
    pub fn new(gpu: &Gpu) -> Result<Self> {
        use wgpu::VertexFormat as F;
        let device = &gpu.device;
        let includes = HashMap::from([(PARAMS_INCLUDE.to_owned(), PARAMS_SOURCE.to_owned())]);
        let line_vert = resolve_includes(LINE_VERT, &includes)?;
        let solid_vert = resolve_includes(SOLID_VERT, &includes)?;

        let params_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("overlay params"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("overlay"),
            bind_group_layouts: &[Some(&params_layout)],
            immediate_size: 0,
        });

        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let (vertex, fragment) = (wgpu::naga::ShaderStage::Vertex, wgpu::naga::ShaderStage::Fragment);
        let line_module = glsl_module(device, "overlay line.vert", &line_vert, vertex);
        let solid_module = glsl_module(device, "overlay solid.vert", &solid_vert, vertex);
        let frag_module = glsl_module(device, "overlay.frag", OVERLAY_FRAG, fragment);

        let segment_attrs = [
            attribute(0, F::Float32x3, 0),
            attribute(1, F::Float32x4, 12),
            attribute(2, F::Float32x3, 28),
            attribute(3, F::Float32x4, 40),
        ];
        let solid_attrs = [attribute(0, F::Float32x3, 0), attribute(1, F::Float32x4, 12)];
        let segment_buffer = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Segment>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &segment_attrs,
        };
        let solid_buffer = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<SolidVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &solid_attrs,
        };
        let blend_component = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::SrcAlpha,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        };
        let build =
            |label: &str, module: &wgpu::ShaderModule, buffer: &wgpu::VertexBufferLayout, style: DrawStyle| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(&layout),
                    vertex: wgpu::VertexState {
                        module,
                        entry_point: Some("main"),
                        compilation_options: Default::default(),
                        buffers: &[Some(buffer.clone())],
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &frag_module,
                        entry_point: Some("main"),
                        compilation_options: Default::default(),
                        targets: &[
                            Some(wgpu::ColorTargetState {
                                format: COLOR_FORMAT,
                                blend: style
                                    .blend
                                    .then_some(wgpu::BlendState { color: blend_component, alpha: blend_component }),
                                write_mask: wgpu::ColorWrites::ALL,
                            }),
                            // The view-normal attachment is not written: the program has one output.
                            Some(wgpu::ColorTargetState {
                                format: NORMAL_FORMAT,
                                blend: None,
                                write_mask: wgpu::ColorWrites::empty(),
                            }),
                        ],
                    }),
                    primitive: wgpu::PrimitiveState::default(),
                    depth_stencil: Some(wgpu::DepthStencilState {
                        format: DEPTH_FORMAT,
                        // depth_mask is a no-op: with the depth test on, every draw writes depth.
                        depth_write_enabled: Some(style.depth_test),
                        depth_compare: Some(if style.depth_test {
                            wgpu::CompareFunction::LessEqual
                        } else {
                            wgpu::CompareFunction::Always
                        }),
                        stencil: Default::default(),
                        bias: Default::default(),
                    }),
                    multisample: Default::default(),
                    multiview_mask: None,
                    cache: None,
                })
            };
        let lines = DrawStyle::ALL.map(|style| build("overlay lines", &line_module, &segment_buffer, style));
        let solids = DrawStyle::ALL.map(|style| build("overlay solid", &solid_module, &solid_buffer, style));
        if let Some(err) = pollster::block_on(scope.pop()) {
            return Err(RenderError::Asset(format!("overlay pipelines failed validation: {err}")));
        }
        Ok(Self { params_layout, lines, solids })
    }

    pub fn upload_lines(&self, gpu: &Gpu, batch: &LineBatch) -> Option<LineBuffer> {
        (!batch.is_empty()).then(|| LineBuffer {
            buffer: gpu.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("overlay lines"),
                contents: bytemuck::cast_slice(batch.segments()),
                usage: wgpu::BufferUsages::VERTEX,
            }),
            segments: batch.len() as u32,
            // NVIDIA rasterizes GL aliased wide lines at the rounded integer width (1.1 draws 1 px).
            width: batch.width.round().max(1.0),
        })
    }

    pub fn upload_triangles(&self, gpu: &Gpu, vertices: &[SolidVertex]) -> Option<SolidBuffer> {
        (!vertices.is_empty()).then(|| SolidBuffer {
            buffer: gpu.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("overlay triangles"),
                contents: bytemuck::cast_slice(vertices),
                usage: wgpu::BufferUsages::VERTEX,
            }),
            vertices: vertices.len() as u32,
        })
    }

    fn params(&self, gpu: &Gpu, view_proj: Mat4, viewport: (u32, u32), width: f32) -> wgpu::BindGroup {
        let mut bytes = UniformBuffer::new(Vec::<u8>::new());
        let params = OverlayParams {
            u_mvp: view_proj.into(),
            u_screen: Vec4::new(viewport.0 as f32, viewport.1 as f32, width, 0.0).into(),
        };
        bytes.write(&params).expect("overlay params encode");
        // One buffer per draw: draws share a pass, so a rewritten shared uniform would show only its last value.
        let buffer = gpu.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("overlay params"),
            contents: bytes.as_ref(),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("overlay params"),
            layout: &self.params_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() }],
        })
    }

    /// `view_proj` is `proj * view`; `viewport` is the target size in pixels.
    pub fn draw_lines(
        &self,
        gpu: &Gpu,
        pass: &mut wgpu::RenderPass<'_>,
        lines: &LineBuffer,
        view_proj: Mat4,
        viewport: (u32, u32),
        style: DrawStyle,
    ) {
        let params = self.params(gpu, view_proj, viewport, lines.width);
        pass.set_pipeline(&self.lines[style.index()]);
        pass.set_bind_group(0, &params, &[]);
        pass.set_vertex_buffer(0, lines.buffer.slice(..));
        pass.draw(0..6, 0..lines.segments);
    }

    pub fn draw_triangles(
        &self,
        gpu: &Gpu,
        pass: &mut wgpu::RenderPass<'_>,
        triangles: &SolidBuffer,
        view_proj: Mat4,
        viewport: (u32, u32),
        style: DrawStyle,
    ) {
        let params = self.params(gpu, view_proj, viewport, 0.0);
        pass.set_pipeline(&self.solids[style.index()]);
        pass.set_bind_group(0, &params, &[]);
        pass.set_vertex_buffer(0, triangles.buffer.slice(..));
        pass.draw(0..triangles.vertices, 0..1);
    }
}

/// The frame's overlay pass: app overlays (connect points, light icons) first, then the collision view.
/// Opens no pass when there is nothing to draw.
pub(crate) fn draw_all(renderer: &mut SceneRenderer, gpu: &Gpu, frame: &FrameInfo) -> Result<()> {
    let SceneRenderer { scene_root, collision, overlays, frame: state, .. } = renderer;
    let Some(targets) = state.targets.as_ref() else { return Ok(()) };
    let wants_collision = collision.wants_draw();
    if overlays.is_empty() && !wants_collision {
        return Ok(());
    }
    let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("overlays") });
    let result = {
        let mut pass = begin_scene_pass(&mut encoder, targets, false);
        for overlay in overlays.iter_mut() {
            overlay.draw(gpu, &mut pass, frame);
        }
        if wants_collision {
            collision.draw(gpu, scene_root.as_ref(), &mut pass, frame)
        } else {
            Ok(())
        }
    };
    gpu.queue.submit([encoder.finish()]);
    result
}
