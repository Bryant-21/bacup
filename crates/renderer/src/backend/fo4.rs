//! FO4 scene backend: per-node draws and the material and effect uniforms.
//!
//! One uniform block per draw (`Params`, set 0) and one bind group of texture+sampler pairs (set 1) feed the
//! FO4 default program (spec-gloss meshes) or the effect program (BSEffectShaderProperty). Pipelines are cached
//! per (program, blend, cull, depth state, vertex layout). The textured base is drawn for the Textured and Unlit
//! modes; the other modes belong to `debug_modes`.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use encase::{ShaderType, UniformBuffer, internal::WriteInto};
use glam::{Mat4, Vec3};
use wgpu::util::DeviceExt;

use super::{GameEnv, GameIbl};
use crate::error::{RenderError, Result};
use crate::families::{self, FamilyShaders, GameId, ShaderFamily};
use crate::frame::{COLOR_FORMAT, DEPTH_FORMAT, FrameInfo, FrameState, NORMAL_FORMAT, ShadowInputs, begin_scene_pass};
use crate::gpu::Gpu;
use crate::ibl;
use crate::lighting::LightUniforms;
use crate::material::starfield::{self, SfProgram};
use crate::material::Material;
use crate::modes::RenderMode;
use crate::scene::{Mesh, SceneNode, SceneRenderer};
use crate::shader::{Fo4Params, M4, Std140F32, V3, V4, glsl_module, inject_defines, resolve_includes};
use crate::texture::{AssetContext, DecodedTexture, Texture2d, TextureCache, upload_decoded};
use crate::toggles::RenderToggles;

macro_rules! shader_files {
    ($($name:literal),* $(,)?) => {
        [$(($name, include_str!(concat!("../../shaders/", $name)))),*]
    };
}

const SHADER_FILES: [(&str, &str); 20] = shader_files![
    "includes/common.glsl",
    "includes/color_space.glsl",
    "includes/output.glsl",
    "includes/studio_rig.glsl",
    "includes/cubemap.glsl",
    "includes/fo4_params.glsl",
    "includes/fresnel.glsl",
    "includes/lighting.glsl",
    "includes/normal_decode.glsl",
    "materials/specgloss.glsl",
    "materials/metalrough.glsl",
    "materials/effect_emissive.glsl",
    "compose/shared_default.vert",
    "compose/fo4_default.frag",
    "compose/skyrimse_default.frag",
    "compose/ob_default.frag",
    "compose/fo76_default.frag",
    "compose/fo3_default.frag",
    "compose/shared_effect.vert",
    "compose/shared_effect.frag",
];

/// Polygon offset `-2.0 - render_layer` for blended meshes (the render layer is 0 for FO4).
const BLENDED_DEPTH_BIAS: i64 = -2;

/// Vertex attribute locations of both programs (`in_*` names of `VertexLayout`) and the format each reads.
pub(crate) const VERTEX_INPUTS: [(&str, wgpu::VertexFormat); 7] = [
    ("in_position", wgpu::VertexFormat::Float32x3),
    ("in_normal", wgpu::VertexFormat::Float32x3),
    ("in_texcoord", wgpu::VertexFormat::Float32x2),
    ("in_texcoord2", wgpu::VertexFormat::Float32x2),
    ("in_tangent", wgpu::VertexFormat::Float32x3),
    ("in_bitangent", wgpu::VertexFormat::Float32x3),
    ("in_color", wgpu::VertexFormat::Float32x4),
];

/// Value read for an attribute the mesh does not supply (the generic attribute default).
const MISSING_ATTRIBUTE: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

/// Texture slots of the programs; each slot is a texture at binding 2k and a sampler at 2k+1.
const DEFAULT_TEXTURE_SLOTS: u32 = 8;
const EFFECT_TEXTURE_SLOTS: u32 = 5;

fn flag(value: bool) -> f32 {
    f32::from(u8::from(value))
}

fn game_key(game: GameId) -> &'static str {
    match game {
        GameId::Fo4 => "fo4",
        GameId::Fo76 => "fo76",
        GameId::SkyrimSe => "skyrimse",
        GameId::Fo3 => "fo3",
        GameId::Fnv => "fnv",
        GameId::Oblivion => "oblivion",
        GameId::Starfield => "starfield",
    }
}

/// Mirror of the `Params` block in `shaders/materials/effect_emissive.glsl` (member order is the layout).
#[derive(ShaderType)]
pub(crate) struct EffectParams {
    u_mvp: M4,
    u_model: M4,
    uv_scale_offset: V4,
    glow_color: V4,
    falloff_params: V4,
    light_dir0: V3,
    light_col0: V3,
    ambient_col: V3,
    camera_pos: V3,
    alpha_flags: i32,
    has_source_texture: f32,
    has_greyscale_map: f32,
    has_normal_map: f32,
    has_cube_map: f32,
    has_env_mask: f32,
    glow_mult: f32,
    falloff_depth: f32,
    use_falloff: f32,
    has_rgb_falloff: f32,
    greyscale_color: f32,
    greyscale_alpha: f32,
    lighting_influence: f32,
    env_reflection: f32,
    double_sided: f32,
    alpha_threshold: f32,
    toggle_diffuse: f32,
    toggle_normal: f32,
    toggle_spec: f32,
    toggle_lighting: f32,
    toggle_vertex_color: f32,
    toggle_env_map: f32,
    ambient_sky: V3,
    ambient_ground: V3,
    exposure: f32,
    srgb_decoded_mask: i32,
}

