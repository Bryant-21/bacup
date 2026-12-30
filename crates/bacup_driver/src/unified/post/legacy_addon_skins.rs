//! fnv/fo3:fo4: FO4 lays a worn add-on's skin texture (`NAM0`/`NAM1`) on every Skin Tint shape of its model, and an add-on
//! naming none keeps the naked race skin's: FO4's own body, laid out on other UVs (its underwear lands on a bare belly).
//! Each add-on whose model shows source skin names a texture set of the textures that skin's material has.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use conv_core::converter_ids::{ConverterIds, ConverterKey};
use conversion_native::game::Game;
use conversion_native::window_ids::WindowIds;
use esp_authoring_core::plugin_api::{Plugin, SearchOptions};
use nif_core_native::model::{NifFile, NifValue};
use serde_json::json;

use super::catalogs::log;
use super::legacy_pipboy::{edit_written_plugin, reference, tag, upsert};
use super::table::PostEnv;
use crate::api::LogLevel;
use crate::unified::error::UnifiedResult;

/// Diffuse, normal and smooth-spec, relative to `Textures`.
type Skin = [String; 3];

pub fn name_legacy_addon_skins(env: &PostEnv) -> UnifiedResult<()> {
    let game = env.request.source_game;
    if !matches!(game, Game::Fnv | Game::Fo3) || env.request.target_game != Game::Fo4 {
        return Ok(());
    }
    let data = env.ctx.mod_path.join("data");
    let path = env.ctx.mod_path.join(&env.ctx.output_plugin_name);
    let count = env.with_converter_ids(|ids| edit_written_plugin(&path, |plugin| name_skins(plugin, game, &data, ids)))?;
    log(env, LogLevel::Info, &format!("Legacy armor skin: {count} add-on(s) name their own skin texture"));
    Ok(())
}

/// The skin textures of a converted model's largest Skin Tint shape.
fn shown_skin(data: &Path, model: &str) -> Option<Skin> {
    let nif = NifFile::load(data.join("Meshes").join(model.replace('\\', "/"))).ok()?;
    let link = |id: usize, field: &str| nif.get_block(id)?.get_field(field).and_then(|value| usize::try_from(value.as_i64()).ok());
    (0..nif.blocks.len())
        .filter_map(|shape| {
            let shader = nif.get_block(link(shape, "Shader Property")?)?;
            let Some(NifValue::String(material)) = shader.get_field("Name") else { return None };
            let material = material.trim_end_matches('\0').replace('\\', "/");
            let relative = material.get(..10).filter(|head| head.eq_ignore_ascii_case("materials/")).map_or(material.as_str(), |_| &material[10..]);
            let material = materials_native::bgsm::parse(&source_vfs::read(data.join("Materials").join(relative)).ok()?).ok()?;
            let skin = [material.DiffuseTexture, material.NormalTexture, material.SmoothSpecTexture].map(|path| path.trim_end_matches('\0').replace('/', "\\"));
            let source_skin = material.SkinTint && skin[0].to_ascii_lowercase().contains("\\characters\\");
            source_skin.then(|| (link(shape, "Num Vertices").unwrap_or(0), skin))
        })
        .max_by_key(|(vertices, _)| *vertices)
        .map(|(_, skin)| skin)
}

