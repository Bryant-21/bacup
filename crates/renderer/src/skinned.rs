//! Skinned mesh renderer and weight overlay.
//!
//! Mesh building reuses `nif_core::skinning` (`SkinData`, `shape_skin::extract`) and the skeleton comes from
//! `nif_core::bone_edit`. The renderer draws into a pass the caller owns.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use encase::{ShaderType, UniformBuffer};
use glam::{DMat4, Mat3, Mat4, Vec3};
use nif_core::bone_edit::quat_util::{IDENTITY, mat_mul, mat_to_quat, mat_vec, quat_multiply, quat_normalize, quat_to_matrix};
use nif_core::bone_edit::skeleton::SkeletonManager;
use nif_core::bone_edit::{Mat3 as RotMat3, Quat, Vec3 as Vec3d};
use nif_core::model::{NifBlock, NifFile, NifValue};
use nif_core::operations::access::ref_list;
use nif_core::operations::nif_file_ext::Transform;
use nif_core::skinning::{SkinData, shape_skin};
use wgpu::util::DeviceExt;

use crate::error::{RenderError, Result};
use crate::gpu::Gpu;
use crate::shader::{M4, V3, glsl_module, resolve_includes};

pub const MAX_BONES: usize = 128;
pub const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

const PARAMS_INCLUDE: &str = "skinned/skinned_params.glsl";
const PARAMS_SOURCE: &str = include_str!("../shaders/skinned/skinned_params.glsl");
const VERT_SOURCE: &str = include_str!("../shaders/skinned/skinned.vert");
const FRAG_SOURCE: &str = include_str!("../shaders/skinned/skinned.frag");

/// Row-major 4x4 (`m[row][col]`), the layout `SkinData::inv_bind_transforms` uses.
pub type Rows4 = [[f32; 4]; 4];

/// A contiguous range of indices in the index buffer for one segment.
#[derive(Debug, Clone, PartialEq)]
pub struct SegmentSubmesh {
    pub segment_id: i32,
    /// First index (not a byte offset).
    pub start_index: u32,
    pub tri_count: u32,
    pub color: [f32; 3],
}

pub struct SkinnedMesh {
    vertex_buffer: wgpu::Buffer,
    weight_buffer: wgpu::Buffer,
    bone_index_buffer: wgpu::Buffer,
    segment_color_buffer: wgpu::Buffer,
    vertex_color_buffer: wgpu::Buffer,
    mask_buffer: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
    pub vertex_count: u32,
    pub index_count: u32,
    pub bone_names: Vec<String>,
    pub inv_bind_transforms: Vec<Rows4>,
    /// NIF skeleton bind-pose worlds by bone name, set by [`attach_nif_bind_worlds`].
    pub bind_world_transforms: HashMap<String, DMat4>,
    pub diffuse: Option<wgpu::TextureView>,
    pub segment_submeshes: Vec<SegmentSubmesh>,
}

fn vertex_buffer<T: bytemuck::NoUninit>(gpu: &Gpu, label: &str, data: &[T]) -> wgpu::Buffer {
    gpu.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(label),
        contents: bytemuck::cast_slice(data),
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
    })
}

fn four<T: Copy + Default>(row: &[T]) -> [T; 4] {
    std::array::from_fn(|i| row.get(i).copied().unwrap_or_default())
}

