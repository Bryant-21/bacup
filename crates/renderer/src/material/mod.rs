mod fo3;
pub mod fo4;
mod oblivion;
pub mod readers;
pub mod starfield;

use std::collections::BTreeMap;
use std::sync::Arc;

pub use crate::shading::ShadingModel;
use crate::texture::Texture2d;

pub use fo4::{
    MaterialCache, TexturePaths, build_material, build_material_traced, collect_material_paths,
    collect_texture_paths,
};

pub type TextureSlots = BTreeMap<String, Arc<Texture2d>>;

pub const MODEL_SPEC_GLOSS: &str = "spec-gloss";
pub const MODEL_METALLIC_ROUGHNESS: &str = "metallic-roughness";

/// The per-shape model, flags, shader parameters and the
/// textures that loaded, keyed by semantic slot (diffuse, normal, specular, cubemap, glow,
/// greyscale, envmask, lighting, reflectivity). The `layer_*`/`blend_*` lists are the Starfield
/// multi-layer fields.
#[derive(Debug, Clone)]
pub struct Material {
    pub textures: TextureSlots,
    pub material_model: String,
    pub spec_color: [f32; 3],
    pub spec_strength: f32,
    pub glossiness: f32,
    pub fresnel_power: f32,
    pub uv_scale_offset: [f32; 4],
    pub alpha_flags: u32,
    pub alpha_threshold: f32,
    pub has_env_map: bool,
    pub has_env_mask: bool,
    pub env_map_scale: f32,
    pub has_palette: bool,
    pub palette_scale: f32,
    pub metallic: f32,
    pub roughness: f32,
    pub layer_count: u32,
    pub layer_albedos: Vec<Option<Arc<Texture2d>>>,
    pub layer_normals: Vec<Option<Arc<Texture2d>>>,
    pub layer_specs: Vec<Option<Arc<Texture2d>>>,
    pub layer_tints: Vec<[f32; 3]>,
    pub layer_opacities: Vec<f32>,
    pub blend_masks: Vec<Option<Arc<Texture2d>>>,
    pub blend_modes: Vec<String>,
    pub blend_vc_channels: Vec<Option<String>>,
    pub blend_height_thresholds: Vec<f32>,
    pub blend_height_factors: Vec<f32>,
    pub has_glow_map: bool,
    pub has_emit: bool,
    pub glow_color: [f32; 3],
    pub glow_mult: f32,
    pub lighting_has_emissive_alpha: bool,
    pub subsurface_enabled: bool,
    pub subsurface_color: [f32; 3],
    pub subsurface_scale: f32,
    pub subsurface_turbulence: f32,
    pub subsurface_mix_albedo: bool,
    pub subsurface_thick_object: bool,
    /// FO76 exposure-referred emission: [LumEmittance, or -(2^offset) when adaptive; adaptive min; adaptive max].
    /// A zero first entry keeps the authored emittance as it is.
    pub emit_exposure: [f32; 3],
    /// FO76 with EmitEnabled clear: the `_l` alpha mask emits the albedo.
    pub emit_from_albedo: bool,
    pub is_effect_shader: bool,
    pub emissive_color: [f32; 4],
    pub emissive_mult: f32,
    pub use_falloff: bool,
    pub has_rgb_falloff: bool,
    pub falloff_params: [f32; 4],
    pub falloff_depth: f32,
    pub lighting_influence: f32,
    pub greyscale_alpha: bool,
    pub has_source_texture: bool,
    pub env_reflection: f32,
    pub double_sided: bool,
    pub blend_src: u32,
    pub blend_dst: u32,
    /// Set by the Starfield material backend.
    pub sf: Option<Box<starfield::SfExtras>>,
    /// Lit-shader inputs of the game-accurate FO4 / Skyrim shading (`crate::shading`).
    pub lit: LitExtras,
}