fn name_skins(plugin: &Plugin, game: Game, data: &Path, converter_ids: &mut ConverterIds) -> Result<usize, String> {
    let error = |error: esp_authoring_core::error::EspError| error.to_string();
    let name = plugin.name().to_owned();
    let own = (plugin.masters().map_err(error)?.len() as u32) << 24;
    let owned = |pattern: &str, signature: &str| -> Result<Vec<_>, String> {
        let search = SearchOptions { signatures: vec![signature.into()], ..Default::default() };
        Ok(plugin.search_records(pattern, &search).map_err(error)?.into_iter().filter(|hit| hit.form_id & 0xFF00_0000 == own).collect())
    };
    let prefix = format!("{}_Skin_", tag(game).to_ascii_uppercase());
    // A re-run updates the records an earlier run added, matched by EditorID.
    let existing: HashMap<String, u32> =
        owned(&format!("{prefix}*"), "TXST")?.into_iter().filter_map(|hit| Some((hit.editor_id?, hit.form_id & 0x00FF_FFFF))).collect();
    let mut ids = WindowIds::after_run(plugin.handle(), converter_ids, &name)?;
    let mut skins: HashMap<String, Option<Skin>> = HashMap::new();
    let mut sets: BTreeMap<String, u32> = BTreeMap::new();
    let mut count = 0;
    for hit in owned("*", "ARMA")? {
        let Some(mut addon) = plugin.read_authoring_record(hit.form_id, false).map_err(error)? else { continue };
        let Some(fields) = addon["fields"].as_array_mut() else { continue };
        let Some(models) = fields.iter().find_map(|field| field.get("BipedModels")?.get(0)).cloned() else { continue };
        let model = |key: &str| models[key].as_str();
        let mut changed = false;
        for (field, model) in [("MaleSkinTexture", model("MOD2")), ("FemaleSkinTexture", model("MOD3").or(model("MOD2")))] {
            let Some(model) = model.filter(|_| fields.iter().all(|entry| entry.get(field).is_none())) else { continue };
            let Some(skin) = skins.entry(model.to_ascii_lowercase()).or_insert_with(|| shown_skin(data, model)) else { continue };
            let identity = skin[0].to_ascii_lowercase();
            let set = match sets.get(&identity) {
                Some(&set) => set,
                None => {
                    // `fnv\characters\female\UpperBodyFemale_fo4skin.dds` → `FNV_Skin_female_upperbodyfemale_fo4skin`.
                    let (_, stem) = identity.split_once("\\characters\\").unwrap_or(("", &identity));
                    let eid = format!("{prefix}{}", stem.trim_end_matches(".dds").replace(|c: char| !c.is_ascii_alphanumeric(), "_"));
                    let set = match existing.get(&eid) {
                        Some(&set) => set,
                        None => ids.take_keyed(converter_ids, &ConverterKey::new("TXST.legacy_skin", &identity))?,
                    };
                    let [diffuse, normal, smooth_spec] = &*skin;
                    upsert(plugin, "TXST", set, &eid, json!([
                        {"ObjectBounds": {"ObjectBoundsX1": 0, "ObjectBoundsY1": 0, "ObjectBoundsZ1": 0, "ObjectBoundsX2": 0, "ObjectBoundsY2": 0, "ObjectBoundsZ2": 0}},
                        {"TexturesRgbAs": [{"Diffuse": diffuse, "NormalGloss": normal, "SmoothSpec": smooth_spec}]},
                        {"Flags": ["FacegenTextures"]},
                    ]))?;
                    sets.insert(identity, set);
                    set
                }
            };
            let at = fields.iter().rposition(|entry| ["BipedModels", "1stPersons", "MaleSkinTexture"].iter().any(|key| entry.get(key).is_some()));
            fields.insert(at.map_or(fields.len(), |at| at + 1), json!({field: reference(&name, set)}));
            changed = true;
        }
        if changed {
            addon["signature"] = json!("ARMA");
            plugin.upsert_authoring_record(&addon).map_err(error)?;
            count += 1;
        }
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With `LEGACY_SKIN_PLUGIN` (a copy of a converted FNV.esm or FO3.esm: it is rewritten) and `LEGACY_SKIN_DATA` (its data folder) set.
    #[test]
    fn names_the_skins_of_a_converted_plugin() {
        let (Some(path), Some(data)) = (std::env::var_os("LEGACY_SKIN_PLUGIN"), std::env::var_os("LEGACY_SKIN_DATA")) else { return };
        let path = Path::new(&path);
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let game = if name.eq_ignore_ascii_case("FO3.esm") { Game::Fo3 } else { Game::Fnv };
        let mut ids = ConverterIds::shipped(&name);
        let run = |ids: &mut ConverterIds| edit_written_plugin(path, |plugin| name_skins(plugin, game, Path::new(&data), ids)).unwrap();
        assert!(run(&mut ids) > 0);
        assert_eq!(run(&mut ids), 0, "an add-on that names a skin keeps it");
    }
}