impl SkinnedMesh {
    /// `None` when the data has no vertices or triangles.
    pub fn from_skin_data(gpu: &Gpu, skin: &SkinData, segment_colors: Option<&[[f32; 3]]>) -> Option<SkinnedMesh> {
        let n = skin.num_vertices();
        if n == 0 || skin.num_triangles() == 0 {
            return None;
        }
        let interleaved: Vec<[f32; 8]> = (0..n)
            .map(|i| {
                let p = skin.vertices[i];
                let nrm = skin.normals.get(i).copied().unwrap_or_default();
                let uv = skin.uvs.get(i).copied().unwrap_or_default();
                [p[0], p[1], p[2], nrm[0], nrm[1], nrm[2], uv[0], uv[1]]
            })
            .collect();
        let weights: Vec<[f32; 4]> = (0..n).map(|i| four(skin.weights.get(i).map_or(&[][..], Vec::as_slice))).collect();
        let bone_indices: Vec<[i32; 4]> =
            (0..n).map(|i| four(skin.bone_indices.get(i).map_or(&[][..], Vec::as_slice))).collect();
        let segment_colors = match segment_colors {
            Some(colors) if colors.len() == n => colors.to_vec(),
            _ => vec![[0.0; 3]; n],
        };
        let indices: Vec<u32> = skin.triangles.iter().flatten().copied().collect();
        Some(SkinnedMesh {
            vertex_buffer: vertex_buffer(gpu, "skinned vertices", &interleaved),
            weight_buffer: vertex_buffer(gpu, "skinned weights", &weights),
            bone_index_buffer: vertex_buffer(gpu, "skinned bone indices", &bone_indices),
            segment_color_buffer: vertex_buffer(gpu, "skinned segment colors", &segment_colors),
            // Defaults until `set_vertex_colors` and `set_mask` write them: (0,0,0,1) and 0.
            vertex_color_buffer: vertex_buffer(gpu, "skinned vertex colors", &vec![[0.0f32, 0.0, 0.0, 1.0]; n]),
            mask_buffer: vertex_buffer(gpu, "skinned mask", &vec![0.0f32; n]),
            index_buffer: gpu.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("skinned indices"),
                contents: bytemuck::cast_slice(&indices),
                usage: wgpu::BufferUsages::INDEX,
            }),
            vertex_count: n as u32,
            index_count: indices.len() as u32,
            bone_names: skin.bone_names.clone(),
            inv_bind_transforms: skin.inv_bind_transforms.clone(),
            bind_world_transforms: HashMap::new(),
            diffuse: None,
            segment_submeshes: Vec::new(),
        })
    }

    /// Builds one BSTriShape with BSSkin data.
    pub fn from_nif_shape(gpu: &Gpu, nif: &NifFile, shape: &NifBlock) -> Option<SkinnedMesh> {
        let mut skin = shape_skin::extract(nif, shape).ok()?;
        skin.inv_bind_transforms = nif.skin_inverse_binds(shape.block_id).iter().map(transform_rows).collect();
        Self::from_skin_data(gpu, &skin, None)
    }

    /// Per-vertex RGBA shown by `vertex_color_mode`.
    pub fn set_vertex_colors(&self, gpu: &Gpu, colors: &[[f32; 4]]) {
        gpu.queue.write_buffer(&self.vertex_color_buffer, 0, bytemuck::cast_slice(colors));
    }

    /// Per-vertex mask (0 = editable, 1 = locked) shown by `show_mask`.
    pub fn set_mask(&self, gpu: &Gpu, mask: &[f32]) {
        gpu.queue.write_buffer(&self.mask_buffer, 0, bytemuck::cast_slice(mask));
    }

    /// Rewrites the first four influences per vertex; the vertex count must not change.
    pub fn set_weights(&self, gpu: &Gpu, weights: &[Vec<f32>], bone_indices: &[Vec<i32>]) -> crate::error::Result<()> {
        let expected = self.vertex_count as usize;
        if weights.len() != expected || bone_indices.len() != expected {
            return Err(crate::error::RenderError::Asset(format!(
                "weight upload has {} weight rows and {} bone-index rows for {expected} vertices",
                weights.len(),
                bone_indices.len()
            )));
        }
        let w: Vec<[f32; 4]> = weights.iter().map(|r| four(r)).collect();
        let bi: Vec<[i32; 4]> = bone_indices.iter().map(|r| four(r)).collect();
        gpu.queue.write_buffer(&self.weight_buffer, 0, bytemuck::cast_slice(&w));
        gpu.queue.write_buffer(&self.bone_index_buffer, 0, bytemuck::cast_slice(&bi));
        Ok(())
    }

    /// Per-vertex RGB shown by `segment_mode` (segment or all-bone colours).
    pub fn set_segment_colors(&self, gpu: &Gpu, colors: &[[f32; 3]]) {
        gpu.queue.write_buffer(&self.segment_color_buffer, 0, bytemuck::cast_slice(colors));
    }
}

