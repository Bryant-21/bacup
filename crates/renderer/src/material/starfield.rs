//! Starfield layered materials on the FO4 backend's path (a Starfield NIF drawn by the shared scene renderer
//! rather than SFScene). SFScene's resolver (`backend::sf_scene::material`) reads the `.mat`, SFScene's packer
//! packs its maps, and SFScene's fragment shader (`sf_scene/sf_scene.frag`) draws it behind this backend's vertex
//! layout (`compose/starfield_default.vert`), so both paths shade a material the same way. The packing keeps
//! four layers inside a wgpu stage's 16 sampled textures.

use std::sync::Arc;

use glam::Mat4;
use nif_core::model::{NifBlock, NifFile};
use nif_core::operations::access::string_field;

use super::fo4::{Env, extract_alpha_flags, get_texture_paths, ref_id};
use super::{MODEL_METALLIC_ROUGHNESS, Material};
use crate::backend::GameEnv;
use crate::backend::sf::SfLighting;
use crate::backend::sf_scene::material::{AlphaMode, LayerDef, MatDef, MatResolver, TexKind};
use crate::backend::sf_scene::render::{self, FrameGlobals, PackCache, PackedTextures, SfSceneParams, SharedViews};
use crate::error::{RenderError, Result};
use crate::gpu::Gpu;
use crate::lighting::LightUniforms;
use crate::shader::glsl_module;
use crate::texture::{DecodedTexture, ResolvedTexture, Texture2d, upload_decoded};
use crate::toggles::RenderToggles;

/// The resolved `.mat` and its packed textures, hung on a `Material` built for a Starfield shape.
#[derive(Debug, Clone)]
pub struct SfExtras {
    pub mat: MatDef,
    pub packed: PackedTextures,
}

impl SfExtras {
    pub fn decal(&self) -> bool {
        self.mat.is_decal
    }

    pub fn render_layer(&self) -> i64 {
        self.mat.render_layer
    }
}

/// A shape without a `.mat`: one layer from the NIF's texture set.
fn basic_material(env: &mut Env, nif: &NifFile, shader: &NifBlock, name: String) -> MatDef {
    let paths = get_texture_paths(env, nif, shader);
    let mut layer = LayerDef::default();
    for (kind, key) in [
        (TexKind::Albedo, "diffuse"),
        (TexKind::Normal, "normal"),
        (TexKind::Roughness, "specular"),
        (TexKind::Metalness, "metallic"),
        (TexKind::Ao, "ao"),
    ] {
        layer.textures[kind as usize].path = paths.get(key).to_string();
    }
    MatDef { layers: vec![layer], ..MatDef::fallback(name) }
}

pub(super) fn build_material(gpu: &Gpu, env: &mut Env, nif: &NifFile, shape: &NifBlock) -> Material {
    let mut mat = Material { material_model: MODEL_METALLIC_ROUGHNESS.to_string(), ..Material::default() };
    let Some(shader) = usize::try_from(ref_id(shape.get_field("Shader Property"))).ok().and_then(|i| nif.get_block(i))
    else {
        return mat;
    };

    (mat.alpha_flags, mat.alpha_threshold, mat.blend_src, mat.blend_dst) = extract_alpha_flags(nif, shape);
    if shader.type_name.contains("BSEffectShaderProperty") {
        mat.is_effect_shader = true;
        if mat.alpha_flags == 0 && mat.blend_src == 0 && mat.blend_dst == 0 {
            mat.alpha_flags |= 8;
        }
    }

    let name = string_field(shader, "Name").trim_end_matches('\0').trim().to_string();
    let resolved = name.to_lowercase().ends_with(".mat").then(|| {
        MatResolver::new(std::path::Path::new("")).resolve_with(&name, &mut |key| {
            env.requested.push(key.to_string());
            match env.textures.resolve_texture_path(env.assets, key)? {
                ResolvedTexture::File(p) => source_vfs::read(p).ok(),
                ResolvedTexture::Bytes(b) => Some(b),
            }
        })
    });
    let def = resolved.flatten().unwrap_or_else(|| basic_material(env, nif, shader, name));

    if def.alpha_mode() == AlphaMode::Blend {
        mat.alpha_flags |= 8;
    }
    // Both faces draw, as in SFScene: the shader turns a back face's normal toward the viewer.
    mat.double_sided = true;
    // The effect program and the editor's texture views read the base layer's maps from the usual slots.
    let base = &def.layers[0];
    for (slot, kind) in [("diffuse", TexKind::Albedo), ("normal", TexKind::Normal)] {
        let path = &base.texture(kind).path;
        if !path.is_empty()
            && let Some(tex) = env.load(gpu, path)
        {
            mat.textures.insert(slot.into(), tex);
        }
    }
    if mat.is_effect_shader {
        mat.has_source_texture = mat.textures.contains_key("diffuse");
    }

    let packed = PackCache::new(gpu, |path: &str| {
        env.requested.push(path.to_string());
        let decoded = env.textures.get_decoded(env.assets, path)?;
        Some((decoded, env.textures.decodes_srgb_to_linear(env.assets, path)))
    })
    .pack_material(&def);
    mat.sf = Some(Box::new(SfExtras { mat: def, packed }));
    mat
}

