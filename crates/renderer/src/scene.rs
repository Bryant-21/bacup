use std::path::Path;
use std::sync::Arc;

use glam::{Mat4, Vec3};
use wgpu::util::DeviceExt;

use crate::backend::sf::SfBackend;
use crate::camera::OrbitCamera;
use crate::debug_modes::{DebugState, Selection};
use crate::error::{RenderError, Result};
use crate::families::GameId;
use crate::frame::{FrameInfo, FrameState};
use crate::gpu::Gpu;
use crate::lighting::LightingSetup;
use crate::material::Material;
use crate::modes::RenderMode;
use crate::nif::collision::CollisionOverlay;
use crate::overlay::{Overlay, collision::CollisionView};
use crate::particles::ParticleRenderer;
use crate::texture::AssetContext;
use crate::toggles::RenderToggles;

#[derive(Debug, Default, Clone)]
pub struct MeshArrays {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
}

/// Optional per-vertex streams.
#[derive(Debug, Default, Clone, Copy)]
pub struct VertexStreams<'a> {
    pub uv2: Option<&'a [[f32; 2]]>,
    pub colors: Option<&'a [[f32; 4]]>,
    pub tangents: Option<&'a [[f32; 3]]>,
    pub bitangents: Option<&'a [[f32; 3]]>,
}

/// One attribute of the interleaved vertex buffer; `name` is the `in_*` attribute name.
#[derive(Debug, Clone, PartialEq)]
pub struct VertexAttr {
    pub name: &'static str,
    pub offset: u64,
    pub format: wgpu::VertexFormat,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VertexLayout {
    pub stride: u64,
    pub attrs: Vec<VertexAttr>,
}

impl VertexLayout {
    pub fn has(&self, name: &str) -> bool {
        self.attrs.iter().any(|a| a.name == name)
    }
}

/// Position, normal, texcoord, then uv2, colour, tangent, bitangent when present.
pub fn interleave_vertex_data(
    positions: &[[f32; 3]],
    normals: &[[f32; 3]],
    uvs: &[[f32; 2]],
    streams: VertexStreams,
) -> (Vec<f32>, VertexLayout) {
    let mut attrs = Vec::new();
    let mut floats = 0u64;
    let mut add = |name: &'static str, n: u64, format: wgpu::VertexFormat| {
        attrs.push(VertexAttr { name, offset: floats * 4, format });
        floats += n;
    };
    add("in_position", 3, wgpu::VertexFormat::Float32x3);
    add("in_normal", 3, wgpu::VertexFormat::Float32x3);
    add("in_texcoord", 2, wgpu::VertexFormat::Float32x2);
    if streams.uv2.is_some() {
        add("in_texcoord2", 2, wgpu::VertexFormat::Float32x2);
    }
    if streams.colors.is_some() {
        add("in_color", 4, wgpu::VertexFormat::Float32x4);
    }
    if streams.tangents.is_some() {
        add("in_tangent", 3, wgpu::VertexFormat::Float32x3);
    }
    if streams.bitangents.is_some() {
        add("in_bitangent", 3, wgpu::VertexFormat::Float32x3);
    }
    let mut data = Vec::with_capacity(positions.len() * floats as usize);
    for i in 0..positions.len() {
        data.extend_from_slice(&positions[i]);
        data.extend_from_slice(&normals[i]);
        data.extend_from_slice(&uvs[i]);
        if let Some(s) = streams.uv2 {
            data.extend_from_slice(&s[i]);
        }
        if let Some(s) = streams.colors {
            data.extend_from_slice(&s[i]);
        }
        if let Some(s) = streams.tangents {
            data.extend_from_slice(&s[i]);
        }
        if let Some(s) = streams.bitangents {
            data.extend_from_slice(&s[i]);
        }
    }
    (data, VertexLayout { stride: floats * 4, attrs })
}

#[derive(Debug, Clone)]
pub struct Mesh {
    pub material: Material,
    pub index_count: u32,
    pub vertex_buffer: wgpu::Buffer,
    pub index_buffer: wgpu::Buffer,
    pub layout: VertexLayout,
}

