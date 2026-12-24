//! Oblivion material inputs: `NiTexturingProperty` (base, glow, Apply Mode), `NiMaterialProperty`,
//! `NiSpecularProperty` and `NiStencilProperty`. Oblivion lights per pixel in gamma space with the same terms as
//! FO3/FNV, so it draws with the FO3 family (`shaders/compose/fo3_default.frag`). Differences, from niftools
//! nif.xml and public Oblivion modding notes:
//! * the normal map is implicit: `<base>_n.dds` beside the base texture, its alpha the specular mask;
//! * Apply Mode 4 (`APPLY_HILIGHT2`) turns on parallax, reading the height from the base texture's alpha;
//! * specular takes NiMaterialProperty's Specular Color (FO3 ignores it); a NiSpecularProperty with its enable
//!   bit clear turns specular off;
//! * the Gloss, Dark, Detail and Decal slots are not drawn, and there are no skin, hair or environment-map
//!   shader types (vanilla Oblivion picks those per record, not per mesh).
//!
//! Untested on real meshes: the extracted tree holds no Oblivion data; `tests` below covers the parsing.

use nif_core::model::{NifBlock, NifFile, NifValue};

use super::fo4::{Env, TexturePaths, extract_alpha_flags, f64_of, flags_of, load_slot, num_or, ref_id, rgb, shape_property_block};
use super::Material;
use crate::gpu::Gpu;

const APPLY_PARALLAX: i64 = 4;

/// The material of a shape with no Bethesda shader block: its NiTexturingProperty inputs, or the default
/// material when it has none.
pub(super) fn build_material(gpu: &Gpu, env: &mut Env, nif: &NifFile, shape: &NifBlock) -> Material {
    let mut mat = Material::default();
    let Some(texturing) = shape_property_block(nif, shape, "", "NiTexturingProperty") else {
        return mat;
    };
    (mat.alpha_flags, mat.alpha_threshold, mat.blend_src, mat.blend_dst) = extract_alpha_flags(nif, shape);
    apply_properties(&mut mat, nif, shape, texturing);

    let paths = texture_paths(nif, texturing);
    load_slot(env, gpu, &mut mat, &paths, "diffuse", "diffuse");
    load_slot(env, gpu, &mut mat, &paths, "normal", "normal");
    mat.has_glow_map = load_slot(env, gpu, &mut mat, &paths, "glow", "glow");
    // The height lives in the base texture's alpha, which the FO3 program reads from its unbound height slot.
    mat.lit.parallax &= mat.texture("diffuse").is_some();
    mat
}

fn apply_properties(mat: &mut Material, nif: &NifFile, shape: &NifBlock, texturing: &NifBlock) {
    if let Some(stencil) = shape_property_block(nif, shape, "", "NiStencilProperty") {
        mat.double_sided = stencil.get_field("Draw Mode").map_or(3, NifValue::as_i64) == 3;
    }
    let material = shape_property_block(nif, shape, "", "NiMaterialProperty");
    let field = |name: &str| material.and_then(|m| m.get_field(name));
    mat.glossiness = field("Glossiness").and_then(f64_of).unwrap_or(10.0) as f32 / 100.0;
    mat.spec_color = rgb(field("Specular Color"), 1.0).unwrap_or([1.0; 3]);
    mat.spec_strength = 1.0;
    mat.glow_color = rgb(field("Emissive Color"), 0.0).unwrap_or([0.0; 3]);
    mat.glow_mult = num_or(field("Emissive Mult"), 1.0);
    mat.has_emit = mat.glow_color.iter().any(|c| *c > 0.0);

    let lit = &mut mat.lit;
    lit.material_alpha = field("Alpha").and_then(f64_of).unwrap_or(1.0) as f32;
    lit.specular_enabled = shape_property_block(nif, shape, "", "NiSpecularProperty")
        .is_none_or(|spec| flags_of(spec.get_field("Flags")) & 1 != 0);
    lit.parallax = texturing.get_field("Apply Mode").is_some_and(|mode| mode.as_i64() == APPLY_PARALLAX);
    // Scale, max passes, no occlusion stepping, height in the alpha channel.
    lit.inner_layer = [1.0, 4.0, 0.0, 1.0];
}

/// Base, implicit `_n` normal map and glow paths of a NiTexturingProperty.
fn texture_paths(nif: &NifFile, texturing: &NifBlock) -> TexturePaths {
    let mut out = TexturePaths::default();
    let base = slot_path(nif, texturing, "Base Texture");
    if let Some(stem) = base.len().checked_sub(4).filter(|&i| base[i..].eq_ignore_ascii_case(".dds")) {
        out.paths.insert("normal".into(), format!("{}_n.dds", &base[..stem]));
    }
    out.paths.insert("diffuse".into(), base);
    out.paths.insert("glow".into(), slot_path(nif, texturing, "Glow Texture"));
    out.paths.retain(|_, path| !path.is_empty());
    out
}