/// Per-frame values both programs read: uniforms, camera and shadow state.
pub(crate) struct Globals<'a> {
    pub(crate) view: Mat4,
    pub(crate) view_proj: Mat4,
    pub(crate) camera_pos: Vec3,
    pub(crate) toggles: RenderToggles,
    /// The default program's family: Gamebryo keeps the legacy environment-map rule.
    pub(crate) family: ShaderFamily,
    pub(crate) unlit: bool,
    pub(crate) light: LightUniforms,
    pub(crate) shadow: &'a ShadowInputs,
}

impl Globals<'_> {
    fn toggle_lighting(&self) -> f32 {
        if self.unlit { 0.0 } else { flag(self.toggles.lighting) }
    }
}

pub(crate) fn fo4_params(g: &Globals, model: Mat4, mat: &Material) -> Fo4Params {
    let spec = mat.texture("specular");
    let own_env = mat.texture("cubemap").is_some() && mat.has_env_map;
    let (has_env, env_scale) = if g.family != ShaderFamily::Gamebryo {
        // The game reflects only materials with environment mapping on; a missing cube falls back to the studio one.
        (own_env || mat.lit.env_mapping, mat.env_map_scale)
    } else if own_env || spec.is_none() {
        (own_env, mat.env_map_scale)
    } else {
        // The rule ob_default.frag still relies on: the default cubemap auto-enables for specular materials.
        (true, 1.0)
    };
    let l = &g.light;
    let lit = &mat.lit;
    Fo4Params {
        u_mvp: (g.view_proj * model).into(),
        u_model: model.into(),
        u_view: g.view.into(),
        uv_scale_offset: V4(mat.uv_scale_offset),
        light_space_matrix: g.shadow.light_space.into(),
        spec_color: V3(mat.spec_color),
        glow_color: V3(mat.glow_color),
        light_dir0: l.light_dir0.into(),
        light_col0: l.light_col0.into(),
        light_dir1: l.light_dir1.into(),
        light_col1: l.light_col1.into(),
        ambient_col: l.ambient_col.into(),
        light_dir2: l.light_dir2.into(),
        light_col2: l.light_col2.into(),
        camera_pos: g.camera_pos.into(),
        point_light_pos: l.point_light_pos.map(V3::from),
        point_light_col: l.point_light_col.map(V3::from),
        point_light_radius: l.point_light_radius.map(|value| Std140F32 { value }),
        point_light_const_atten: l.point_light_const_atten.map(|value| Std140F32 { value }),
        point_light_linear_atten: l.point_light_linear_atten.map(|value| Std140F32 { value }),
        point_light_quad_atten: l.point_light_quad_atten.map(|value| Std140F32 { value }),
        num_point_lights: l.num_point_lights,
        alpha_flags: mat.alpha_flags as i32,
        has_specular_map: flag(spec.is_some()),
        has_normal_map: flag(mat.texture("normal").is_some()),
        has_env_map: flag(has_env),
        has_env_mask: flag(mat.texture("envmask").is_some() && mat.has_env_mask),
        has_emit: flag(mat.has_emit),
        has_glow_map: flag(mat.texture("glow").is_some() && mat.has_glow_map),
        greyscale_color: flag(mat.has_palette),
        palette_scale: mat.palette_scale,
        env_map_scale: env_scale,
        normal_scale: 1.0,
        toggle_diffuse: flag(g.toggles.diffuse),
        toggle_normal: flag(g.toggles.normal),
        toggle_spec: flag(g.toggles.specular),
        toggle_lighting: g.toggle_lighting(),
        toggle_vertex_color: flag(g.toggles.vertex_colors),
        toggle_env_map: flag(g.toggles.env_map),
        spec_strength: mat.spec_strength,
        spec_glossiness: mat.glossiness,
        fresnel_power: mat.fresnel_power,
        glow_mult: mat.glow_mult,
        mirror_light_enabled: l.mirror_light_enabled,
        alpha_threshold: mat.alpha_threshold,
        shadow_enabled: flag(g.toggles.shadows && g.shadow.map.is_some()),
        mrt_enabled: flag(g.toggles.ssao),
        u_mesh_alpha: g.toggles.mesh_alpha,
        studio_fill_col: l.studio_fill_col.into(),
        ambient_sky: l.ambient_sky.into(),
        ambient_ground: l.ambient_ground.into(),
        tint_color: V4(lit.tint),
        inner_layer: V4(lit.inner_layer),
        exposure: g.toggles.shading.exposure,
        shading_model: lit.model as i32,
        light_flags: lit.light_flags(own_env || mat.lit.env_mapping, mat.double_sided),
        backlight_power: lit.backlight_power,
        rim_power: lit.rim_power,
        soft_lighting: lit.soft_lighting,
        wrap_rolloff: lit.subsurface_rolloff,
        material_alpha: lit.material_alpha,
        spec_enabled: flag(lit.specular_enabled),
        inner_layer_env: lit.inner_layer_env,
        srgb_decoded_mask: mat.srgb_decoded_mask(),
    }
}