fn transform_rows(t: &Transform) -> Rows4 {
    std::array::from_fn(|row| {
        std::array::from_fn(|col| match (row, col) {
            (3, 3) => 1.0,
            (3, _) => 0.0,
            (_, 3) => t.translation[row] as f32,
            _ => t.rotation[row][col] as f32,
        })
    })
}

fn rows_to_mat(rows: &Rows4) -> DMat4 {
    DMat4::from_cols_array_2d(&rows.map(|r| r.map(f64::from))).transpose()
}

fn rot_trans_to_mat(rot: &RotMat3, t: Vec3d) -> DMat4 {
    DMat4::from_cols_array_2d(&[
        [rot[0][0], rot[1][0], rot[2][0], 0.0],
        [rot[0][1], rot[1][1], rot[2][1], 0.0],
        [rot[0][2], rot[1][2], rot[2][2], 0.0],
        [t[0], t[1], t[2], 1.0],
    ])
}

fn quat_trans_to_mat(q: Quat, t: Vec3d) -> DMat4 {
    rot_trans_to_mat(&quat_to_matrix(q), t)
}

/// A user pose edit on top of the animated or reference pose.
#[derive(Debug, Clone, Copy)]
pub struct BoneDelta {
    pub translation: Vec3d,
    pub rotation: Quat,
}

fn is_identity_quat(q: Quat) -> bool {
    // Tolerances: atol 1e-8, rtol 1e-5 against the identity quaternion (0, 0, 0, 1).
    q.iter().zip(IDENTITY).all(|(a, b)| (a - b).abs() <= 1e-8 + 1e-5 * b.abs())
}

