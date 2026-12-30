//! FO3/FNV -> FO4: the source game's Pip-Boy 3000 as a FusionFramework Pip-Boy model, registered through the catalog
//! `F4SE/Plugins/FusionFramework/PipboyModels/<plugin>.json`; FusionFramework puts it on the vanilla Pip-Boy.
//!
//! The 1st-person arm (`pipboyarm.nif`, source glove merged in) and the 3rd-person arm (`pipboyarmnpc.nif`) are
//! re-anchored from `Bip01 L ForeTwist` onto FO4's `PipboyBone` and given FO4's `Screen:0`. The 3rd-person one is
//! fitted over the FO4 male and female forearms (`nif_core::legacy_pipboy`) and drawn with the 1st-person one's
//! textures; the source game's own Pip-Boy ARMAs, which its NPCs wear, take it too. Arm clips are the source game's,
//! retargeted onto FO4's skeleton (`conversion::phase::animations::legacy_pipboy_arm`); without them the arm keeps
//! FO4's own.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use conv_core::converter_ids::{ConverterIds, ConverterKey};
use conversion_native::game::Game;
use conversion_native::london_pad::{HUMAN_RACE_SUBGRAPH_DATA, additive_race_fields};
use conversion_native::phase::animations::legacy_pipboy_arm::{clip_folder, stage_pipboy_arm_clips};
use conversion_native::window_ids::WindowIds;
use esp_authoring_core::plugin_api::{LoadOptions, Plugin, SearchOptions, replace_plugin_with_localized_sidecars};
use nif_core_native::convert_file::{ConvertFileOptions, convert_nif_file};
use nif_core_native::legacy_pipboy::{PipboyFit, copy_screen_glow, fit_legacy_pipboy, vanilla_screen};
use nif_core_native::model::{NifFile, NifValue};
use serde_json::{Value, json};

use super::catalogs::{log, native};
use super::plugin_finalize::TempPlugin;
use super::table::PostEnv;
use crate::api::LogLevel;
use crate::unified::error::UnifiedResult;

/// `cc_ma_Pipboy`, already on the vanilla Pip-Boy: an existing save's Pip-Boy instance never gets a keyword the
/// framework adds to the base form, so a model filtered on our own keyword never shows at the workbench.
pub const CC_MA_PIPBOY: u32 = 0x24A0B8;
pub const CATALOG_ROOT: &str = "F4SE/Plugins/FusionFramework/PipboyModels";
/// Meshes-relative folder of the fitted meshes, apart from the source tree's own converted copies.
const MESH_DIR: &str = "pipboy3000fo4";
const TEXTURE_DIR: &str = "pipboy3000/";
const FO4_SKELETON_1ST: &str = "meshes/actors/character/_1stperson/characterassets/skeleton.nif";
const FO4_SKELETON_3RD: &str = "meshes/actors/character/characterassets/skeleton.nif";
const FO4_PIPBOY_1ST: &str = "meshes/pipboy/characterassets/pipboy.nif";
const FO4_PIPBOY_3RD: &str = "meshes/pipboy/characterassets/pipboylowplayer.nif";
const FO4_BODIES: [&str; 2] = ["meshes/actors/character/characterassets/malebody.nif", "meshes/actors/character/characterassets/femalebody.nif"];
/// `'ARMO'` as the little-endian form type the OMOD DATA stores.
const ARMO_FORM_TYPE: u32 = 0x4F4D_5241;

/// FO4 files are paths in the target archive mount (read through `source_vfs`).
pub struct MeshInputs {
    pub source_root: PathBuf,
    pub fo4_skeleton_1st: PathBuf,
    pub fo4_skeleton_3rd: PathBuf,
    pub fo4_pipboy_1st: PathBuf,
    pub fo4_pipboy_3rd: PathBuf,
    pub fo4_bodies: [PathBuf; 2],
    pub translation_maps: Option<PathBuf>,
}

#[derive(Debug, Default)]
pub struct MeshReport {
    /// Meshes-relative paths, as the ARMA stores them.
    pub first_person: String,
    pub third_person: String,
    pub fits: Vec<PipboyFit>,
    pub copied_textures: usize,
}

pub(super) fn tag(game: Game) -> &'static str {
    if game == Game::Fo3 { "fo3" } else { "fnv" }
}

fn load(path: &Path) -> Result<NifFile, String> {
    NifFile::load(path.to_path_buf()).map_err(|error| format!("{}: {error}", path.display()))
}

fn convert(source: &Path, out: &Path, game: Game, options: &ConvertFileOptions) -> Result<NifFile, String> {
    convert_nif_file(source, out, tag(game), "fo4", None, options).map_err(|error| format!("{}: {error}", source.display()))?;
    load(out)
}