pub(crate) fn effect_params(g: &Globals, model: Mat4, mat: &Material) -> EffectParams {
    let l = &g.light;
    EffectParams {
        u_mvp: (g.view_proj * model).into(),
        u_model: model.into(),
        uv_scale_offset: V4(mat.uv_scale_offset),
        glow_color: V4(mat.emissive_color),
        falloff_params: V4(mat.falloff_params),
        light_dir0: l.light_dir0.into(),
        light_col0: l.light_col0.into(),
        ambient_col: l.ambient_col.into(),
        camera_pos: g.camera_pos.into(),
        alpha_flags: mat.alpha_flags as i32,
        has_source_texture: flag(mat.texture("diffuse").is_some() && mat.has_source_texture),
        has_greyscale_map: flag(mat.texture("greyscale").is_some()),
        has_normal_map: flag(mat.texture("normal").is_some()),
        has_cube_map: flag(mat.texture("cubemap").is_some() && mat.has_env_map),
        has_env_mask: flag(mat.texture("envmask").is_some() || mat.texture("specular").is_some()),
        glow_mult: mat.emissive_mult,
        falloff_depth: mat.falloff_depth,
        use_falloff: flag(mat.use_falloff),
        has_rgb_falloff: flag(mat.has_rgb_falloff),
        greyscale_color: flag(mat.has_palette),
        greyscale_alpha: flag(mat.greyscale_alpha),
        lighting_influence: mat.lighting_influence,
        env_reflection: mat.env_reflection,
        double_sided: flag(mat.double_sided || g.toggles.double_sided),
        alpha_threshold: mat.alpha_threshold,
        toggle_diffuse: flag(g.toggles.diffuse),
        toggle_normal: flag(g.toggles.normal),
        toggle_spec: flag(g.toggles.specular),
        toggle_lighting: g.toggle_lighting(),
        toggle_vertex_color: flag(g.toggles.vertex_colors),
        toggle_env_map: flag(g.toggles.env_map),
        ambient_sky: l.ambient_sky.into(),
        ambient_ground: l.ambient_ground.into(),
        exposure: g.toggles.shading.exposure,
        srgb_decoded_mask: mat.srgb_decoded_mask(),
    }
}

/// NiAlphaProperty blend factor (low nibble) to the wgpu factor.
pub(crate) fn blend_factor(code: u32) -> wgpu::BlendFactor {
    use wgpu::BlendFactor as F;
    match code & 0xF {
        1 => F::Zero,
        2 => F::Src,
        3 => F::OneMinusSrc,
        4 => F::Dst,
        5 => F::OneMinusDst,
        6 => F::SrcAlpha,
        7 => F::OneMinusSrcAlpha,
        8 => F::DstAlpha,
        9 => F::OneMinusDstAlpha,
        _ => F::One,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct BlendKey {
    pub(crate) src: wgpu::BlendFactor,
    pub(crate) dst: wgpu::BlendFactor,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Program {
    Default,
    Effect,
    Starfield,
}

/// Fixed-function state plus vertex layout: the pipeline cache key.
#[derive(Clone, PartialEq, Eq, Hash)]
struct PipelineKey {
    program: Program,
    /// Default-program family; always `Fo4` for the effect and Starfield programs.
    family: ShaderFamily,
    blend: Option<BlendKey>,
    cull_back: bool,
    depth_less_equal: bool,
    /// Polygon offset factor and units (`-2 - render_layer`), or none.
    depth_bias: Option<i32>,
    stride: u64,
    /// (shader location, offset, format) of the attributes the mesh supplies.
    attrs: Vec<(u32, u64, wgpu::VertexFormat)>,
}

pub(crate) fn mesh_attrs(mesh: &Mesh) -> Vec<(u32, u64, wgpu::VertexFormat)> {
    mesh.layout
        .attrs
        .iter()
        .filter_map(|a| {
            let location = VERTEX_INPUTS.iter().position(|(name, _)| *name == a.name)?;
            Some((location as u32, a.offset, a.format))
        })
        .collect()
}

struct Samplers {
    trilinear: wgpu::Sampler,
    linear: wgpu::Sampler,
    nearest: wgpu::Sampler,
}

impl Samplers {
    fn new(device: &wgpu::Device) -> Self {
        let make = |filter: wgpu::FilterMode, anisotropy: u16| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                address_mode_u: wgpu::AddressMode::Repeat,
                address_mode_v: wgpu::AddressMode::Repeat,
                address_mode_w: wgpu::AddressMode::Repeat,
                mag_filter: filter,
                min_filter: filter,
                mipmap_filter: if anisotropy > 1 { wgpu::MipmapFilterMode::Linear } else { wgpu::MipmapFilterMode::Nearest },
                anisotropy_clamp: anisotropy,
                ..Default::default()
            })
        };
        Self {
            trilinear: make(wgpu::FilterMode::Linear, 4),
            linear: make(wgpu::FilterMode::Linear, 1),
            nearest: make(wgpu::FilterMode::Nearest, 1),
        }
    }
}

pub(crate) struct Fo4Resources {
    pub(crate) params_layout: wgpu::BindGroupLayout,
    pub(crate) default_textures_layout: wgpu::BindGroupLayout,
    pub(crate) effect_textures_layout: wgpu::BindGroupLayout,
    pub(crate) default_pipeline_layout: wgpu::PipelineLayout,
    pub(crate) effect_pipeline_layout: wgpu::PipelineLayout,
    pub(crate) default_vert: wgpu::ShaderModule,
    pub(crate) default_frag: wgpu::ShaderModule,
    pub(crate) effect_vert: wgpu::ShaderModule,
    pub(crate) effect_frag: wgpu::ShaderModule,
    pipelines: HashMap<PipelineKey, wgpu::RenderPipeline>,
    /// Built on the first Starfield mesh.
    sf: Option<SfProgram>,
    samplers: Samplers,
    default_diffuse: Arc<Texture2d>,
    default_normal: Arc<Texture2d>,
    default_spec: Arc<Texture2d>,
    default_env: Arc<Texture2d>,
    env_is_real: bool,
    env_attempted_for: Option<GameId>,
    pub(crate) shadow_placeholder: Arc<Texture2d>,
    pub(crate) missing_attributes: wgpu::Buffer,
    /// The game set by `ensure_game_backend`; picks the default-program family.
    game: GameId,
    families: FamilyShaders,
    /// Per-pass (opaque, transparent) draw slots, reused by position from frame to frame.
    draw_slots: [Vec<DrawSlot>; 2],
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SlotKind {
    Starfield,
    Effect,
    Default,
    Fo76,
}

/// What one draw binds this frame; `textures` is only called when the bound views changed.
struct SlotInput<'a> {
    kind: SlotKind,
    params: Vec<u8>,
    fo76_params: Option<Vec<u8>>,
    params_layout: &'a wgpu::BindGroupLayout,
    views: Vec<wgpu::TextureView>,
    textures: Box<dyn FnOnce() -> wgpu::BindGroup + 'a>,
}