/// Skinning matrices for `mesh` (math form: `skin_matrix * v`), `skin = anim_delta * bind_correction` where
/// `bind_correction = nif_bind_world * inv_bind` and `anim_delta = current_world * inverse(ref_world)`.
/// Falls back to `current_world * inv_bind` without NIF bind worlds. Bones the skeleton lacks get identity.
pub fn compute_bone_matrices(
    skeleton: &SkeletonManager,
    mesh: &SkinnedMesh,
    deltas: Option<&HashMap<String, BoneDelta>>,
    anim_positions: Option<&HashMap<String, Vec3d>>,
    anim_rotations: Option<&HashMap<String, RotMat3>>,
) -> Vec<Mat4> {
    let has_inv_bind = mesh.inv_bind_transforms.len() == mesh.bone_names.len();
    let has_bind_world = !mesh.bind_world_transforms.is_empty();
    let anim = anim_positions.filter(|m| !m.is_empty());
    let rotations = anim_rotations.filter(|m| !m.is_empty());
    let identity3: RotMat3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    let worlds = skeleton.world_transforms();
    let world_of = |name: &str| skeleton.get_bone_index(name).map(|i| worlds[i]);

    let mut matrices = Vec::with_capacity(mesh.bone_names.len());
    for (i, bone_name) in mesh.bone_names.iter().enumerate() {
        let (mut cur_t, mut cur_r): (Vec3d, Quat) = if let Some(pos) = anim.and_then(|m| m.get(bone_name)) {
            (*pos, rotations.and_then(|m| m.get(bone_name)).map_or(IDENTITY, mat_to_quat))
        } else if let Some(anim) = anim {
            // Animation is active but this bone has no data (a _skin bone): follow the nearest animated ancestor.
            let Some(bone_idx) = skeleton.get_bone_index(bone_name) else {
                matrices.push(Mat4::IDENTITY);
                continue;
            };
            let mut chain = vec![bone_idx];
            let mut cur = bone_idx;
            let mut ancestor = None;
            loop {
                let pid = skeleton.parent_indices[cur];
                if pid < 0 || pid as usize >= skeleton.bone_names.len() {
                    break;
                }
                let pname = &skeleton.bone_names[pid as usize];
                if let Some(pos) = anim.get(pname) {
                    ancestor = Some((*pos, rotations.and_then(|m| m.get(pname)).copied().unwrap_or(identity3)));
                    break;
                }
                chain.push(pid as usize);
                cur = pid as usize;
            }
            if let Some((mut world_t, mut world_r)) = ancestor {
                for &idx in chain.iter().rev() {
                    let local_r = quat_to_matrix(skeleton.ref_rotations[idx]);
                    let rotated = mat_vec(&world_r, skeleton.ref_translations[idx]);
                    world_t = [rotated[0] + world_t[0], rotated[1] + world_t[1], rotated[2] + world_t[2]];
                    world_r = mat_mul(&world_r, &local_r);
                }
                (world_t, mat_to_quat(&world_r))
            } else {
                let (t, r) = worlds[bone_idx];
                (t, mat_to_quat(&r))
            }
        } else {
            let Some((t, r)) = world_of(bone_name) else {
                matrices.push(Mat4::IDENTITY);
                continue;
            };
            (t, mat_to_quat(&r))
        };

        if let Some(delta) = deltas.and_then(|d| d.get(bone_name)) {
            cur_t = [cur_t[0] + delta.translation[0], cur_t[1] + delta.translation[1], cur_t[2] + delta.translation[2]];
            if !is_identity_quat(delta.rotation) {
                cur_r = quat_normalize(quat_multiply(delta.rotation, cur_r));
            }
        }

        let current = quat_trans_to_mat(cur_r, cur_t);
        let skin = if has_inv_bind {
            let inv_bind = rows_to_mat(&mesh.inv_bind_transforms[i]);
            let bind_world = if has_bind_world { mesh.bind_world_transforms.get(bone_name) } else { None };
            match (bind_world, world_of(bone_name)) {
                (Some(bind_world), Some((ref_t, ref_r))) => {
                    let ref_mat = quat_trans_to_mat(mat_to_quat(&ref_r), ref_t);
                    current * ref_mat.inverse() * (*bind_world * inv_bind)
                }
                _ => current * inv_bind,
            }
        } else {
            current
        };
        matrices.push(skin.as_mat4());
    }
    matrices
}

/// Attaches the skeleton NIF's bone world transforms to each mesh, so the reference pose shares a coordinate
/// system with the BSSkin inverse binds. Scale is ignored.
pub fn attach_nif_bind_worlds(skeleton_nif_path: &Path, meshes: &mut [SkinnedMesh]) -> Result<()> {
    let nif = NifFile::load(skeleton_nif_path)
        .map_err(|e| RenderError::Asset(format!("{}: {e}", skeleton_nif_path.display())))?;
    let mut parent_of: HashMap<usize, usize> = HashMap::new();
    let mut node_by_name: HashMap<&str, usize> = HashMap::new();
    for block in nif.blocks.iter().filter(|b| b.type_name == "NiNode") {
        for child in ref_list(block.get_field("Children")).into_iter().filter(|c| *c >= 0) {
            parent_of.insert(child as usize, block.block_id);
        }
        if let Some(NifValue::String(name)) = block.get_field("Name")
            && !name.is_empty()
        {
            node_by_name.insert(name, block.block_id);
        }
    }
    let world = |block_id: usize| -> DMat4 {
        let mut chain = vec![];
        let mut seen = HashSet::new();
        let mut current = Some(block_id);
        while let Some(id) = current.filter(|id| seen.insert(*id)) {
            chain.push(id);
            current = parent_of.get(&id).copied();
        }
        chain.iter().rev().filter_map(|id| nif.get_block(*id)).fold(DMat4::IDENTITY, |acc, block| {
            let local = Transform::from_block(block);
            acc * rot_trans_to_mat(&local.rotation, local.translation)
        })
    };
    for mesh in meshes {
        mesh.bind_world_transforms = mesh
            .bone_names
            .iter()
            .filter_map(|name| Some((name.clone(), world(*node_by_name.get(name.as_str())?))))
            .collect();
    }
    Ok(())
}