pub fn build_meshes(inputs: &MeshInputs, game: Game, data: &Path) -> Result<MeshReport, String> {
    let dir = data.join("meshes").join(tag(game)).join(MESH_DIR);
    crate::util::named_fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let scratch = tempfile::tempdir().map_err(|error| error.to_string())?;
    let source = |relative: &str| inputs.source_root.join(relative);
    let glove = match &inputs.translation_maps {
        Some(maps) => {
            let options = ConvertFileOptions {
                translation_maps_dir: Some(maps.clone()),
                target_skeleton: Some(inputs.fo4_skeleton_1st.clone()),
                ..Default::default()
            };
            Some(convert(&source("meshes/characters/_male/lefthandpipboyglove1st.nif"), &scratch.path().join("glove.nif"), game, &options)?)
        }
        None => None,
    };
    let bodies = inputs.fo4_bodies.iter().map(|path| load(path)).collect::<Result<Vec<_>, _>>()?;
    let bodies: Vec<&NifFile> = bodies.iter().collect();
    let mut report = MeshReport::default();
    let mut first_person_textures = Vec::new();
    for (mesh, skeleton, fo4_skeleton, fo4_pipboy, out_name, glove) in [
        ("pipboyarm.nif", "meshes/characters/_1stperson/skeleton.nif", &inputs.fo4_skeleton_1st, &inputs.fo4_pipboy_1st, "PipBoy3000_1.nif", glove.as_ref()),
        ("pipboyarmnpc.nif", "meshes/characters/_male/skeleton.nif", &inputs.fo4_skeleton_3rd, &inputs.fo4_pipboy_3rd, "PipBoy3000.nif", None),
    ] {
        let out = dir.join(out_name);
        let mut nif = convert(&source(&format!("meshes/pipboy3000/{mesh}")), &out, game, &ConvertFileOptions::default())?;
        let vanilla_nif = load(fo4_pipboy)?;
        let vanilla = vanilla_screen(&vanilla_nif).ok_or_else(|| format!("{}: no Screen:0 with a material", fo4_pipboy.display()))?;
        let first_person = out_name == "PipBoy3000_1.nif";
        let forearms = if first_person { &[][..] } else { &bodies[..] };
        let fit = fit_legacy_pipboy(&mut nif, &load(&source(skeleton))?, &load(fo4_skeleton)?, &vanilla, glove, first_person, forearms).map_err(|error| format!("{mesh}: {error}"))?;
        copy_screen_glow(&mut nif, &vanilla_nif).map_err(|error| format!("{mesh}: {error}"))?;
        root_source_textures(&mut nif, &inputs.source_root, tag(game));
        if first_person {
            first_person_textures = texture_set_paths(&nif);
        } else {
            share_first_person_textures(&mut nif, &first_person_textures);
        }
        nif.save(Some(out.clone())).map_err(|error| format!("{}: {error}", out.display()))?;
        report.copied_textures += copy_missing_textures(&nif, &inputs.source_root, data, tag(game));
        report.fits.push(fit);
    }
    let meshes_relative = |name: &str| format!("{}\\{MESH_DIR}\\{name}", tag(game));
    report.first_person = meshes_relative("PipBoy3000_1.nif");
    report.third_person = meshes_relative("PipBoy3000.nif");
    Ok(report)
}

/// Every texture of the fitted meshes the source tree ships, under the game's asset root, where the
/// main conversion (or [`copy_missing_textures`]) puts it; FO4's own screen keeps its vanilla files.
fn root_source_textures(nif: &mut NifFile, source_root: &Path, root: &str) {
    let rooted = |value: &mut NifValue| {
        let NifValue::String(path) = value else { return };
        let relative = path.trim_end_matches('\0').replace('\\', "/");
        let relative = relative.trim_start_matches('/');
        let relative = relative.get(..9).filter(|head| head.eq_ignore_ascii_case("textures/")).map_or(relative, |_| &relative[9..]);
        let shipped = |relative: &str| !relative.is_empty() && source_vfs::is_file(&source_root.join("textures").join(relative));
        let pc = conv_core::legacy_assets::pc_platform_path(relative);
        if let Some(relative) = [pc.as_ref(), relative].into_iter().find(|path| shipped(path)) {
            *path = format!("textures\\{}", conv_core::legacy_assets::rooted_relative_path(relative, "textures", root).replace('/', "\\"));
        }
    };
    for block in nif.blocks.iter_mut() {
        if block.type_name == "BSShaderTextureSet"
            && let Some(NifValue::Array(textures)) = block.get_field_mut("Textures")
        {
            textures.iter_mut().for_each(&rooted);
        }
        if block.type_name == "BSEffectShaderProperty" {
            for name in ["Source Texture", "Greyscale Texture"] {
                if let Some(value) = block.get_field_mut(name) {
                    rooted(value);
                }
            }
        }
    }
}

fn texture_set_paths(nif: &NifFile) -> Vec<String> {
    nif.blocks
        .iter()
        .filter(|block| block.type_name == "BSShaderTextureSet")
        .filter_map(|block| match block.get_field("Textures") {
            Some(NifValue::Array(textures)) => Some(textures),
            _ => None,
        })
        .flatten()
        .filter_map(|value| match value {
            NifValue::String(path) if !path.trim_end_matches('\0').is_empty() => Some(path.clone()),
            _ => None,
        })
        .collect()
}