/// The external file of one `TexDesc` slot (`Has <slot>` set, `Source` an NiSourceTexture).
fn slot_path(nif: &NifFile, texturing: &NifBlock, slot: &str) -> String {
    if texturing.get_field(&format!("Has {slot}")).is_none_or(|has| has.as_i64() == 0) {
        return String::new();
    }
    let Some(NifValue::Struct(desc)) = texturing.get_field(slot) else { return String::new() };
    let source = usize::try_from(ref_id(desc.get("Source"))).ok().and_then(|i| nif.get_block(i));
    match source.and_then(|s| s.get_field("File Name")) {
        Some(NifValue::String(path) | NifValue::Char(path)) => path.trim_end_matches('\0').to_string(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::material::ShadingModel;

    fn block(id: usize, type_name: &str, fields: &[(&str, NifValue)]) -> NifBlock {
        let mut b = NifBlock::new(id, type_name);
        for (name, value) in fields {
            b.set_field(name, value.clone());
        }
        b
    }

    fn tex_desc(source: i32) -> NifValue {
        NifValue::Struct([("Source".to_string(), NifValue::Ref(source))].into_iter().collect())
    }

    /// A shape with base + glow textures, Apply Mode 4, a material, a disabled NiSpecularProperty and a
    /// double-sided stencil, laid out as Oblivion (20.0.0.5) NIFs store them.
    fn oblivion_shape() -> NifFile {
        let props = NifValue::Array((1..=5).map(NifValue::Ref).collect());
        let blocks = vec![
            block(0, "NiTriStrips", &[("Properties", props)]),
            block(1, "NiTexturingProperty", &[
                ("Apply Mode", NifValue::UInt(4)),
                ("Has Base Texture", NifValue::Bool(true)),
                ("Base Texture", tex_desc(6)),
                ("Has Glow Texture", NifValue::Bool(true)),
                ("Glow Texture", tex_desc(7)),
                ("Has Gloss Texture", NifValue::Bool(false)),
            ]),
            block(2, "NiMaterialProperty", &[
                ("Specular Color", NifValue::Color3([0.5, 0.25, 1.0])),
                ("Emissive Color", NifValue::Color3([0.0, 0.0, 0.0])),
                ("Glossiness", NifValue::Float(30.0)),
                ("Alpha", NifValue::Float(0.75)),
            ]),
            block(3, "NiSpecularProperty", &[("Flags", NifValue::UInt(0))]),
            block(4, "NiStencilProperty", &[("Draw Mode", NifValue::UInt(3))]),
            block(5, "NiVertexColorProperty", &[]),
            block(6, "NiSourceTexture", &[("File Name", NifValue::String("Textures\\Clutter\\Lamp.dds".into()))]),
            block(7, "NiSourceTexture", &[("File Name", NifValue::String("Textures\\Clutter\\Lamp_g.dds".into()))]),
        ];
        NifFile { blocks, ..Default::default() }
    }

    #[test]
    fn texturing_property_slots_become_fo3_paths() {
        let nif = oblivion_shape();
        let paths = texture_paths(&nif, nif.get_block(1).unwrap());
        assert_eq!(paths.get("diffuse"), "Textures\\Clutter\\Lamp.dds");
        assert_eq!(paths.get("normal"), "Textures\\Clutter\\Lamp_n.dds");
        assert_eq!(paths.get("glow"), "Textures\\Clutter\\Lamp_g.dds");
        assert_eq!(paths.paths.len(), 3, "the empty gloss slot adds nothing");
    }

    #[test]
    fn material_specular_stencil_and_parallax_inputs() {
        let nif = oblivion_shape();
        let mut mat = Material::default();
        apply_properties(&mut mat, &nif, nif.get_block(0).unwrap(), nif.get_block(1).unwrap());
        assert_eq!(mat.spec_color, [0.5, 0.25, 1.0]);
        assert!((mat.glossiness - 0.3).abs() < 1e-6);
        assert_eq!(mat.lit.material_alpha, 0.75);
        assert!(!mat.lit.specular_enabled, "NiSpecularProperty flags 0 turns specular off");
        assert!(mat.double_sided);
        assert!(mat.lit.parallax, "Apply Mode 4 is the parallax flag");
        assert_eq!(mat.lit.inner_layer[3], 1.0, "height in the base alpha");
        assert_eq!(mat.lit.model, ShadingModel::Default);
        assert!(!mat.has_emit);
    }
}
