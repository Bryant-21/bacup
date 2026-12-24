//! Per-game shader families, built lazily per game.
//!
//! Skyrim SE, FO3/FNV (`fo3_default.frag`; the legacy "gamebryo" `ob_default.frag` stays for the legacy path) and
//! FO76 each have their own default fragment shader. Every family shares `shared_default.vert`, the FO4 `Params`
//! block and the FO4 effect program. Fragment modules are compiled on first use of the family. FO76 adds a
//! second uniform block and three texture slots.

use std::collections::HashMap;

use encase::ShaderType;
use wgpu::naga::ShaderStage;

use crate::backend::fo4::bind_group_layout_with_cubes;
use crate::error::{RenderError, Result};
use crate::material::Material;
use crate::shader::{V3, glsl_module, resolve_includes};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameId {
    Fo4,
    Fo76,
    SkyrimSe,
    Fo3,
    Fnv,
    /// Oblivion: NiTexturingProperty materials, drawn by the FO3 family (`material::oblivion`).
    Oblivion,
    Starfield,
}

impl GameId {
    /// From a toolkit game id (`fo4`, `fo76`, `skyrimse`, `fo3`, `fnv`, `oblivion`, `starfield`).
    pub fn from_name(name: &str) -> Option<GameId> {
        Some(match name {
            "fo4" => GameId::Fo4,
            "fo76" => GameId::Fo76,
            "skyrimse" => GameId::SkyrimSe,
            "fo3" => GameId::Fo3,
            "fnv" => GameId::Fnv,
            "oblivion" => GameId::Oblivion,
            "starfield" => GameId::Starfield,
            _ => return None,
        })
    }
}

/// The default-role fragment shader a game draws with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShaderFamily {
    Fo4,
    SkyrimSe,
    /// Legacy Oblivion-style shader; no game maps to it now.
    Gamebryo,
    Fo76,
    Fo3,
}

/// Starfield maps to the FO4 family; its materials pick the Starfield program separately.
pub fn shader_family(game: GameId) -> ShaderFamily {
    match game {
        GameId::Fo4 | GameId::Starfield => ShaderFamily::Fo4,
        GameId::SkyrimSe => ShaderFamily::SkyrimSe,
        GameId::Fo3 | GameId::Fnv | GameId::Oblivion => ShaderFamily::Fo3,
        GameId::Fo76 => ShaderFamily::Fo76,
    }
}

fn fragment_path(family: ShaderFamily) -> &'static str {
    match family {
        ShaderFamily::Fo4 => "compose/fo4_default.frag",
        ShaderFamily::SkyrimSe => "compose/skyrimse_default.frag",
        ShaderFamily::Gamebryo => "compose/ob_default.frag",
        ShaderFamily::Fo76 => "compose/fo76_default.frag",
        ShaderFamily::Fo3 => "compose/fo3_default.frag",
    }
}

/// 2D texture slots of the FO76 program: the FO4 default's seven, the shadow map, then lighting (_l),
/// reflectivity (_r) and the BRDF LUT. Two cube slots follow: the studio's prefiltered radiance and irradiance.
pub(crate) const FO76_TEXTURE_SLOTS: u32 = 11;
pub(crate) const FO76_CUBE_SLOTS: u32 = 2;

/// Mirror of the `Fo76Params` block (set 0, binding 1) in `shaders/compose/fo76_default.frag`.
#[derive(ShaderType)]
pub(crate) struct Fo76Params {
    subsurface_color: V3,
    subsurface_scale: f32,
    subsurface_enabled: f32,
    has_lighting_map: f32,
    has_lighting_emissive: f32,
    has_reflectivity_map: f32,
    translucency_turbulence: f32,
    translucency_mix_albedo: f32,
    translucency_thick_object: f32,
    emit_exposure_param: f32,
    emit_exposure_min: f32,
    emit_exposure_max: f32,
    emit_from_albedo: f32,
}

pub(crate) fn fo76_params(mat: &Material) -> Fo76Params {
    let flag = |value: bool| f32::from(u8::from(value));
    Fo76Params {
        subsurface_color: V3(mat.subsurface_color),
        subsurface_scale: mat.subsurface_scale,
        subsurface_enabled: flag(mat.subsurface_enabled),
        has_lighting_map: flag(mat.texture("lighting").is_some()),
        has_lighting_emissive: flag(mat.lighting_has_emissive_alpha),
        has_reflectivity_map: flag(mat.texture("reflectivity").is_some()),
        translucency_turbulence: mat.subsurface_turbulence,
        translucency_mix_albedo: flag(mat.subsurface_mix_albedo),
        translucency_thick_object: flag(mat.subsurface_thick_object),
        emit_exposure_param: mat.emit_exposure[0],
        emit_exposure_min: mat.emit_exposure[1],
        emit_exposure_max: mat.emit_exposure[2],
        emit_from_albedo: flag(mat.emit_from_albedo),
    }
}

/// Bind group layouts of the FO76 program, the sampler of its BRDF LUT (linear, clamped) and
/// the trilinear sampler of the studio cubes.
pub(crate) struct Fo76Layouts {
    pub params: wgpu::BindGroupLayout,
    pub textures: wgpu::BindGroupLayout,
    pub pipeline: wgpu::PipelineLayout,
    pub lut_sampler: wgpu::Sampler,
    pub cube_sampler: wgpu::Sampler,
}

impl Fo76Layouts {
    fn new(device: &wgpu::Device) -> Self {
        let uniform = |binding, visibility| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let params = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fo76 params"),
            entries: &[uniform(0, wgpu::ShaderStages::VERTEX_FRAGMENT), uniform(1, wgpu::ShaderStages::FRAGMENT)],
        });
        let textures = bind_group_layout_with_cubes(device, "fo76 textures", FO76_TEXTURE_SLOTS, FO76_CUBE_SLOTS);
        let pipeline = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("fo76"),
            bind_group_layouts: &[Some(&params), Some(&textures)],
            immediate_size: 0,
        });
        let lut_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let cube_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        Self { params, textures, pipeline, lut_sampler, cube_sampler }
    }
}

pub(crate) struct FamilyShaders {
    files: HashMap<String, String>,
    fragments: HashMap<ShaderFamily, wgpu::ShaderModule>,
    fo76: Option<Fo76Layouts>,
}

impl FamilyShaders {
    /// `files` is the include/compose tree (path to LF text) the family shaders resolve against.
    pub fn new(files: HashMap<String, String>) -> Self {
        Self { files, fragments: HashMap::new(), fo76: None }
    }

    pub fn fragment(&mut self, device: &wgpu::Device, family: ShaderFamily) -> Result<wgpu::ShaderModule> {
        if let Some(module) = self.fragments.get(&family) {
            return Ok(module.clone());
        }
        let path = fragment_path(family);
        let source = self.files.get(path).ok_or_else(|| RenderError::Asset(format!("shader missing: {path}")))?;
        let source = resolve_includes(source, &self.files)?;
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = glsl_module(device, path, &source, ShaderStage::Fragment);
        if let Some(err) = pollster::block_on(scope.pop()) {
            return Err(RenderError::Asset(format!("{path} failed validation: {err}")));
        }
        self.fragments.insert(family, module.clone());
        Ok(module)
    }

    pub fn fo76_layouts(&mut self, device: &wgpu::Device) -> &Fo76Layouts {
        self.fo76.get_or_insert_with(|| Fo76Layouts::new(device))
    }

    /// The FO76 layouts, once a pipeline has built them.
    pub fn fo76_built(&self) -> Option<&Fo76Layouts> {
        self.fo76.as_ref()
    }
}