/// Weight heatmap selection state: feed `selected_bone_index` into [`DrawParams`].
#[derive(Debug, Clone)]
pub struct WeightOverlay {
    pub enabled: bool,
    pub selected_bone_index: i32,
    pub selected_bone_name: String,
}

impl Default for WeightOverlay {
    fn default() -> Self {
        Self { enabled: false, selected_bone_index: -1, selected_bone_name: String::new() }
    }
}

impl WeightOverlay {
    pub fn select_bone(&mut self, bone_index: i32, bone_name: &str) {
        self.selected_bone_index = bone_index;
        self.selected_bone_name = bone_name.to_owned();
        self.enabled = true;
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

#[derive(Debug, Clone)]
pub struct DrawParams<'a> {
    pub mvp: Mat4,
    pub model: Mat4,
    pub normal_matrix: Mat3,
    /// Empty draws unskinned. Only the first [`MAX_BONES`] are used.
    pub bone_matrices: &'a [Mat4],
    pub light_dir: Vec3,
    pub light_color: Vec3,
    pub ambient: Vec3,
    pub weight_mode: bool,
    /// -1 shows the total weight sum.
    pub selected_bone_index: i32,
    pub segment_mode: bool,
    pub vertex_color_mode: bool,
    pub alpha: f32,
    pub show_mask: bool,
}

impl Default for DrawParams<'_> {
    fn default() -> Self {
        Self {
            mvp: Mat4::IDENTITY,
            model: Mat4::IDENTITY,
            normal_matrix: Mat3::IDENTITY,
            bone_matrices: &[],
            light_dir: Vec3::new(0.5, 0.7, 1.0),
            light_color: Vec3::ONE,
            ambient: Vec3::splat(0.3),
            weight_mode: false,
            selected_bone_index: -1,
            segment_mode: false,
            vertex_color_mode: false,
            alpha: 1.0,
            show_mask: false,
        }
    }
}

/// Mirror of the `Params` block in `shaders/skinned/skinned_params.glsl` (member order is the layout).
/// `u_normal_matrix` is a GLSL `mat3`: std140 stores it as three 16-byte columns, same as `[V3; 3]`.
#[derive(ShaderType)]
struct SkinnedParams {
    u_mvp: M4,
    u_model: M4,
    u_normal_matrix: [V3; 3],
    u_bone_matrices: [M4; MAX_BONES],
    u_light_dir: V3,
    u_light_color: V3,
    u_ambient: V3,
    u_submesh_color: V3,
    u_alpha: f32,
    u_selected_bone: i32,
    u_skinned: i32,
    u_weight_mode: i32,
    u_has_texture: i32,
    u_segment_mode: i32,
    u_use_submesh_color: i32,
    u_vertex_color_mode: i32,
    u_show_mask: i32,
}

struct Variant {
    has_texture: bool,
    use_submesh_color: bool,
    submesh_color: [f32; 3],
}

impl SkinnedParams {
    fn new(draw: &DrawParams, variant: &Variant) -> Self {
        let bones = &draw.bone_matrices[..draw.bone_matrices.len().min(MAX_BONES)];
        let normal = draw.normal_matrix;
        Self {
            u_mvp: draw.mvp.into(),
            u_model: draw.model.into(),
            u_normal_matrix: [normal.x_axis.into(), normal.y_axis.into(), normal.z_axis.into()],
            u_bone_matrices: std::array::from_fn(|i| bones.get(i).copied().unwrap_or(Mat4::IDENTITY).into()),
            u_light_dir: draw.light_dir.into(),
            u_light_color: draw.light_color.into(),
            u_ambient: draw.ambient.into(),
            u_submesh_color: V3(variant.submesh_color),
            u_alpha: draw.alpha,
            u_selected_bone: draw.selected_bone_index,
            u_skinned: i32::from(!bones.is_empty()),
            u_weight_mode: i32::from(draw.weight_mode),
            u_has_texture: i32::from(variant.has_texture),
            u_segment_mode: i32::from(draw.segment_mode),
            u_use_submesh_color: i32::from(variant.use_submesh_color),
            u_vertex_color_mode: i32::from(draw.vertex_color_mode),
            u_show_mask: i32::from(draw.show_mask),
        }
    }
}