impl Mesh {
    pub fn from_arrays(gpu: &Gpu, arrays: MeshArrays, material: Material) -> Result<Mesh> {
        let n = arrays.positions.len();
        if arrays.normals.len() != n || arrays.uvs.len() != n {
            return Err(RenderError::Asset(format!(
                "mesh arrays disagree: {n} positions, {} normals, {} uvs",
                arrays.normals.len(),
                arrays.uvs.len()
            )));
        }
        let (data, layout) =
            interleave_vertex_data(&arrays.positions, &arrays.normals, &arrays.uvs, VertexStreams::default());
        Ok(Self::from_interleaved(gpu, &data, &arrays.indices, layout, material))
    }

    pub fn from_interleaved(
        gpu: &Gpu,
        data: &[f32],
        indices: &[u32],
        layout: VertexLayout,
        material: Material,
    ) -> Mesh {
        let vertex_buffer = gpu.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("mesh vertices"),
            contents: bytemuck::cast_slice(data),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
        });
        let index_buffer = gpu.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("mesh indices"),
            contents: bytemuck::cast_slice(indices),
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
        });
        Mesh { material, index_count: indices.len() as u32, vertex_buffer, index_buffer, layout }
    }
}

#[derive(Debug, Clone)]
pub struct SceneNode {
    pub name: String,
    pub transform: Mat4,
    pub world: Mat4,
    pub visible: bool,
    pub meshes: Vec<Mesh>,
    pub children: Vec<SceneNode>,
    pub block_id: Option<u32>,
    pub nif_id: String,
    /// World-space bounding sphere for picking; set by `update_world_transforms`.
    pub bound_center: Vec3,
    pub bound_radius: f32,
    pub local_verts: Option<Arc<Vec<[f32; 3]>>>,
    /// Triangles over `local_verts`, for exact click picking.
    pub local_tris: Option<Arc<Vec<[u32; 3]>>>,
    pub is_external_geometry: bool,
    pub external_mesh_path: String,
    pub is_lod_batch: bool,
    pub source_block_ids: Vec<u32>,
    pub collision_overlay: Option<Arc<CollisionOverlay>>,
}

impl SceneNode {
    pub fn new(name: impl Into<String>, block_id: Option<u32>, nif_id: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            transform: Mat4::IDENTITY,
            world: Mat4::IDENTITY,
            visible: true,
            meshes: Vec::new(),
            children: Vec::new(),
            block_id,
            nif_id: nif_id.into(),
            bound_center: Vec3::ZERO,
            bound_radius: 0.0,
            local_verts: None,
            local_tris: None,
            is_external_geometry: false,
            external_mesh_path: String::new(),
            is_lod_batch: false,
            source_block_ids: Vec::new(),
            collision_overlay: None,
        }
    }
}

/// Mean-centred sphere scaled by the largest axis length.
fn bounds_from_verts(verts: &[[f32; 3]], world: Mat4) -> (Vec3, f32) {
    if verts.is_empty() {
        return (Vec3::ZERO, 0.0);
    }
    let mut sum = [0f64; 3];
    for v in verts {
        for (s, c) in sum.iter_mut().zip(v) {
            *s += f64::from(*c);
        }
    }
    let n = verts.len() as f64;
    let center = Vec3::new((sum[0] / n) as f32, (sum[1] / n) as f32, (sum[2] / n) as f32);
    let radius = verts.iter().map(|v| (Vec3::from(*v) - center).length()).fold(0.0, f32::max);
    let scale = [world.x_axis, world.y_axis, world.z_axis]
        .iter()
        .map(|c| c.truncate().length())
        .fold(0.0, f32::max);
    (world.transform_point3(center), radius * scale)
}

pub fn update_world_transforms(node: &mut SceneNode, parent: Mat4) {
    node.world = parent * node.transform;
    if !node.meshes.is_empty()
        && let Some(verts) = &node.local_verts
    {
        (node.bound_center, node.bound_radius) = bounds_from_verts(verts, node.world);
    }
    let world = node.world;
    for child in &mut node.children {
        update_world_transforms(child, world);
    }
}

pub struct SceneRenderer {
    pub scene_root: Option<SceneNode>,
    pub toggles: RenderToggles,
    pub mode: RenderMode,
    pub grid_visible: bool,
    /// Clear colour; mesh workspaces set it from their scene settings.
    pub bg_color: [f32; 3],
    pub grid: Option<crate::grid::Grid>,
    pub(crate) grid_cache: crate::grid::GridCache,
    pub collision: CollisionView,
    pub selection: Option<Selection>,
    pub debug: DebugState,
    pub overlays: Vec<Box<dyn Overlay>>,
    particles: ParticleRenderer,
    color: wgpu::TextureView,
    pub(crate) frame: FrameState,
}