/// FO4 streams a texture that only the player's 1st-person 3D draws at its smallest mips (vanilla's 1st-person Pip-Boy
/// names no texture its 3rd-person one lacks), so each 3rd-person texture takes the 1st-person mesh's copy of it: the
/// same file name in its own folder or below it (`pipboy3000\pc\english\`).
fn share_first_person_textures(nif: &mut NifFile, first_person: &[String]) {
    let normalized = |path: &str| {
        let path = path.trim_end_matches('\0').replace('/', "\\").to_ascii_lowercase();
        path.strip_prefix("textures\\").map(str::to_owned).unwrap_or(path)
    };
    for block in nif.blocks.iter_mut().filter(|block| block.type_name == "BSShaderTextureSet") {
        let Some(NifValue::Array(textures)) = block.get_field_mut("Textures") else { continue };
        for value in textures {
            let NifValue::String(path) = value else { continue };
            let own = normalized(path);
            let Some((folder, name)) = own.rsplit_once('\\') else { continue };
            let (folder, name) = (format!("{folder}\\"), format!("\\{name}"));
            if let Some(shared) = first_person.iter().find(|other| {
                let other = normalized(other);
                other.starts_with(&folder) && other.ends_with(&name)
            }) {
                *path = shared.clone();
            }
        }
    }
}

/// The fitted meshes are written after the asset phases, so a texture only they use is copied from
/// the source tree when the run did not convert it.
fn copy_missing_textures(nif: &NifFile, source_root: &Path, data: &Path, root: &str) -> usize {
    let mut copied = 0;
    // Lit shapes list theirs in a texture set; effect shaders (the glows and glare) hold their own.
    let paths = nif.blocks.iter().flat_map(|block| {
        let mut found: Vec<&NifValue> = match block.get_field("Textures") {
            Some(NifValue::Array(textures)) if block.type_name == "BSShaderTextureSet" => textures.iter().collect(),
            _ => Vec::new(),
        };
        if block.type_name == "BSEffectShaderProperty" {
            found.extend(["Source Texture", "Greyscale Texture"].into_iter().filter_map(|name| block.get_field(name)));
        }
        found
    });
    let own = format!("textures/{root}/{TEXTURE_DIR}");
    for texture in paths {
        let NifValue::String(path) = texture else { continue };
        let relative = path.trim_end_matches('\0').replace('\\', "/").to_ascii_lowercase();
        if relative.is_empty() {
            continue;
        }
        let relative = if relative.starts_with("textures/") { relative } else { format!("textures/{relative}") };
        // shortcut: only the Pip-Boy's own folder is declared to the sink; the hand and FX textures the
        // glove and glow shapes share come from the main conversion.
        let Some(source_relative) = relative.strip_prefix(&own) else { continue };
        let (from, to) = (source_root.join("textures").join(TEXTURE_DIR).join(source_relative), data.join(&relative));
        if source_vfs::is_file(&to) || !source_vfs::is_file(&from) {
            continue;
        }
        if to.parent().is_some_and(|parent| fs::create_dir_all(parent).is_ok()) && source_vfs::copy(&from, &to).is_ok() {
            copied += 1;
        }
    }
    copied
}

#[derive(Clone, Copy, Debug)]
pub struct PipboyForms {
    pub attach_point: u32,
    pub addon: u32,
    pub default_mod: u32,
    pub model_mod: u32,
    pub arm: Option<ArmForms>,
}

#[derive(Clone, Copy, Debug)]
pub struct ArmForms {
    pub actor_keyword: u32,
    pub race: u32,
}

pub(super) fn reference(plugin: &str, object_id: u32) -> Value {
    json!({"reference": {"plugin": plugin, "object_id": format!("{object_id:06X}")}})
}

pub(super) fn upsert(plugin: &Plugin, signature: &str, object_id: u32, eid: &str, fields: Value) -> Result<(), String> {
    let record = json!({"signature": signature, "form_id": format!("{object_id:06X}"), "form_version": 131, "eid": eid, "fields": fields});
    plugin.upsert_authoring_record(&record).map(drop).map_err(|error| format!("{eid}: {error}"))
}

fn model_name(game: Game) -> &'static str {
    if game == Game::Fo3 { "Pip-Boy 3000 (Fallout 3)" } else { "Pip-Boy 3000 (New Vegas)" }
}