pub struct SkinnedRenderer {
    pipeline: wgpu::RenderPipeline,
    params_layout: wgpu::BindGroupLayout,
    texture_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    white: wgpu::TextureView,
}

fn stream(array_stride: u64, attributes: &[wgpu::VertexAttribute]) -> Option<wgpu::VertexBufferLayout<'_>> {
    Some(wgpu::VertexBufferLayout { array_stride, step_mode: wgpu::VertexStepMode::Vertex, attributes })
}

fn attribute(shader_location: u32, format: wgpu::VertexFormat, offset: u64) -> wgpu::VertexAttribute {
    wgpu::VertexAttribute { format, offset, shader_location }
}

impl SkinnedRenderer {
    /// Draws into passes with `color_format` and [`DEPTH_FORMAT`], alpha-blended, no culling.
    pub fn new(gpu: &Gpu, color_format: wgpu::TextureFormat) -> Result<SkinnedRenderer> {
        Self::build(gpu, color_format, false)
    }

    /// Draws inside the `SceneRenderer` overlay pass (an [`crate::Overlay`]): colour plus the view-normal
    /// attachment, which is left unwritten.
    pub fn for_scene_pass(gpu: &Gpu) -> Result<SkinnedRenderer> {
        Self::build(gpu, crate::frame::COLOR_FORMAT, true)
    }