/// The uniform buffers and bind groups of the n-th draw of a pass. Draws share a pass, so each needs its own
/// buffer; keeping them across frames means a static scene only rewrites the bytes that changed.
struct DrawSlot {
    kind: SlotKind,
    params: wgpu::Buffer,
    params_bytes: Vec<u8>,
    fo76_params: Option<(wgpu::Buffer, Vec<u8>)>,
    params_group: wgpu::BindGroup,
    views: Vec<wgpu::TextureView>,
    textures: wgpu::BindGroup,
}

impl DrawSlot {
    fn new(device: &wgpu::Device, input: SlotInput<'_>) -> Self {
        let params = uniform_buffer_from_bytes(device, &input.params);
        let fo76_params = input.fo76_params.map(|bytes| (uniform_buffer_from_bytes(device, &bytes), bytes));
        let mut entries = vec![wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() }];
        if let Some((buffer, _)) = &fo76_params {
            entries.push(wgpu::BindGroupEntry { binding: 1, resource: buffer.as_entire_binding() });
        }
        let params_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("fo4 params"),
            layout: input.params_layout,
            entries: &entries,
        });
        Self {
            kind: input.kind,
            params,
            params_bytes: input.params,
            fo76_params,
            params_group,
            views: input.views,
            textures: (input.textures)(),
        }
    }

    /// Same kind as last frame: same layouts and buffer sizes, so only changed bytes and views are redone.
    fn update(&mut self, queue: &wgpu::Queue, input: SlotInput<'_>) {
        if self.params_bytes != input.params {
            queue.write_buffer(&self.params, 0, &input.params);
            self.params_bytes = input.params;
        }
        if let (Some((buffer, bytes)), Some(new)) = (&mut self.fo76_params, input.fo76_params)
            && *bytes != new
        {
            queue.write_buffer(buffer, 0, &new);
            *bytes = new;
        }
        if self.views != input.views {
            self.textures = (input.textures)();
            self.views = input.views;
        }
    }
}

pub(crate) fn bind_group_layout(device: &wgpu::Device, label: &str, slots: u32) -> wgpu::BindGroupLayout {
    bind_group_layout_with_cubes(device, label, slots, 0)
}

/// `slots` 2D texture+sampler pairs, then `cubes` cube texture+sampler pairs.
pub(crate) fn bind_group_layout_with_cubes(device: &wgpu::Device, label: &str, slots: u32, cubes: u32) -> wgpu::BindGroupLayout {
    let mut entries = Vec::new();
    for slot in 0..slots + cubes {
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: 2 * slot,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: if slot < slots { wgpu::TextureViewDimension::D2 } else { wgpu::TextureViewDimension::Cube },
                multisampled: false,
            },
            count: None,
        });
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: 2 * slot + 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        });
    }
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some(label), entries: &entries })
}

/// Includes resolved, `defines` injected into the fragment shader only.
fn compose(
    files: &HashMap<String, String>,
    vert: &str,
    frag: &str,
    defines: &BTreeMap<String, Option<String>>,
) -> Result<(String, String)> {
    Ok((resolve_includes(&files[vert], files)?, inject_defines(&resolve_includes(&files[frag], files)?, defines)))
}