/// With `arm_race` (Fallout 4's `HumanRaceSubGraphData`) the actor keyword and arm race are added too.
pub fn add_records(
    plugin: &Plugin,
    game: Game,
    meshes: &MeshReport,
    arm_race: Option<&Value>,
    converter_ids: &mut ConverterIds,
) -> Result<PipboyForms, String> {
    let name = plugin.name().to_owned();
    let prefix = tag(game).to_ascii_uppercase();
    // A re-run updates the records an earlier run added, matched by EditorID.
    let error = |error: esp_authoring_core::error::EspError| error.to_string();
    let local = plugin.masters().map_err(error)?.len() as u32;
    let search = SearchOptions { signatures: ["KYWD", "ARMA", "OMOD", "COBJ", "RACE"].map(String::from).to_vec(), ..Default::default() };
    let existing: HashMap<String, u32> = plugin
        .search_records(&format!("{prefix}_*PipboyModel*"), &search)
        .map_err(error)?
        .into_iter()
        .filter(|hit| hit.form_id >> 24 == local)
        .filter_map(|hit| Some((hit.editor_id?, hit.form_id & 0x00FF_FFFF)))
        .collect();
    let mut ids = WindowIds::after_run(plugin.handle(), converter_ids, &name)?;
    let mut id = |eid: &str, kind: &str, identity: &str| match existing.get(&format!("{prefix}_{eid}")) {
        Some(&object_id) => Ok(object_id),
        None => ids.take_keyed(converter_ids, &ConverterKey::new(kind, identity)),
    };
    let forms = PipboyForms {
        attach_point: id("ap_PipboyModel", "KYWD.pipboy", "ap_PipboyModel")?,
        addon: id("PipboyModelAA", "ARMA.pipboy", "PipboyModelAA")?,
        default_mod: id("mod_PipboyModel_MarkIV", "OMOD.pipboy", "MarkIV")?,
        model_mod: id("mod_PipboyModel_3000", "OMOD.pipboy", "3000")?,
        arm: None,
    };
    let default_recipe = id("co_PipboyModel_MarkIV", "COBJ.pipboy", "MarkIV")?;
    let model_recipe = id("co_PipboyModel_3000", "COBJ.pipboy", "3000")?;
    let arm = match arm_race {
        Some(_) => Some(ArmForms {
            actor_keyword: id("kw_PipboyModelAnims", "KYWD.pipboy", "kw_PipboyModelAnims")?,
            race: id("PipboyModelArmRace", "RACE.pipboy", "PipboyModelArmRace")?,
        }),
        None => None,
    };
    let forms = PipboyForms { arm, ..forms };
    let fo4 = |object_id: u32| reference("Fallout4.esm", object_id);
    let own = |object_id: u32| reference(&name, object_id);
    let white = json!({"ColorRed": 255, "ColorGreen": 255, "ColorBlue": 255});
    upsert(plugin, "KYWD", forms.attach_point, &format!("{prefix}_ap_PipboyModel"), json!([{"CNAM": white}, {"Type": "AttachPoint"}, {"Name": "Model"}]))?;
    // Vanilla PipboyAA (01ED3D) with the fitted meshes: slot 60, HumanRace and its two extra races.
    upsert(plugin, "ARMA", forms.addon, &format!("{prefix}_PipboyModelAA"), json!([
        {"BipedBodyTemplate": ["60Pipboy"]},
        {"RNAM": fo4(0x013746)},
        {"Data": {"MalePriority": 40, "FemalePriority": 40, "WeightSliderMale": [], "WeightSliderFemale": [], "UnknownByte5": 0, "UnknownByte6": 0, "DetectionSoundValue": 0, "UnknownByte8": 0, "WeaponAdjust": 0.0}},
        {"BipedModels": [{"MOD2": meshes.third_person}]},
        {"1stPersons": [{"MOD4": meshes.first_person}]},
        {"MODL": fo4(0x0EAFB6)},
        {"MODL": fo4(0x0E8D09)},
    ]))?;
    let model_mod = |label: &str, description: &str, addon_index: bool| {
        let mut data = json!({"FormType": ARMO_FORM_TYPE, "AttachPoint": own(forms.attach_point), "Items": [{}]});
        if addon_index {
            let mut properties = vec![json!({"Property": 7, "Value1": 1})];
            if let Some(arm) = forms.arm {
                // 3 Keywords ADD: a raw FormID, as vanilla stores it.
                properties.push(json!({"ValueType": 4, "FunctionType": 2, "Property": 3, "Value1": (local << 24) | arm.actor_keyword, "Value2": 440}));
            }
            data["Properties"] = Value::Array(properties);
        }
        json!([{"Name": label}, {"Description": description}, {"Data": data}, {"TargetOMODKeywords": [reference("Fallout4.esm", CC_MA_PIPBOY)]}])
    };
    upsert(plugin, "OMOD", forms.default_mod, &format!("{prefix}_mod_PipboyModel_MarkIV"),
        model_mod("Pip-Boy 3000 Mark IV", "The RobCo Pip-Boy 3000 Mark IV issued to Vault 111.", false))?;
    let source_description = if game == Game::Fo3 { "The RobCo Pip-Boy 3000 of Vault 101." } else { "The RobCo Pip-Boy 3000 the Courier wears." };
    upsert(plugin, "OMOD", forms.model_mod, &format!("{prefix}_mod_PipboyModel_3000"), model_mod(model_name(game), source_description, true))?;
    for (recipe, created, eid) in [(default_recipe, forms.default_mod, "MarkIV"), (model_recipe, forms.model_mod, "3000")] {
        upsert(plugin, "COBJ", recipe, &format!("{prefix}_co_PipboyModel_{eid}"),
            json!([{"Description": ""}, {"CreatedObject": own(created)}, {"Data": {"CreatedObjectCount": 1}}]))?;
    }
    if let (Some(arm), Some(template)) = (forms.arm, arm_race) {
        upsert(plugin, "KYWD", arm.actor_keyword, &format!("{prefix}_kw_PipboyModelAnims"), json!([]))?;
        let folder = clip_folder(tag(game));
        let paths = [folder.as_str(), r"Actors\Character\_1stPerson\Animations\Pipboy", r"Actors\Character\_1stPerson\Animations\Common"];
        upsert(plugin, "RACE", arm.race, &format!("{prefix}_PipboyModelArmRace"), Value::Array(additive_race_fields(template, own(arm.actor_keyword), &paths)))?;
    }
    fit_worn_pipboys(plugin, game, meshes)?;
    Ok(forms)
}