    fn build(gpu: &Gpu, color_format: wgpu::TextureFormat, scene_pass: bool) -> Result<SkinnedRenderer> {
        use wgpu::VertexFormat as F;
        let device = &gpu.device;
        let includes = HashMap::from([(PARAMS_INCLUDE.to_owned(), PARAMS_SOURCE.to_owned())]);
        let vertex_src = resolve_includes(VERT_SOURCE, &includes)?;
        let fragment_src = resolve_includes(FRAG_SOURCE, &includes)?;

        let params_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("skinned params"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                count: None,
            }],
        });
        let texture_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("skinned texture"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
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
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("skinned"),
            bind_group_layouts: &[Some(&params_layout), Some(&texture_layout)],
            immediate_size: 0,
        });

        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let vertex = glsl_module(device, "skinned.vert", &vertex_src, wgpu::naga::ShaderStage::Vertex);
        let fragment = glsl_module(device, "skinned.frag", &fragment_src, wgpu::naga::ShaderStage::Fragment);
        let main_attrs = [attribute(0, F::Float32x3, 0), attribute(1, F::Float32x3, 12), attribute(2, F::Float32x2, 24)];
        let weight_attrs = [attribute(3, F::Float32x4, 0)];
        let index_attrs = [attribute(4, F::Sint32x4, 0)];
        let segment_attrs = [attribute(5, F::Float32x3, 0)];
        let color_attrs = [attribute(6, F::Float32x4, 0)];
        let mask_attrs = [attribute(7, F::Float32, 0)];
        let buffers = [
            stream(32, &main_attrs),
            stream(16, &weight_attrs),
            stream(16, &index_attrs),
            stream(12, &segment_attrs),
            stream(16, &color_attrs),
            stream(4, &mask_attrs),
        ];
        let blend = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::SrcAlpha,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        };
        let mut targets = vec![Some(wgpu::ColorTargetState {
            format: color_format,
            blend: Some(wgpu::BlendState { color: blend, alpha: blend }),
            write_mask: wgpu::ColorWrites::ALL,
        })];
        if scene_pass {
            targets.push(Some(wgpu::ColorTargetState {
                format: crate::frame::NORMAL_FORMAT,
                blend: None,
                write_mask: wgpu::ColorWrites::empty(),
            }));
        }
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("skinned"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &vertex,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                buffers: &buffers,
            },
            fragment: Some(wgpu::FragmentState {
                module: &fragment,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                targets: &targets,
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        if let Some(err) = pollster::block_on(scope.pop()) {
            return Err(RenderError::Asset(format!("skinned pipeline failed validation: {err}")));
        }

        let white = device.create_texture_with_data(
            &gpu.queue,
            &wgpu::TextureDescriptor {
                label: Some("skinned white"),
                size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &[255, 255, 255, 255],
        );
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Ok(SkinnedRenderer { pipeline, params_layout, texture_layout, sampler, white: white.create_view(&Default::default()) })
    }

    fn bind_draw(&self, gpu: &Gpu, pass: &mut wgpu::RenderPass<'_>, mesh: &SkinnedMesh, draw: &DrawParams, variant: &Variant) {
        let mut bytes = UniformBuffer::new(Vec::<u8>::new());
        bytes.write(&SkinnedParams::new(draw, variant)).expect("skinned params encode");
        // One buffer per draw: submesh draws in a single pass must not share a rewritten uniform.
        let params = gpu.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("skinned params"),
            contents: bytes.as_ref(),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let params_group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("skinned params"),
            layout: &self.params_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() }],
        });
        let texture_group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("skinned texture"),
            layout: &self.texture_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(mesh.diffuse.as_ref().unwrap_or(&self.white)),
                },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &params_group, &[]);
        pass.set_bind_group(1, &texture_group, &[]);
        pass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
        pass.set_vertex_buffer(1, mesh.weight_buffer.slice(..));
        pass.set_vertex_buffer(2, mesh.bone_index_buffer.slice(..));
        pass.set_vertex_buffer(3, mesh.segment_color_buffer.slice(..));
        pass.set_vertex_buffer(4, mesh.vertex_color_buffer.slice(..));
        pass.set_vertex_buffer(5, mesh.mask_buffer.slice(..));
        pass.set_index_buffer(mesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
    }

    /// Draws the whole mesh: normal, weight heatmap, segment or vertex-colour shading per `draw`.
    pub fn render(&self, gpu: &Gpu, pass: &mut wgpu::RenderPass<'_>, mesh: &SkinnedMesh, draw: &DrawParams) {
        let variant = Variant { has_texture: mesh.diffuse.is_some(), use_submesh_color: false, submesh_color: [0.0; 3] };
        self.bind_draw(gpu, pass, mesh, draw, &variant);
        pass.draw_indexed(0..mesh.index_count, 0, 0..1);
    }

    /// One draw per segment submesh with a flat colour (hard boundaries). Segments other than
    /// `selected_segment_id` (-1 = none) are scaled by `dim_factor`.
    pub fn render_submeshes(
        &self,
        gpu: &Gpu,
        pass: &mut wgpu::RenderPass<'_>,
        mesh: &SkinnedMesh,
        draw: &DrawParams,
        selected_segment_id: i32,
        dim_factor: f32,
    ) {
        let draw = DrawParams {
            weight_mode: false,
            vertex_color_mode: false,
            segment_mode: true,
            selected_bone_index: -1,
            ..draw.clone()
        };
        for submesh in &mesh.segment_submeshes {
            let dim = if selected_segment_id >= 0 && submesh.segment_id != selected_segment_id { dim_factor } else { 1.0 };
            let variant = Variant { has_texture: false, use_submesh_color: true, submesh_color: submesh.color.map(|c| c * dim) };
            self.bind_draw(gpu, pass, mesh, &draw, &variant);
            pass.draw_indexed(submesh.start_index..submesh.start_index + submesh.tri_count * 3, 0, 0..1);
        }
    }
}