/// BSLightingShader inputs the FO4 and Skyrim families read beyond the base fields, from the BGSM or the
/// NIF shader property. Numbers are the authored values; the flags say which terms run.
#[derive(Debug, Clone, PartialEq)]
pub struct LitExtras {
    pub model: ShadingModel,
    /// Environment mapping is on (BGSM flag, NIF Environment_Mapping / Eye_Environment_Mapping, env shader types).
    pub env_mapping: bool,
    pub back_lighting: bool,
    pub backlight_power: f32,
    pub rim_lighting: bool,
    pub rim_power: f32,
    /// Skyrim Soft_Lighting and its amount ("Lighting Effect 1").
    pub soft_lighting_on: bool,
    pub soft_lighting: f32,
    /// FO4 subsurface wrap (`SubsurfaceLighting` + `SubsurfaceLightingRolloff`).
    pub wrap: bool,
    pub subsurface_rolloff: f32,
    pub model_space_normals: bool,
    pub specular_enabled: bool,
    /// Skin or hair tint: authored (gamma) rgb and amount; amount 0 leaves the albedo alone.
    pub tint: [f32; 4],
    /// BGSM / NIF material alpha.
    pub material_alpha: f32,
    /// Skyrim glow shader type: the glow slot is an emissive map rather than a skin/rim/soft mask.
    pub glow_map_emissive: bool,
    /// Skyrim multilayer parallax: inner layer thickness, refraction scale, inner UV scale, and env strength.
    pub inner_layer: [f32; 4],
    pub inner_layer_env: f32,
    /// FO3/FNV parallax (height map bound in the inner-layer slot; `inner_layer` holds scale and max passes).
    pub parallax: bool,
    /// FO3/FNV Envmap_Light_Fade: reflections dim with the light reaching the surface.
    pub env_light_fade: bool,
    /// FO3/FNV: Vertex_Colors is off, so the colour stream does not tint the diffuse.
    pub ignore_vertex_colors: bool,
    /// FO4/Skyrim Tree_Anim: the vertex alpha is a wind weight and leaves the alpha test alone.
    pub tree_anim: bool,
    /// FO3/FNV WaterShaderProperty.
    pub water: bool,
    /// FO3/FNV decal shapes (Decal / Dynamic_Decal / Alpha_Decal): drawn with a depth bias over their base.
    pub decal: bool,
}

impl Default for LitExtras {
    fn default() -> Self {
        Self {
            model: ShadingModel::Default,
            env_mapping: false,
            back_lighting: false,
            backlight_power: 0.0,
            rim_lighting: false,
            rim_power: 2.0,
            soft_lighting_on: false,
            soft_lighting: 0.3,
            wrap: false,
            subsurface_rolloff: 0.0,
            model_space_normals: false,
            specular_enabled: true,
            tint: [0.5, 0.5, 0.5, 0.0],
            material_alpha: 1.0,
            glow_map_emissive: true,
            inner_layer: [5.0, 0.25, 1.0, 1.0],
            inner_layer_env: 1.0,
            parallax: false,
            env_light_fade: false,
            ignore_vertex_colors: false,
            tree_anim: false,
            water: false,
            decal: false,
        }
    }
}

impl LitExtras {
    pub fn light_flags(&self, env_map: bool, two_sided: bool) -> i32 {
        use crate::shading::light_flags as f;
        [
            (self.back_lighting, f::BACK_LIGHTING),
            (self.rim_lighting, f::RIM_LIGHTING),
            (self.soft_lighting_on, f::SOFT_LIGHTING),
            (self.model_space_normals, f::MODEL_SPACE_NORMALS),
            (self.wrap, f::WRAP),
            (env_map, f::ENV_MAP),
            (two_sided, f::TWO_SIDED),
            (self.glow_map_emissive, f::GLOW_MAP),
            (self.parallax, f::PARALLAX),
            (self.env_light_fade, f::ENV_LIGHT_FADE),
            (self.ignore_vertex_colors, f::NO_VERTEX_COLORS),
            (self.water, f::WATER),
            (self.tree_anim, f::TREE_ANIM),
        ]
        .into_iter()
        .filter(|(on, _)| *on)
        .fold(0, |bits, (_, bit)| bits | bit)
    }
}