/// The plain converted meshes hang on `Bip01 L ForeTwist`, which no FO4 skeleton has, so they lay at the wearer's feet.
/// The 1st-person mesh goes on too: without one FO4 draws the 3rd-person mesh there, which sits low and small in the
/// Pip-Boy menu's view (the source opening puts its own Pip-Boy on the player).
fn fit_worn_pipboys(plugin: &Plugin, game: Game, meshes: &MeshReport) -> Result<(), String> {
    let error = |error: esp_authoring_core::error::EspError| error.to_string();
    let local = plugin.masters().map_err(error)?.len() as u32;
    let folder = format!("{}\\pipboy3000\\", tag(game));
    let search = SearchOptions { signatures: vec!["ARMA".into()], ..Default::default() };
    for hit in plugin.search_records("*", &search).map_err(error)?.into_iter().filter(|hit| hit.form_id >> 24 == local) {
        let Some(mut arma) = plugin.read_authoring_record(hit.form_id, false).map_err(error)? else { continue };
        let Some(fields) = arma["fields"].as_array_mut() else { continue };
        let Some(at) = fields.iter().position(|field| field.get("BipedModels").is_some()) else { continue };
        if !fields[at]["BipedModels"][0]["MOD2"].as_str().is_some_and(|model| model.to_ascii_lowercase().starts_with(&folder)) {
            continue;
        }
        fields[at] = json!({"BipedModels": [{"MOD2": meshes.third_person}]});
        let first_person = json!({"1stPersons": [{"MOD4": meshes.first_person}]});
        match fields.iter().position(|field| field.get("1stPersons").is_some()) {
            Some(existing) => fields[existing] = first_person,
            None => fields.insert(at + 1, first_person),
        }
        arma["signature"] = json!("ARMA");
        plugin.upsert_authoring_record(&arma).map_err(error)?;
    }
    Ok(())
}

pub fn catalog(plugin: &str, game: Game, forms: &PipboyForms) -> Value {
    let key = |object_id: u32| format!("{object_id:06X}:{plugin}");
    let mut value = json!({
        "slot": key(forms.attach_point),
        "models": [{
            "id": format!("{}.pipboy3000", tag(game)),
            "name": model_name(game),
            "addon": key(forms.addon),
            "omod": key(forms.model_mod),
            "style": tag(game),
        }],
    });
    if let Some(arm) = forms.arm {
        value["models"][0]["actorKeyword"] = json!(key(arm.actor_keyword));
    }
    value
}

pub(super) fn target_file(env: &PostEnv, relative: &str) -> Option<PathBuf> {
    env.target_asset_store
        .and_then(|store| store.resolve(relative))
        .or_else(|| env.ctx.target_extracted_dir.as_ref().map(|dir| dir.join(relative)).filter(|path| source_vfs::is_file(&path)))
}

/// Saves to a temp sibling and renames it over `path` once the handle is closed: a plugin over the
/// loader's mmap threshold stays mapped while open, and Windows denies replacing a mapped file.
fn add_records_to_written_plugin(
    path: &Path,
    game: Game,
    meshes: &MeshReport,
    arm_race: Option<&Value>,
    converter_ids: &mut ConverterIds,
) -> UnifiedResult<PipboyForms> {
    edit_written_plugin(path, |plugin| add_records(plugin, game, meshes, arm_race, converter_ids))
}

/// Returns Fallout 4's `HumanRaceSubGraphData` for the arm race, or `None` (logged) to keep FO4's arm clips.
fn stage_arm_clips(env: &PostEnv, game: Game, source_root: &Path) -> Option<Value> {
    let keep_fo4 = |why: String| {
        log(env, LogLevel::Warn, &format!("Legacy Pip-Boy keeps Fallout 4's arm animations: {why}"));
        None
    };
    let Some(target_root) = env.target_asset_store.map(|store| store.data_root()).or_else(|| env.ctx.target_extracted_dir.clone()) else {
        return keep_fo4("the Fallout 4 assets are not available".into());
    };
    let Some(fallout4) = env.ctx.target_data_dir.as_ref().map(|dir| dir.join("Fallout4.esm")) else {
        return keep_fo4("the Fallout 4 Data directory is unknown".into());
    };
    let template = match Plugin::load(&fallout4, &LoadOptions { game: Some("fo4".into()), lazy_index: true, ..Default::default() })
        .and_then(|plugin| plugin.read_authoring_record(HUMAN_RACE_SUBGRAPH_DATA, false))
    {
        Ok(Some(template)) => template,
        Ok(None) => return keep_fo4("Fallout4.esm has no HumanRaceSubGraphData (166729)".into()),
        Err(error) => return keep_fo4(error.to_string()),
    };
    let meshes = env.ctx.mod_path.join("data/meshes");
    match stage_pipboy_arm_clips(&[source_root.to_path_buf()], &target_root, &meshes, &clip_folder(tag(game))) {
        Ok(clips) => {
            log(env, LogLevel::Info, &format!("Legacy Pip-Boy arm clips: {}", clips.join(", ")));
            Some(template)
        }
        Err(error) => keep_fo4(error.to_string()),
    }
}

pub(crate) fn edit_written_plugin<T>(path: &Path, edit: impl FnOnce(&Plugin) -> Result<T, String>) -> UnifiedResult<T> {
    let temp = TempPlugin::create_beside(path)?;
    let out = {
        let mut plugin = Plugin::load(path, &LoadOptions { game: Some("fo4".into()), ..Default::default() }).map_err(native)?;
        let out = edit(&plugin).map_err(native)?;
        plugin.save(Some(&temp.path)).map_err(native)?;
        out
    };
    replace_plugin_with_localized_sidecars(&temp.path, path).map_err(native)?;
    Ok(out)
}