/// The draw's uniform block (SFScene's) under the frame's studio rig at its exposure. This path has no
/// shadow map and no scroll clock: its materials draw at time 0.
pub(crate) fn params(
    model: Mat4,
    view: Mat4,
    view_proj: Mat4,
    _mat: &Material,
    sf: &SfExtras,
    rig: &LightUniforms,
    exposure: f32,
) -> SfSceneParams {
    let mut toggles = RenderToggles::default();
    toggles.shading.exposure = exposure;
    let globals = FrameGlobals {
        view,
        proj: view_proj * view.inverse(),
        light_space: Mat4::IDENTITY,
        lighting: SfLighting(*rig),
        toggles,
        has_cube: true,
        shadow: false,
        time: 0.0,
        straight_alpha: true,
    };
    render::mesh_params(&globals, model, &sf.mat)
}

pub(crate) struct SfProgram {
    pub vert: wgpu::ShaderModule,
    pub frag: wgpu::ShaderModule,
    pub pipeline_layout: wgpu::PipelineLayout,
    textures_layout: wgpu::BindGroupLayout,
    repeat: wgpu::Sampler,
    clamp: wgpu::Sampler,
    /// Bound where SFScene binds its shadow map (unused: shadows are off on this path).
    no_shadow: Arc<Texture2d>,
}

impl SfProgram {
    /// `params_layout` is the one-uniform-block set 0 layout shared with the FO4 programs.
    pub fn new(gpu: &Gpu, params_layout: &wgpu::BindGroupLayout) -> Result<Self> {
        let device = &gpu.device;
        let vert = render::compose("compose/starfield_default.vert")?;
        let frag = render::compose("sf_scene/sf_scene.frag")?;
        let textures_layout = render::textures_layout(device);
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("starfield"),
            bind_group_layouts: &[Some(params_layout), Some(&textures_layout)],
            immediate_size: 0,
        });

        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let (vertex, fragment) = (wgpu::naga::ShaderStage::Vertex, wgpu::naga::ShaderStage::Fragment);
        let vert = glsl_module(device, "starfield_default.vert", &vert, vertex);
        let frag = glsl_module(device, "sf_scene.frag", &frag, fragment);
        if let Some(err) = pollster::block_on(scope.pop()) {
            return Err(RenderError::Asset(format!("starfield shaders failed validation: {err}")));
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
        let no_shadow = upload_decoded(gpu, &DecodedTexture { width: 1, height: 1, rgba: vec![255; 4] }, false);
        Ok(Self { vert, frag, pipeline_layout, textures_layout, repeat, clamp, no_shadow })
    }

    /// Set 1: the material's packed textures, then the game's BRDF LUT and cubes.
    pub fn textures_group(&self, device: &wgpu::Device, _mat: &Material, sf: &SfExtras, env: &GameEnv) -> wgpu::BindGroup {
        let shared = SharedViews {
            lut: &env.brdf_lut.view,
            specular: &env.cubes.specular.view,
            irradiance: &env.cubes.irradiance.view,
            shadow: &self.no_shadow.view,
            repeat: &self.repeat,
            clamp: &self.clamp,
        };
        render::textures_group(device, &self.textures_layout, &sf.packed, &shared)
    }
}