impl Default for Material {
    fn default() -> Self {
        Self {
            textures: TextureSlots::new(),
            material_model: MODEL_SPEC_GLOSS.to_string(),
            spec_color: [1.0; 3],
            spec_strength: 1.0,
            glossiness: 0.5,
            fresnel_power: 5.0,
            uv_scale_offset: [1.0, 1.0, 0.0, 0.0],
            alpha_flags: 0,
            alpha_threshold: 0.0,
            has_env_map: false,
            has_env_mask: false,
            env_map_scale: 1.0,
            has_palette: false,
            palette_scale: 1.0,
            metallic: 0.0,
            roughness: 0.5,
            layer_count: 1,
            layer_albedos: Vec::new(),
            layer_normals: Vec::new(),
            layer_specs: Vec::new(),
            layer_tints: Vec::new(),
            layer_opacities: Vec::new(),
            blend_masks: Vec::new(),
            blend_modes: Vec::new(),
            blend_vc_channels: Vec::new(),
            blend_height_thresholds: Vec::new(),
            blend_height_factors: Vec::new(),
            has_glow_map: false,
            has_emit: false,
            glow_color: [0.0; 3],
            glow_mult: 1.0,
            lighting_has_emissive_alpha: false,
            subsurface_enabled: false,
            subsurface_color: [1.0; 3],
            subsurface_scale: 1.0,
            subsurface_turbulence: 0.0,
            subsurface_mix_albedo: false,
            subsurface_thick_object: false,
            emit_exposure: [0.0; 3],
            emit_from_albedo: false,
            is_effect_shader: false,
            emissive_color: [1.0; 4],
            emissive_mult: 1.0,
            use_falloff: false,
            has_rgb_falloff: false,
            falloff_params: [1.0, 0.0, 1.0, 0.0],
            falloff_depth: 1.0,
            lighting_influence: 0.0,
            greyscale_alpha: false,
            has_source_texture: false,
            env_reflection: 1.0,
            double_sided: false,
            blend_src: 0,
            blend_dst: 0,
            sf: None,
            lit: LitExtras::default(),
        }
    }
}

impl Material {
    pub fn texture(&self, slot: &str) -> Option<&Arc<Texture2d>> {
        self.textures.get(slot)
    }

    /// `shading::srgb_decoded` bits of the colour slots whose texture the loader already decoded to linear.
    pub fn srgb_decoded_mask(&self) -> i32 {
        use crate::shading::srgb_decoded as bit;
        [("diffuse", bit::DIFFUSE), ("glow", bit::GLOW), ("greyscale", bit::GREYSCALE), ("cubemap", bit::CUBEMAP), ("inner_layer", bit::INNER_LAYER)]
            .into_iter()
            .filter(|(slot, _)| self.texture(slot).is_some_and(|t| t.srgb_decoded))
            .fold(0, |mask, (_, b)| mask | b)
    }
}

/// Fixed-function state derived from a material.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RenderFlags {
    pub depth_write: bool,
    pub depth_test: bool,
    pub polygon_offset: Option<(f32, f32)>,
    pub blend_enabled: bool,
    pub blend_src: u32,
    pub blend_dst: u32,
    pub alpha_flags: u32,
    pub alpha_threshold: f32,
    pub double_sided: bool,
}

impl Material {
    pub fn render_flags(&self) -> RenderFlags {
        let blended = self.alpha_flags & 8 != 0;
        RenderFlags {
            depth_write: !blended,
            depth_test: true,
            polygon_offset: blended.then_some((-1.0, -1.0)),
            blend_enabled: blended,
            blend_src: self.blend_src,
            blend_dst: self.blend_dst,
            alpha_flags: self.alpha_flags,
            alpha_threshold: self.alpha_threshold,
            double_sided: self.double_sided,
        }
    }
}
