//! Fallout 3 / New Vegas material inputs: `BSShaderPPLightingProperty` + `BSShaderTextureSet`, the shape's
//! `NiMaterialProperty` and `NiStencilProperty`, and the `File Name` shaders (no-lighting, sky, tall grass).
//! Flag bits and defaults follow niftools nif.xml (`BSShaderFlags`, `BSShaderFlags2`, `BSShaderType`); what the
//! game does with them is in `shaders/compose/fo3_default.frag`.

use nif_core::model::{NifBlock, NifFile};

use super::fo4::{Env, TexturePaths, f64_of, flags_of, load_slot, num_or, rgb, shape_property_block};
use super::{Material, ShadingModel};
use crate::gpu::Gpu;

/// `BSShaderType` values that change the material.
const SHADER_TALL_GRASS: i64 = 0;
const SHADER_SKY: i64 = 10;
const SHADER_SKIN: i64 = 14;

/// NiAlphaProperty blend factors (nif.xml `AlphaFunction`).
pub(super) const BLEND_SRC_ALPHA: u32 = 6;
pub(super) const BLEND_INV_SRC_ALPHA: u32 = 7;

/// True for the FO3/FNV shader blocks (everything but the Skyrim-and-later lighting and effect shaders).
pub(super) fn is_legacy_shader(type_name: &str) -> bool {
    !type_name.contains("BSLightingShaderProperty") && !type_name.contains("BSEffectShaderProperty")
}

pub(super) fn build_material(mat: &mut Material, nif: &NifFile, shape: &NifBlock, shader: &NifBlock) {
    let sf1 = flags_of(shader.get_field("Shader Flags"));
    let sf2 = flags_of(shader.get_field("Shader Flags 2"));
    let bit = |flags: u64, n: u32| flags & (1 << n) != 0;
    let kind = shader.get_field("Shader Type").map_or(1, |v| v.as_i64());

    if let Some(stencil) = shape_property_block(nif, shape, "", "NiStencilProperty") {
        mat.double_sided = (flags_of(stencil.get_field("Flags")) >> 10) & 3 == 3;
    }

    // No-lighting and sky shaders draw their texture unlit: the effect program with a white base colour.
    if shader.type_name == "BSShaderNoLightingProperty" || kind == SHADER_SKY {
        mat.is_effect_shader = true;
        let raw = |name: &str, default: f32| shader.get_field(name).and_then(f64_of).map_or(default, |x| x as f32);
        mat.use_falloff = shader.get_field("Falloff Start Angle").is_some();
        mat.falloff_params = [
            raw("Falloff Start Angle", 1.0),
            raw("Falloff Stop Angle", 0.0),
            raw("Falloff Start Opacity", 1.0),
            raw("Falloff Stop Opacity", 0.0),
        ];
        return;
    }

    // WaterShaderProperty carries no colours or textures (they live on the WATR record): a studio water look.
    if shader.type_name == "WaterShaderProperty" {
        mat.lit.water = true;
        mat.double_sided = true;
        if mat.alpha_flags & 8 == 0 {
            (mat.alpha_flags, mat.blend_src, mat.blend_dst) = (mat.alpha_flags | 8, BLEND_SRC_ALPHA, BLEND_INV_SRC_ALPHA);
        }
        return;
    }

    let material = shape_property_block(nif, shape, "", "NiMaterialProperty");
    let field = |name: &str| material.and_then(|m| m.get_field(name));
    // Gamebryo's default material when the shape has none: glossiness 10, alpha 1, no emissive.
    mat.glossiness = field("Glossiness").and_then(f64_of).unwrap_or(10.0) as f32 / 100.0;
    mat.glow_color = rgb(field("Emissive Color"), 0.0).unwrap_or([0.0; 3]);
    mat.glow_mult = num_or(field("Emissive Mult"), 1.0);
    mat.has_emit = mat.glow_color.iter().any(|c| *c > 0.0);
    // The PP lighting shader ignores NiMaterialProperty's specular colour (vanilla specular meshes ship it black).
    mat.spec_color = [1.0; 3];
    mat.spec_strength = 1.0;
    mat.env_map_scale = num_or(shader.get_field("Environment Map Scale"), 1.0);

    let lit = &mut mat.lit;
    lit.material_alpha = field("Alpha").and_then(f64_of).unwrap_or(1.0) as f32;
    lit.specular_enabled = bit(sf1, 0) && kind != SHADER_TALL_GRASS;
    lit.env_mapping = bit(sf1, 7) || bit(sf1, 17) || bit(sf1, 21);
    lit.env_light_fade = bit(sf2, 15);
    lit.ignore_vertex_colors = !bit(sf2, 5);
    lit.parallax = bit(sf1, 11) || bit(sf1, 28);
    // Scale, max passes, Parallax_Occlusion (steps the height field), height in the alpha channel (Oblivion).
    lit.inner_layer = [
        num_or(shader.get_field("Parallax Scale"), 1.0),
        num_or(shader.get_field("Parallax Max Passes"), 4.0),
        f32::from(u8::from(bit(sf1, 28))),
        0.0,
    ];
    lit.decal = bit(sf1, 26) || bit(sf1, 27) || bit(sf2, 21);
    // Refraction without a blend property is a pure screen distortion (heat haze, stealth fields).
    // shortcut: no copy of the scene behind, so it draws as a faint veil of its own colour at the refraction
    // strength; upgrade by sampling a copy of the opaque colour target, offset by the normal map.
    if bit(sf1, 15) && mat.alpha_flags & 8 == 0 {
        let strength = shader.get_field("Refraction Strength").and_then(f64_of).unwrap_or(0.0) as f32;
        lit.material_alpha = strength.clamp(0.05, 1.0);
        (mat.alpha_flags, mat.blend_src, mat.blend_dst) = (mat.alpha_flags | 8, BLEND_SRC_ALPHA, BLEND_INV_SRC_ALPHA);
    }
    lit.model = if kind == SHADER_SKIN || bit(sf1, 10) {
        ShadingModel::Skin
    } else if bit(sf1, 18) {
        ShadingModel::Hair
    } else if bit(sf1, 17) {
        ShadingModel::Eye
    } else {
        ShadingModel::Default
    };
    // Texture slot 2 is a glow map on default materials, the _sk skin map on skin and the _hl layer on hair.
    lit.glow_map_emissive = lit.model == ShadingModel::Default;
}

/// After the shared texture load: environment mapping needs the set's own cube (slot 4), and parallax its
/// height map (slot 3, bound in the inner-layer slot).
pub(super) fn finish_textures(env: &mut Env, gpu: &Gpu, mat: &mut Material, paths: &TexturePaths) {
    mat.lit.env_mapping &= mat.has_env_map;
    if mat.lit.parallax {
        mat.lit.parallax = load_slot(env, gpu, mat, paths, "greyscale", "inner_layer");
    }
}