impl Fo4Resources {
    pub fn new(gpu: &Gpu) -> Result<Self> {
        let device = &gpu.device;
        // Shaders are LF; a CRLF checkout would leave `\r` on every line `inject_defines` splits.
        let files: HashMap<String, String> =
            SHADER_FILES.iter().map(|(name, text)| ((*name).to_owned(), text.replace("\r\n", "\n"))).collect();
        let palette = BTreeMap::from([("HAS_PALETTE".to_owned(), None)]);
        let (default_vert, default_frag) =
            compose(&files, "compose/shared_default.vert", "compose/fo4_default.frag", &palette)?;
        let (effect_vert, effect_frag) =
            compose(&files, "compose/shared_effect.vert", "compose/shared_effect.frag", &BTreeMap::new())?;

        let params_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fo4 params"),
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
        let default_textures_layout = bind_group_layout(device, "fo4 default textures", DEFAULT_TEXTURE_SLOTS);
        let effect_textures_layout = bind_group_layout(device, "fo4 effect textures", EFFECT_TEXTURE_SLOTS);
        let pipeline_layout = |label, textures: &wgpu::BindGroupLayout| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: &[Some(&params_layout), Some(textures)],
                immediate_size: 0,
            })
        };
        let default_pipeline_layout = pipeline_layout("fo4 default", &default_textures_layout);
        let effect_pipeline_layout = pipeline_layout("fo4 effect", &effect_textures_layout);

        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let (vertex, fragment) = (wgpu::naga::ShaderStage::Vertex, wgpu::naga::ShaderStage::Fragment);
        let default_vert = glsl_module(device, "shared_default.vert", &default_vert, vertex);
        let default_frag = glsl_module(device, "fo4_default.frag", &default_frag, fragment);
        let effect_vert = glsl_module(device, "shared_effect.vert", &effect_vert, vertex);
        let effect_frag = glsl_module(device, "shared_effect.frag", &effect_frag, fragment);
        if let Some(err) = pollster::block_on(scope.pop()) {
            return Err(RenderError::Asset(format!("fo4 shaders failed validation: {err}")));
        }

        let mut textures = TextureCache::default();
        Ok(Self {
            params_layout,
            default_textures_layout,
            effect_textures_layout,
            default_pipeline_layout,
            effect_pipeline_layout,
            default_vert,
            default_frag,
            effect_vert,
            effect_frag,
            pipelines: HashMap::new(),
            sf: None,
            samplers: Samplers::new(device),
            default_diffuse: textures.default_diffuse(gpu),
            default_normal: textures.default_normal(gpu),
            default_spec: textures.default_spec(gpu),
            default_env: ibl::create_default_env(gpu, &[], game_key(GameId::Fo4)).0,
            env_is_real: false,
            env_attempted_for: None,
            shadow_placeholder: upload_decoded(gpu, &DecodedTexture { width: 1, height: 1, rgba: vec![255; 4] }, false),
            missing_attributes: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("fo4 missing attributes"),
                contents: bytemuck::cast_slice(&MISSING_ATTRIBUTE),
                usage: wgpu::BufferUsages::VERTEX,
            }),
            game: GameId::Fo4,
            families: FamilyShaders::new(files),
            draw_slots: [Vec::new(), Vec::new()],
        })
    }

    fn pipeline(&mut self, device: &wgpu::Device, key: &PipelineKey) -> Result<wgpu::RenderPipeline> {
        if let Some(pipeline) = self.pipelines.get(key) {
            return Ok(pipeline.clone());
        }
        let mesh_attributes: Vec<wgpu::VertexAttribute> = key
            .attrs
            .iter()
            .map(|&(shader_location, offset, format)| wgpu::VertexAttribute { format, offset, shader_location })
            .collect();
        let missing_attributes: Vec<wgpu::VertexAttribute> = VERTEX_INPUTS
            .iter()
            .enumerate()
            .filter(|(location, _)| !key.attrs.iter().any(|a| a.0 == *location as u32))
            .map(|(location, (_, format))| wgpu::VertexAttribute {
                format: *format,
                offset: 0,
                shader_location: location as u32,
            })
            .collect();
        // The missing attributes come from a one-element instance buffer, so every vertex reads the same value.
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
        let family_frag = match key.family {
            ShaderFamily::Fo4 => None,
            family => Some(self.families.fragment(device, family)?),
        };
        let fo76_layout = (key.family == ShaderFamily::Fo76).then(|| self.families.fo76_layouts(device).pipeline.clone());
        let (vert, frag, layout) = match (key.program, &self.sf) {
            (Program::Starfield, Some(sf)) => (&sf.vert, &sf.frag, &sf.pipeline_layout),
            (Program::Starfield, None) => return Err(RenderError::Asset("starfield program is not built".into())),
            (Program::Effect, _) => (&self.effect_vert, &self.effect_frag, &self.effect_pipeline_layout),
            (Program::Default, _) => (
                &self.default_vert,
                family_frag.as_ref().unwrap_or(&self.default_frag),
                fo76_layout.as_ref().unwrap_or(&self.default_pipeline_layout),
            ),
        };
        let blend = key.blend.map(|b| {
            let component = wgpu::BlendComponent { src_factor: b.src, dst_factor: b.dst, operation: wgpu::BlendOperation::Add };
            // The game's back buffer alpha is never shown; ours is (PNG, egui), so coverage accumulates "over" and
            // an opaque target stays opaque. Blending alpha with the colour factors left halos at hair edges.
            let alpha = wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            };
            wgpu::BlendState { color: component, alpha }
        });
        let target = |format| Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL });
        // The Starfield program has one output, so the normal attachment is left alone.
        let normal_target = if key.program == Program::Starfield {
            Some(wgpu::ColorTargetState { format: NORMAL_FORMAT, blend: None, write_mask: wgpu::ColorWrites::empty() })
        } else {
            target(NORMAL_FORMAT)
        };
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(match key.program {
                Program::Starfield => "starfield",
                Program::Effect => "fo4 effect",
                Program::Default => "fo4 default",
            }),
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
                targets: &[target(COLOR_FORMAT), normal_target],
            }),
            primitive: wgpu::PrimitiveState { cull_mode: key.cull_back.then_some(wgpu::Face::Back), ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(if key.depth_less_equal {
                    wgpu::CompareFunction::LessEqual
                } else {
                    wgpu::CompareFunction::Less
                }),
                stencil: Default::default(),
                bias: key.depth_bias.map_or_else(Default::default, |bias| wgpu::DepthBiasState {
                    constant: bias,
                    slope_scale: bias as f32,
                    clamp: 0.0,
                }),
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        if let Some(err) = pollster::block_on(scope.pop()) {
            return Err(RenderError::Asset(format!("fo4 pipeline failed validation: {err}")));
        }
        self.pipelines.insert(key.clone(), pipeline.clone());
        Ok(pipeline)
    }

    fn sampler_for(&self, texture: &Arc<Texture2d>) -> &wgpu::Sampler {
        if Arc::ptr_eq(texture, &self.default_diffuse) {
            &self.samplers.nearest
        } else if texture.texture.mip_level_count() > 1 {
            &self.samplers.trilinear
        } else {
            &self.samplers.linear
        }
    }

    pub(crate) fn textures_group(
        &self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        slots: &[Arc<Texture2d>],
        shadow: Option<&wgpu::TextureView>,
        extra: &[(&wgpu::TextureView, &wgpu::Sampler)],
    ) -> wgpu::BindGroup {
        let mut entries = Vec::new();
        for (slot, texture) in slots.iter().enumerate() {
            entries.push(wgpu::BindGroupEntry {
                binding: 2 * slot as u32,
                resource: wgpu::BindingResource::TextureView(&texture.view),
            });
            entries.push(wgpu::BindGroupEntry {
                binding: 2 * slot as u32 + 1,
                resource: wgpu::BindingResource::Sampler(self.sampler_for(texture)),
            });
        }
        let mut next_slot = slots.len() as u32;
        if let Some(shadow) = shadow {
            entries.push(wgpu::BindGroupEntry {
                binding: 2 * next_slot,
                resource: wgpu::BindingResource::TextureView(shadow),
            });
            entries.push(wgpu::BindGroupEntry {
                binding: 2 * next_slot + 1,
                resource: wgpu::BindingResource::Sampler(&self.samplers.linear),
            });
            next_slot += 1;
        }
        for (view, sampler) in extra {
            entries.push(wgpu::BindGroupEntry { binding: 2 * next_slot, resource: wgpu::BindingResource::TextureView(view) });
            entries.push(wgpu::BindGroupEntry { binding: 2 * next_slot + 1, resource: wgpu::BindingResource::Sampler(sampler) });
            next_slot += 1;
        }
        device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("fo4 textures"), layout, entries: &entries })
    }

    /// Default-program textures in slot order: diffuse, spec, normal, env, env mask, greyscale, glow (the shadow
    /// map follows). A palette material without a greyscale texture looks its palette up in the diffuse; the
    /// other slots are only read when present.
    pub(crate) fn default_slots(&self, mat: &Material) -> Vec<Arc<Texture2d>> {
        let pick = |slot: &str, fallback: &Arc<Texture2d>| mat.texture(slot).unwrap_or(fallback).clone();
        let diffuse = pick("diffuse", &self.default_diffuse);
        vec![
            diffuse.clone(),
            pick("specular", &self.default_spec),
            pick("normal", &self.default_normal),
            pick("cubemap", &self.default_env),
            pick("envmask", &self.default_spec),
            // Skyrim multilayer parallax has no palette and binds its inner layer here.
            mat.texture("greyscale").or_else(|| mat.texture("inner_layer")).unwrap_or(&diffuse).clone(),
            pick("glow", &self.default_spec),
        ]
    }

    /// Effect-program textures in slot order: base, greyscale, normal, cube (latlong), specular.
    pub(crate) fn effect_slots(&self, mat: &Material) -> Vec<Arc<Texture2d>> {
        let pick = |slot: &str, fallback: &Arc<Texture2d>| mat.texture(slot).unwrap_or(fallback).clone();
        let specular = mat.texture("envmask").or_else(|| mat.texture("specular")).unwrap_or(&self.default_spec).clone();
        vec![
            pick("diffuse", &self.default_diffuse),
            pick("greyscale", &self.default_spec),
            pick("normal", &self.default_normal),
            pick("cubemap", &self.default_env),
            specular,
        ]
    }
}