pub fn convert_legacy_pipboy(env: &PostEnv) -> UnifiedResult<usize> {
    let game = env.request.source_game;
    if !matches!(game, Game::Fnv | Game::Fo3) || env.request.target_game != Game::Fo4 {
        return Ok(0);
    }
    let skip = |why: &str| {
        log(env, LogLevel::Warn, &format!("Legacy Pip-Boy skipped: {why}"));
        Ok(0)
    };
    let Some(source_root) = env.ctx.source_data_dir.clone().filter(|root| source_vfs::is_file(&root.join("meshes/pipboy3000/pipboyarm.nif"))) else {
        return skip("the source data has no meshes/pipboy3000/pipboyarm.nif");
    };
    let fo4 = [FO4_SKELETON_1ST, FO4_SKELETON_3RD, FO4_PIPBOY_1ST, FO4_PIPBOY_3RD].map(|relative| target_file(env, relative));
    let [Some(fo4_skeleton_1st), Some(fo4_skeleton_3rd), Some(fo4_pipboy_1st), Some(fo4_pipboy_3rd)] = fo4 else {
        return skip("the Fallout 4 skeletons or Pip-Boy meshes are not available");
    };
    let [Some(male), Some(female)] = FO4_BODIES.map(|relative| target_file(env, relative)) else {
        return skip("the Fallout 4 bodies are not available");
    };
    let translation_maps = crate::unified::record::track::native_translation_maps_dir().ok();
    let inputs = MeshInputs { source_root, fo4_skeleton_1st, fo4_skeleton_3rd, fo4_pipboy_1st, fo4_pipboy_3rd, fo4_bodies: [male, female], translation_maps };
    let meshes = build_meshes(&inputs, game, &env.ctx.mod_path.join("data")).map_err(native)?;
    let path = env.ctx.mod_path.join(&env.ctx.output_plugin_name);
    let arm_race = stage_arm_clips(env, game, &inputs.source_root);
    let forms = env.with_converter_ids(|ids| add_records_to_written_plugin(&path, game, &meshes, arm_race.as_ref(), ids))?;
    let catalog_path = env.ctx.mod_path.join(CATALOG_ROOT).join(format!("{}.json", env.ctx.output_plugin_name));
    fs::create_dir_all(catalog_path.parent().unwrap_or(Path::new("."))).map_err(native)?;
    let text = serde_json::to_string_pretty(&catalog(&env.ctx.output_plugin_name, game, &forms)).map_err(native)?;
    fs::write(&catalog_path, text + "\n").map_err(native)?;
    let fit = &meshes.fits[0];
    let [before, after] = meshes.fits[1].arm_clearance.unwrap_or_default();
    log(env, LogLevel::Info, &format!(
        "Legacy Pip-Boy: {} registered (forearm roll {:.1} deg, scale {:.3}, glove shapes {}, {} texture(s) copied; 3rd person clears the forearm by {after:.2}, was {before:.2})",
        model_name(game), fit.roll_degrees, fit.reanchor.map_or(1.0, |t| t.scale), fit.glove_shapes, meshes.copied_textures
    ));
    Ok(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::converter_ids::{Registry, RegistryEntry};
    use std::sync::Arc;

    fn extracted(var: &str) -> Option<PathBuf> {
        std::env::var_os(var).map(PathBuf::from).filter(|path| source_vfs::is_dir(&path))
    }

    /// Builds a small FO4 plugin with the records and (when the extracted games are set) the meshes;
    /// with `PIPBOY_STAGE_DIR` set the result is left there for `modkit esp check-errors`.
    #[test]
    fn stages_the_fnv_pipboy_model() {
        let keep = std::env::var_os("PIPBOY_STAGE_DIR").map(PathBuf::from);
        let temp = tempfile::tempdir().unwrap();
        let root = keep.clone().unwrap_or_else(|| temp.path().to_path_buf());
        fs::create_dir_all(root.join("data")).unwrap();
        let mut meshes = MeshReport { first_person: "fnv\\pipboy3000fo4\\PipBoy3000_1.nif".into(), third_person: "fnv\\pipboy3000fo4\\PipBoy3000.nif".into(), ..Default::default() };
        if let (Some(fnv), Some(fo4)) = (extracted("FONV_EXTRACTED_DIR"), extracted("FO4_EXTRACTED_DIR")) {
            let inputs = MeshInputs {
                source_root: fnv,
                fo4_skeleton_1st: fo4.join(FO4_SKELETON_1ST),
                fo4_skeleton_3rd: fo4.join(FO4_SKELETON_3RD),
                fo4_pipboy_1st: fo4.join(FO4_PIPBOY_1ST),
                fo4_pipboy_3rd: fo4.join(FO4_PIPBOY_3RD),
                fo4_bodies: FO4_BODIES.map(|relative| fo4.join(relative)),
                translation_maps: Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../conversion/src/embedded/translation_maps")),
            };
            meshes = build_meshes(&inputs, Game::Fnv, &root.join("data")).unwrap();
            assert!(root.join("data/meshes/fnv").join(MESH_DIR).join("PipBoy3000_1.nif").is_file());
            assert!(meshes.fits.iter().all(|fit| fit.screen_wired));
            assert!(meshes.fits[0].glove_shapes > 0);
            assert!(meshes.fits[1].arm_clearance.is_some_and(|[_, after]| after > 0.0), "{:?}", meshes.fits[1].arm_clearance);
            let textures = |name: &str| texture_set_paths(&load(&root.join("data/meshes/fnv").join(MESH_DIR).join(name)).unwrap());
            let third = textures("PipBoy3000.nif");
            let device: Vec<String> = textures("PipBoy3000_1.nif").into_iter().filter(|path| path.to_ascii_lowercase().contains("pipboyarm01")).collect();
            assert!(!device.is_empty() && device.iter().all(|path| third.contains(path)), "{device:?} vs {third:?}");
            for name in ["PipBoy3000_1.nif", "PipBoy3000.nif"] {
                let nif = load(&root.join("data/meshes/fnv").join(MESH_DIR).join(name)).unwrap();
                let shape = (0..nif.blocks.len())
                    .find(|&id| matches!(nif.blocks[id].get_field("Name"), Some(NifValue::String(n)) if n.starts_with("ScreenGlowEffect01:")))
                    .unwrap_or_else(|| panic!("{name} has no screen glow"));
                let shader = nif.ref_index(shape, "Shader Property").unwrap();
                assert_eq!(nif.ref_index(shader, "Controller"), None, "{name}: the glow keeps no fade controller");
                let to_root = nif_core_native::legacy_pipboy::inverse(&nif_core_native::operations::nif_file_ext::Transform::from_block(&nif.blocks[0]))
                    .compose(&nif.world_transform(shape));
                let points = nif_core_native::operations::access::vertex_positions(&nif.blocks[shape]).unwrap();
                let centre: [f64; 3] = std::array::from_fn(|k| points.iter().map(|p| to_root.apply(p.map(f64::from))[k]).sum::<f64>() / points.len() as f64);
                let screen = nif_core_native::legacy_pipboy::screen_frame(&nif, "Screen:0").unwrap().centre;
                let apart = (0..3).map(|k| (centre[k] - screen[k]).powi(2)).sum::<f64>().sqrt();
                assert!(apart < 1.5, "{name}: the glow sits {apart} off the screen");
            }
        }
        let stage = |dir: &Path| {
            let mut plugin = Plugin::new("PipboyStage.esp", "fo4").unwrap();
            plugin.add_master("Fallout4.esm", 0).unwrap();
            upsert(&plugin, "KYWD", 0x000900, "ExistingKeyword", json!([{"Type": "AttachPoint"}])).unwrap();
            for (id, eid, model) in [(0x901, "WornPipBoy", "FNV\\PipBoy3000\\PipBoyArmNPC.NIF"), (0x902, "OtherAddon", "fnv\\armor\\x.nif")] {
                upsert(&plugin, "ARMA", id, eid, json!([{"BipedBodyTemplate": ["60Pipboy"]}, {"BipedModels": [{"MOD2": model, "MOD3": model}]}])).unwrap();
            }
            fs::create_dir_all(dir).unwrap();
            plugin.save(Some(&dir.join("PipboyStage.esp"))).unwrap()
        };
        // PIPBOY_PLUGIN_COPY: a copy of a written regen plugin (over the mmap threshold) to add to in place.
        let copy = std::env::var_os("PIPBOY_PLUGIN_COPY").map(PathBuf::from);
        let path = copy.clone().unwrap_or_else(|| stage(&root));
        let shipped = RegistryEntry { key: ConverterKey::new("OMOD.pipboy", "3000"), plugin: "PipboyStage.esp".into(), object_id: 0xFF_F000 };
        let registry = Arc::new(if copy.is_none() { Registry::from_entries(vec![shipped]).unwrap() } else { Registry::default() });
        let mut ids = ConverterIds::new(registry.clone());
        let race = json!({"fields": [
            {"FULL": "Human"},
            {"BipedBodyTemplate": ["60Pipboy"]},
            {"STKD": reference("Fallout4.esm", 0x0C2022)},
            {"BehaviourGraph": r"Actors\Character\Behaviors\Furniture.hkx"},
            {"Path": r"Actors\Character\Animations"},
            {"SRAF": {"Role": "Furniture", "Perspective": "3rd"}},
        ]});
        let forms = add_records_to_written_plugin(&path, Game::Fnv, &meshes, Some(&race), &mut ids).unwrap();
        if copy.is_none() {
            assert_eq!(forms.model_mod, 0xFF_F000, "a shipped key keeps its registry id");
            assert_eq!(forms.attach_point, 0xFF_EFFF, "new keys go top-down below the registry");
            let second = add_records_to_written_plugin(&stage(&root.join("second")), Game::Fnv, &meshes, Some(&race), &mut ConverterIds::new(registry)).unwrap();
            assert_eq!(format!("{second:?}"), format!("{forms:?}"), "a second run takes the same ids");
        }
        let count = || Plugin::load(&path, &LoadOptions { game: Some("fo4".into()), ..Default::default() }).unwrap().records().unwrap().len();
        let before = count();
        let again = add_records_to_written_plugin(&path, Game::Fnv, &meshes, Some(&race), &mut ids).unwrap();
        assert_eq!(format!("{again:?}"), format!("{forms:?}"), "a re-run updates the same records");
        assert_eq!(count(), before);
        let reloaded = Plugin::load(&path, &LoadOptions { game: Some("fo4".into()), ..Default::default() }).unwrap();
        let omod = reloaded.read_authoring_record(forms.model_mod, false).unwrap().expect("model OMOD");
        let text = omod.to_string();
        assert!(text.contains("\"Property\":7"), "{text}");
        assert!(text.contains(&format!("{:06X}", forms.attach_point)), "{text}");
        let arm = forms.arm.expect("arm records");
        assert!(text.contains("\"Property\":3") && text.contains(&format!(r#""Value1":{}"#, 0x0100_0000 | arm.actor_keyword)), "{text}");
        let race = reloaded.read_authoring_record(arm.race, false).unwrap().expect("arm RACE").to_string();
        assert!(race.contains(r"fnv\\Actors\\Character\\_1stPerson\\Animations\\Pipboy") && race.contains(&format!("{:06X}", arm.actor_keyword)), "{race}");
        let arma = reloaded.read_authoring_record(forms.addon, false).unwrap().expect("ARMA").to_string();
        assert!(arma.contains("PipBoy3000_1.nif") && arma.contains("60Pipboy"), "{arma}");
        if copy.is_none() {
            let worn = |id: u32| reloaded.read_authoring_record(0x0100_0000 | id, false).unwrap().expect("worn ARMA").to_string();
            assert!(worn(0x901).contains("pipboy3000fo4") && !worn(0x901).contains("MOD3"), "{}", worn(0x901));
            assert!(worn(0x901).contains("PipBoy3000_1.nif"), "{}", worn(0x901));
            assert!(worn(0x902).contains("x.nif") && worn(0x902).contains("MOD3"));
        }
        let value = catalog("PipboyStage.esp", Game::Fnv, &forms);
        assert_eq!(value["models"][0]["style"], "fnv");
        assert_eq!(value["models"][0]["actorKeyword"], format!("{:06X}:PipboyStage.esp", arm.actor_keyword));
        assert_eq!(value["slot"], format!("{:06X}:PipboyStage.esp", forms.attach_point));
        fs::write(root.join("PipboyStage.esp.json"), serde_json::to_string_pretty(&value).unwrap()).unwrap();
    }

    #[test]
    fn pipboy_textures_the_source_ships_take_the_game_root() {
        let source = tempfile::tempdir().unwrap();
        fs::create_dir_all(source.path().join("textures/pipboy3000")).unwrap();
        fs::write(source.path().join("textures/pipboy3000/pipboy3000.dds"), b"dds").unwrap();
        let mut nif = NifFile::default();
        let set = nif.add_block("BSShaderTextureSet", None);
        nif.blocks[set].set_field("Textures", NifValue::Array(vec![
            NifValue::String("textures\\pipboy3000\\pipboy3000.dds".into()),
            NifValue::String("textures\\interface\\pipboy\\screen_d.dds".into()),
        ]));
        root_source_textures(&mut nif, source.path(), "fo3");
        let Some(NifValue::Array(textures)) = nif.blocks[set].get_field("Textures") else { panic!() };
        assert_eq!(textures[0], NifValue::String("textures\\fo3\\pipboy3000\\pipboy3000.dds".into()));
        assert_eq!(textures[1], NifValue::String("textures\\interface\\pipboy\\screen_d.dds".into()), "FO4's own screen stays vanilla");
        let data = tempfile::tempdir().unwrap();
        assert_eq!(copy_missing_textures(&nif, source.path(), data.path(), "fo3"), 1);
        assert!(data.path().join("textures/fo3/pipboy3000/pipboy3000.dds").is_file());
    }

    #[test]
    fn third_person_pipboy_draws_the_first_person_textures() {
        let set = |nif: &mut NifFile, paths: &[&str]| {
            let block = nif.add_block("BSShaderTextureSet", None);
            nif.blocks[block].set_field("Textures", NifValue::Array(paths.iter().map(|path| NifValue::String((*path).into())).collect()));
            block
        };
        let mut first = NifFile::default();
        set(&mut first, &[r"textures\fo3\pipboy3000\pc\english\PipBoyArm01.dds", r"textures\fo3\pipboy3000\pc\PipBoyArm01_n.dds", ""]);
        let mut third = NifFile::default();
        let device = set(&mut third, &[r"textures\fo3\pipboy3000\PipBoyArm01.dds", "fo3/pipboy3000/PipBoyArm01_n.dds", ""]);
        let other = set(&mut third, &[r"textures\fo3\clutter\PipBoyArm01.dds"]);
        share_first_person_textures(&mut third, &texture_set_paths(&first));
        let paths = |block: usize| match third.blocks[block].get_field("Textures") {
            Some(NifValue::Array(textures)) => textures.clone(),
            _ => panic!(),
        };
        assert_eq!(paths(device), [
            NifValue::String(r"textures\fo3\pipboy3000\pc\english\PipBoyArm01.dds".into()),
            NifValue::String(r"textures\fo3\pipboy3000\pc\PipBoyArm01_n.dds".into()),
            NifValue::String(String::new()),
        ]);
        assert_eq!(paths(other), [NifValue::String(r"textures\fo3\clutter\PipBoyArm01.dds".into())], "another folder's file of that name stays");
    }
}
