use std::path::Path;

use serde_json::{Value, json};

use crate::asset_phases::bgsm_texture_augment::read_raw_material_texture_refs;
use crate::catalogs::source::{Plugin, Reader, Resolver, first, sha256_bytes};
use crate::model::translations::{merge_ui_translations, packaged_tales_lines};
use crate::tales_ui::common::reputation_translations;
use crate::tales_ui::hud_source::invalid;
use crate::tales_ui::{Result, TalesUiError};

const SOURCE_BAG: &str = "Lootbag_Dropped_PaperBag";
pub const BAG_MODEL: &str = "SetDressing/BrownBag01/BrownBag01.nif";
const BAG_MATERIAL: &str = "Materials/SetDressing/BrownBag01/BrownBag01.bgsm";

fn material_textures(material: &Path) -> Result<Vec<String>> {
    // Native assets keep FO76's d/n/r/l set and legacy conversion writes d/n/s, so the
    // converted material, not a fixed channel list, says which textures the bag needs.
    let refs = read_raw_material_texture_refs(material);
    if refs.is_empty() {
        return invalid(format!("Death bag material names no textures: {}", material.display()));
    }
    Ok(refs.iter().map(|(_, texture)| format!("Textures/{}", texture.replace('\\', "/").trim_start_matches('/'))).collect())
}

fn bag_record(source: &Plugin, converted: &Plugin) -> Result<Value> {
    let (source_id, source_fields) = Reader::new(source).lookup("CONT", SOURCE_BAG)?;
    let (_, converted_fields) = Reader::new(converted).lookup("CONT", SOURCE_BAG)?;
    let model_of = |value: &Value| value.as_str().map(str::to_string).unwrap_or_else(|| value.to_string());
    let source_model = model_of(first(&source_fields, "MODL")).replace('\\', "/");
    let model =model_of(first(&converted_fields, "MODL")).replace('\\', "/");
    if !source_model.trim_start_matches('/').eq_ignore_ascii_case(&format!("Meshes/{BAG_MODEL}"))
        || !model.eq_ignore_ascii_case(BAG_MODEL)
    {
        return invalid("Death bag model changed; re-audit the native conversion asset closure");
    }
    let Some(resolved) = Resolver::new(converted)?.resolve("CONT", SOURCE_BAG)? else {
        return invalid("Converted source death bag is missing");
    };
    let source_name = &source.file_name;
    Ok(json!({"source": format!("{source_name}:{source_id:06X}"), "converted": resolved, "model": model}))
}

pub fn convert(source_root: &Path, output_mod: &Path, source: &Plugin, converted: &Plugin) -> Result<Value> {
    let bag = bag_record(source, converted)?;
    // The normal record/mesh/material/texture phases own these assets. A UI-only
    // conversion must not advertise a bag whose native conversion is incomplete.
    let data = output_mod.join("data");
    let material = data.join(BAG_MATERIAL);
    let missing = |path: &Path| TalesUiError::NotFound(format!("Death bag requires native-converted asset: {}", path.display()));
    if !source_vfs::is_file(&material) {
        return Err(missing(&material));
    }
    let mut bag_assets = vec![format!("Meshes/{BAG_MODEL}"), BAG_MATERIAL.to_string()];
    bag_assets.extend(material_textures(&material)?);
    let mut assets = Vec::new();
    for relative in &bag_assets {
        let path = data.join(relative);
        let bytes = source_vfs::read(&path).ok().filter(|bytes| !bytes.is_empty()).ok_or_else(|| missing(&path))?;
        assets.push(json!({"path": relative, "sha256": sha256_bytes(&bytes)}));
    }
    let source_mesh = source_root.join("Meshes").join(BAG_MODEL);
    if !source_vfs::is_file(&source_mesh) {
        return Err(TalesUiError::NotFound(format!(
            "Death bag source has not been extracted: {}",
            source_mesh.display()
        )));
    }
    let mut lines = reputation_translations(&source_root.join("interface"))?;
    lines.extend(packaged_tales_lines("en").unwrap_or_default().into_iter().filter(|line| line.starts_with("$B21_Respawn")));
    let mut labels = serde_json::Map::new();
    for line in &lines {
        let (key, text) = line.split_once('\t').ok_or_else(|| TalesUiError::Invalid(format!("Malformed translation line: {line}")))?;
        labels.insert(key.to_string(), Value::from(text));
    }

    // No catalog file: B21_Respawn reads the death bag styles Tales ships (respawn/SeventySix.esm.json). This step
    // checks that the bag's native assets exist and merges the reputation and respawn labels.
    let manifest = json!({
        "version": 1,
        "labels": labels,
        "files": [],
        "bag": bag,
        "assets": assets,
        "source_mesh_sha256": sha256_bytes(&crate::util::named_fs::source::read(&source_mesh)?),
    });
    merge_ui_translations(&data, &lines)?;
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn material_without_textures_is_rejected() {
        let error = material_textures(Path::new("missing.bgsm")).unwrap_err();
        assert!(error.to_string().starts_with("Death bag material names no textures"));
    }
}