/// Uses the game's default cubemap when the texture dirs have it, else a procedural one. Tried once per game
/// until a real cubemap is found.
pub(crate) fn update_default_env(state: &mut FrameState, gpu: &Gpu, assets: &AssetContext) -> Result<()> {
    if state.fo4.is_none() {
        state.fo4 = Some(Fo4Resources::new(gpu)?);
    }
    let Some(res) = state.fo4.as_mut() else { return Ok(()) };
    if res.env_is_real || res.env_attempted_for == Some(assets.game) {
        return Ok(());
    }
    res.env_attempted_for = Some(assets.game);
    let (env, is_real) = ibl::create_default_env(gpu, &assets.texture_dirs, game_key(assets.game));
    res.default_env = env;
    res.env_is_real = is_real;
    Ok(())
}

/// `SceneRenderer::ensure_game_backend`: the game whose shader family the default program draws with.
pub(crate) fn set_game(state: &mut FrameState, gpu: &Gpu, game: GameId) -> Result<()> {
    if state.fo4.is_none() {
        state.fo4 = Some(Fo4Resources::new(gpu)?);
    }
    if let Some(res) = state.fo4.as_mut() {
        res.game = game;
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PassKind {
    Opaque,
    Transparent,
}

struct DrawContext<'a, 'p> {
    gpu: &'a Gpu,
    res: &'a mut Fo4Resources,
    globals: &'a Globals<'a>,
    /// The environment the Starfield program lights with (`None` when it could not be built).
    sf_env: Option<&'a GameEnv>,
    kind: PassKind,
    family: ShaderFamily,
    /// FO76's BRDF LUT and studio cubes.
    fo76_env: Option<&'a GameEnv>,
    pass: &'a mut wgpu::RenderPass<'p>,
    slots: &'a mut Vec<DrawSlot>,
    next_slot: usize,
    error: Option<RenderError>,
}

impl DrawContext<'_, '_> {
    fn node(&mut self, node: &SceneNode) {
        if !node.visible {
            return;
        }
        for mesh in &node.meshes {
            if self.error.is_none()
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
        let mat = &mesh.material;
        let effect = mat.is_effect_shader;
        // A metallic-roughness material built by the Starfield backend draws with the Starfield program.
        let sf = mat.sf.as_deref().filter(|_| !effect);
        let blended = mat.alpha_flags & 8 != 0;
        // Decals join the transparent pass even without a NiAlphaProperty blend bit.
        let transparent = blended || sf.is_some_and(starfield::SfExtras::decal);
        if transparent != (self.kind == PassKind::Transparent) {
            return Ok(());
        }
        let g = self.globals;
        let sf_env = match sf {
            Some(_) => match self.sf_env {
                Some(env) => Some(env),
                None => return Ok(()),
            },
            None => None,
        };
        if sf.is_some() && self.res.sf.is_none() {
            self.res.sf = Some(SfProgram::new(self.gpu, &self.res.params_layout)?);
        }

        // Blended meshes blend with LEQUAL and a depth bias, and still write depth. A global mesh alpha below 1
        // blends opaque default-program meshes.
        let alpha_over = BlendKey { src: wgpu::BlendFactor::SrcAlpha, dst: wgpu::BlendFactor::OneMinusSrcAlpha };
        let blend = if transparent {
            Some(if blended && (mat.blend_src != 0 || mat.blend_dst != 0) {
                BlendKey { src: blend_factor(mat.blend_src), dst: blend_factor(mat.blend_dst) }
            } else {
                alpha_over
            })
        } else if !effect && sf.is_none() && g.toggles.mesh_alpha < 1.0 {
            Some(alpha_over)
        } else {
            None
        };
        let render_layer = sf.map_or(0, starfield::SfExtras::render_layer);
        let program = if effect {
            Program::Effect
        } else if sf.is_some() {
            Program::Starfield
        } else {
            Program::Default
        };
        let family = if program == Program::Default { self.family } else { ShaderFamily::Fo4 };
        let key = PipelineKey {
            program,
            family,
            blend,
            cull_back: !mat.double_sided && !g.toggles.double_sided,
            depth_less_equal: transparent,
            depth_bias: (transparent || mat.lit.decal).then(|| (BLENDED_DEPTH_BIAS - render_layer) as i32),
            stride: mesh.layout.stride,
            attrs: mesh_attrs(mesh),
        };
        let device = &self.gpu.device;
        let pipeline = self.res.pipeline(device, &key)?;

        let res = &*self.res;
        let views_of = |slots: &[Arc<Texture2d>]| slots.iter().map(|t| t.view.clone()).collect::<Vec<_>>();
        let input = if let (Some(sf), Some(env)) = (sf, sf_env) {
            let program = res.sf.as_ref().expect("built above");
            let mut views: Vec<_> = sf.packed.views().cloned().collect();
            views.extend([&env.brdf_lut.view, &env.cubes.specular.view, &env.cubes.irradiance.view].map(Clone::clone));
            SlotInput {
                kind: SlotKind::Starfield,
                params: uniform_bytes(&starfield::params(model, g.view, g.view_proj, mat, sf, &g.light, g.toggles.shading.exposure)),
                fo76_params: None,
                params_layout: &res.params_layout,
                views,
                textures: Box::new(move || program.textures_group(device, mat, sf, env)),
            }
        } else if effect {
            let slots = res.effect_slots(mat);
            SlotInput {
                kind: SlotKind::Effect,
                params: uniform_bytes(&effect_params(g, model, mat)),
                fo76_params: None,
                params_layout: &res.params_layout,
                views: views_of(&slots),
                textures: Box::new(move || res.textures_group(device, &res.effect_textures_layout, &slots, None, &[])),
            }
        } else {
            let shadow = g.shadow.map.as_ref().unwrap_or(&res.shadow_placeholder.view);
            let params = uniform_bytes(&fo4_params(g, model, mat));
            let slots = res.default_slots(mat);
            let mut views = views_of(&slots);
            views.push(shadow.clone());
            match (family, res.families.fo76_built(), self.fo76_env) {
                (ShaderFamily::Fo76, Some(fo76), Some(env)) => {
                    let sampled = move |slot: &str| {
                        let texture = mat.texture(slot).unwrap_or(&res.default_spec);
                        (&texture.view, res.sampler_for(texture))
                    };
                    let extra = [
                        sampled("lighting"),
                        sampled("reflectivity"),
                        (&env.brdf_lut.view, &fo76.lut_sampler),
                        (&env.cubes.specular.view, &fo76.cube_sampler),
                        (&env.cubes.irradiance.view, &fo76.cube_sampler),
                    ];
                    views.extend(extra.iter().map(|(view, _)| (*view).clone()));
                    SlotInput {
                        kind: SlotKind::Fo76,
                        params,
                        fo76_params: Some(uniform_bytes(&families::fo76_params(mat))),
                        params_layout: &fo76.params,
                        views,
                        textures: Box::new(move || res.textures_group(device, &fo76.textures, &slots, Some(shadow), &extra)),
                    }
                }
                (ShaderFamily::Fo76, ..) => return Err(RenderError::Asset("FO76 draw without its BRDF LUT".into())),
                _ => SlotInput {
                    kind: SlotKind::Default,
                    params,
                    fo76_params: None,
                    params_layout: &res.params_layout,
                    views,
                    textures: Box::new(move || {
                        res.textures_group(device, &res.default_textures_layout, &slots, Some(shadow), &[])
                    }),
                },
            }
        };
        let index = self.next_slot;
        self.next_slot += 1;
        match self.slots.get_mut(index) {
            Some(slot) if slot.kind == input.kind => slot.update(&self.gpu.queue, input),
            Some(slot) => *slot = DrawSlot::new(device, input),
            None => self.slots.push(DrawSlot::new(device, input)),
        }
        let slot = &self.slots[index];

        self.pass.set_pipeline(&pipeline);
        self.pass.set_bind_group(0, &slot.params_group, &[]);
        self.pass.set_bind_group(1, &slot.textures, &[]);
        self.pass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
        self.pass.set_vertex_buffer(1, res.missing_attributes.slice(..));
        self.pass.set_index_buffer(mesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
        self.pass.draw_indexed(0..mesh.index_count, 0, 0..1);
        Ok(())
    }
}

/// One buffer per draw: draws share a pass, so a rewritten shared uniform would show only its last value.
pub(crate) fn uniform_buffer<T: ShaderType + WriteInto>(device: &wgpu::Device, value: &T) -> wgpu::Buffer {
    uniform_buffer_from_bytes(device, &uniform_bytes(value))
}

fn uniform_bytes<T: ShaderType + WriteInto>(value: &T) -> Vec<u8> {
    let mut bytes = UniformBuffer::new(Vec::<u8>::new());
    bytes.write(value).expect("uniform block encodes");
    bytes.into_inner()
}

fn uniform_buffer_from_bytes(device: &wgpu::Device, bytes: &[u8]) -> wgpu::Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("fo4 params"),
        contents: bytes,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
    })
}

fn uses_starfield(node: &SceneNode) -> bool {
    node.meshes.iter().any(|m| m.material.sf.is_some() && !m.material.is_effect_shader)
        || node.children.iter().any(uses_starfield)
}

/// The IBL inputs of the Starfield program: the game's own, built on first use.
fn ensure_starfield_env(ibl: &mut GameIbl, gpu: &Gpu, root: Option<&SceneNode>) {
    if root.is_some_and(uses_starfield)
        && let Err(err) = ibl.ensure(gpu, GameId::Starfield)
    {
        log::warn!("Starfield environment failed: {err}");
    }
}

fn draw_pass(renderer: &mut SceneRenderer, gpu: &Gpu, frame: &FrameInfo, kind: PassKind) -> Result<()> {
    let SceneRenderer { scene_root, toggles, mode, frame: state, .. } = renderer;
    let FrameState { targets, fo4, lighting, shadow, ibl, .. } = state;
    let Some(targets) = targets.as_ref() else { return Ok(()) };
    if fo4.is_none() {
        *fo4 = Some(Fo4Resources::new(gpu)?);
    }
    let Some(res) = fo4.as_mut() else { return Ok(()) };
    ensure_starfield_env(ibl, gpu, scene_root.as_ref());
    let family = families::shader_family(res.game);
    if family == ShaderFamily::Fo76 {
        ibl.ensure(gpu, GameId::Fo76)?;
    }
    let sf_env = ibl.starfield.as_ref();
    let fo76_env = ibl.fo76.as_ref();

    let globals = Globals {
        view: frame.view,
        view_proj: frame.proj * frame.view,
        camera_pos: frame.view.inverse().w_axis.truncate(),
        toggles: *toggles,
        family,
        unlit: *mode == RenderMode::Unlit,
        light: *lighting,
        shadow,
    };
    let textured = matches!(*mode, RenderMode::Textured | RenderMode::Unlit);
    let pass_slots = usize::from(kind == PassKind::Transparent);
    let mut slots = std::mem::take(&mut res.draw_slots[pass_slots]);
    let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("fo4 scene") });
    let error = {
        let mut pass = begin_scene_pass(&mut encoder, targets, kind == PassKind::Opaque);
        let mut ctx = DrawContext {
            gpu,
            res,
            globals: &globals,
            sf_env,
            kind,
            family,
            fo76_env,
            pass: &mut pass,
            slots: &mut slots,
            next_slot: 0,
            error: None,
        };
        if let (true, Some(root)) = (textured, scene_root.as_ref()) {
            ctx.node(root);
        }
        let used = ctx.next_slot;
        let error = ctx.error;
        slots.truncate(used);
        error
    };
    gpu.queue.submit([encoder.finish()]);
    res.draw_slots[pass_slots] = slots;
    error.map_or(Ok(()), Err)
}

