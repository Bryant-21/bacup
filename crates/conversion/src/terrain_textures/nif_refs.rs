use std::path::Path;

use nif_core_native::model::{NifFile, NifValue};

const INLINE_TEXTURE_FIELDS: &[&str] = &[
    "File Name",
    "Source Texture",
    "Greyscale Texture",
    "Env Map Texture",
    "Normal Texture",
    "Env Mask Texture",
    "Reflectance Texture",
    "Lighting Texture",
    "Emit Gradient Texture",
];

fn is_shader_block(type_name: &str) -> bool {
    type_name == "BSLightingShaderProperty" || type_name == "BSEffectShaderProperty"
}

fn is_inline_shader_block(type_name: &str) -> bool {
    is_shader_block(type_name) || type_name == "TallGrassShaderProperty"
}

fn normalize(s: &str) -> String {
    s.trim().replace('\\', "/")
}

fn has_material_ext(lower: &str) -> bool {
    lower.ends_with(".bgsm") || lower.ends_with(".bgem")
}

/// Reads .bgsm/.bgem material file references off BSLightingShaderProperty / BSEffectShaderProperty
/// blocks. Returns deduped, forward-slashed paths, and an empty vec on any read error (best-effort).
pub fn material_refs(nif_path: &Path) -> Vec<String> {
    let nif = match NifFile::load(nif_path) {
        Ok(n) => n,
        Err(_) => return Vec::new(),
    };

    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut out: Vec<String> = Vec::new();

    for block in nif.blocks.iter() {
        if !is_shader_block(&block.type_name) {
            continue;
        }
        let s = match block.get_field("Name") {
            Some(NifValue::String(s)) => s,
            _ => continue,
        };
        let normalized = normalize(s);
        if normalized.is_empty() {
            continue;
        }
        let lower = normalized.to_ascii_lowercase();
        if !has_material_ext(&lower) {
            continue;
        }
        if seen.insert(lower) {
            out.push(normalized);
        }
    }

    out
}

/// Reads inline shader texture strings (Source Texture, Greyscale Texture, ...) off shader blocks with no .bgsm/.bgem name, from direct fields
/// or a nested "Shader Property Data" struct. Returns deduped, forward-slashed paths; an empty vec on any read error.
pub fn inline_texture_refs(nif_path: &Path) -> Vec<String> {
    let nif = match NifFile::load(nif_path) {
        Ok(n) => n,
        Err(_) => return Vec::new(),
    };

    inline_texture_refs_from_nif(&nif)
}

fn inline_texture_refs_from_nif(nif: &NifFile) -> Vec<String> {
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut out: Vec<String> = Vec::new();

    for block in nif.blocks.iter() {
        if !is_inline_shader_block(&block.type_name) {
            continue;
        }

        // A block with a material file ignores its inline fields.
        if let Some(NifValue::String(s)) = block.get_field("Name") {
            if has_material_ext(&s.to_ascii_lowercase()) {
                continue;
            }
        }

        for &field_name in INLINE_TEXTURE_FIELDS {
            if let Some(NifValue::String(s)) = block.get_field(field_name) {
                let normalized = normalize(s);
                if !normalized.is_empty() {
                    let lower = normalized.to_ascii_lowercase();
                    if seen.insert(lower) {
                        out.push(normalized);
                    }
                }
            }
        }

        if let Some(NifValue::Struct(map)) = block.get_field("Shader Property Data") {
            for &field_name in INLINE_TEXTURE_FIELDS {
                if let Some(NifValue::String(s)) = map.get(field_name) {
                    let normalized = normalize(s);
                    if !normalized.is_empty() {
                        let lower = normalized.to_ascii_lowercase();
                        if seen.insert(lower) {
                            out.push(normalized);
                        }
                    }
                }
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn missing_or_non_nif_files_have_no_refs() {
        {
            assert!(material_refs(Path::new("/definitely/not/a/file.nif")).is_empty());
            assert!(inline_texture_refs(Path::new("/definitely/not/a/file.nif")).is_empty());
        }
        {
            let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
            assert!(material_refs(&p).is_empty());
            assert!(inline_texture_refs(&p).is_empty());
        }
    }

    #[test]
    fn reads_fnv_tall_grass_texture() {
        let mut nif = NifFile::new("fnv");
        let mut shader = nif_core_native::model::NifBlock::new(1, "TallGrassShaderProperty");
        shader.set_field(
            "File Name",
            NifValue::String("textures\\landscape\\grass\\GrassWastelandComp01.dds".to_owned()),
        );
        nif.blocks.push(shader);

        assert_eq!(
            inline_texture_refs_from_nif(&nif),
            vec!["textures/landscape/grass/GrassWastelandComp01.dds"]
        );
    }
}