impl SceneRenderer {
    pub fn new(gpu: &Gpu) -> Self {
        let color = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("renderer placeholder colour"),
            size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        Self {
            scene_root: None,
            toggles: RenderToggles::default(),
            mode: RenderMode::default(),
            grid_visible: false,
            bg_color: [0.18, 0.18, 0.20],
            grid: None,
            grid_cache: Default::default(),
            collision: CollisionView::default(),
            selection: None,
            debug: DebugState::default(),
            overlays: Vec::new(),
            particles: ParticleRenderer::default(),
            color: color.create_view(&wgpu::TextureViewDescriptor::default()),
            frame: FrameState::default(),
        }
    }

    /// Sizes the ground grid from the scene radius.
    pub fn init_grid(&mut self, scene_radius: f32) {
        self.grid = Some(crate::grid::grid_for_scene_radius(scene_radius));
    }

    pub fn ensure_fbo(&mut self, gpu: &Gpu, w: u32, h: u32) {
        self.frame.ensure_fbo(gpu, w, h);
    }

    pub fn ensure_game_backend(&mut self, gpu: &Gpu, game: GameId) {
        if let Err(err) = self.frame.ibl.ensure(gpu, game) {
            log::warn!("{game:?} environment resources failed: {err}");
        }
        if let Err(err) = crate::backend::fo4::set_game(&mut self.frame, gpu, game) {
            log::warn!("{game:?} shader family failed: {err}");
        }
    }

    /// Lights Starfield with the procedural cubes instead of the bundled HDR environment.
    pub fn use_procedural_starfield_environment(&mut self, gpu: &Gpu) {
        if let Err(err) = self.frame.ibl.use_procedural_starfield(gpu) {
            log::warn!("procedural Starfield environment failed: {err}");
        }
    }

    pub fn update_default_env(&mut self, gpu: &Gpu, assets: &AssetContext) {
        if let Err(err) = crate::backend::fo4::update_default_env(&mut self.frame, gpu, assets) {
            log::warn!("default environment map failed: {err}");
        }
    }

    pub fn load_sf_scene(&mut self, gpu: &Gpu, nif: &Path, extracted: &Path, exr: Option<&Path>) -> Result<()> {
        self.frame.sf.load_sf_scene(gpu, nif, extracted, exr)
    }

    pub fn unload_sf_scene(&mut self) {
        self.frame.sf.unload_sf_scene();
    }

    /// The Starfield backend: attach/detach NIFs, per-mesh visibility, the loaded scene.
    pub fn sf_backend(&mut self) -> &mut SfBackend {
        &mut self.frame.sf
    }

    pub fn render(&mut self, gpu: &Gpu, camera: &OrbitCamera, lighting: &LightingSetup) {
        if let Err(err) = self.try_render(gpu, camera, lighting) {
            log::warn!("renderer frame skipped: {err}");
        }
    }

    /// `render` with the failure returned; without targets (`ensure_fbo` not called) it draws nothing.
    pub fn try_render(&mut self, gpu: &Gpu, camera: &OrbitCamera, lighting: &LightingSetup) -> Result<()> {
        let Some(targets) = &self.frame.targets else { return Ok(()) };
        let (width, height) = targets.size;
        let frame = FrameInfo {
            view: camera.view_matrix(),
            proj: camera.projection_matrix(width as f32 / height.max(1) as f32),
            width,
            height,
        };
        self.frame.lighting = lighting.uniforms();
        self.frame.sf.lighting = crate::backend::sf::SfLighting::from_setup(lighting);
        crate::frame::render_frame(self, gpu, &frame)
    }

    /// The image `color_view` shows (the composite when SSAO produced one); `None` before `ensure_fbo`.
    pub fn color_texture(&self) -> Option<&wgpu::Texture> {
        self.frame.shown().map(|(texture, _)| texture)
    }

    pub fn color_view(&self) -> &wgpu::TextureView {
        self.frame.shown().map_or(&self.color, |(_, view)| view)
    }

    pub fn particles(&mut self) -> &mut ParticleRenderer {
        &mut self.particles
    }
}