pub(crate) fn draw_opaque(renderer: &mut SceneRenderer, gpu: &Gpu, frame: &FrameInfo) -> Result<()> {
    draw_pass(renderer, gpu, frame, PassKind::Opaque)
}

pub(crate) fn draw_transparent(renderer: &mut SceneRenderer, gpu: &Gpu, frame: &FrameInfo) -> Result<()> {
    draw_pass(renderer, gpu, frame, PassKind::Transparent)
}

#[cfg(test)]
mod tuning_tests {
    use super::*;
    use crate::toggles::ShadingTuning;

    fn globals(shadow: &ShadowInputs, family: ShaderFamily) -> Globals<'_> {
        Globals {
            view: Mat4::IDENTITY,
            view_proj: Mat4::IDENTITY,
            camera_pos: Vec3::ZERO,
            toggles: RenderToggles { shading: ShadingTuning { exposure: 2.5 }, ..RenderToggles::default() },
            family,
            unlit: false,
            light: LightUniforms::default(),
            shadow,
        }
    }

    #[test]
    fn env_map_follows_the_material_flag_except_on_gamebryo() {
        let shadow = ShadowInputs::default();
        let mut mat = Material::default();
        assert_eq!(fo4_params(&globals(&shadow, ShaderFamily::Fo4), Mat4::IDENTITY, &mat).has_env_map, 0.0);
        assert_eq!(fo4_params(&globals(&shadow, ShaderFamily::Gamebryo), Mat4::IDENTITY, &mat).has_env_map, 0.0);
        mat.lit.env_mapping = true;
        mat.env_map_scale = 3.0;
        let p = fo4_params(&globals(&shadow, ShaderFamily::SkyrimSe), Mat4::IDENTITY, &mat);
        assert_eq!((p.has_env_map, p.env_map_scale), (1.0, 3.0));
        assert_ne!(p.light_flags & crate::shading::light_flags::ENV_MAP, 0);
    }
}
