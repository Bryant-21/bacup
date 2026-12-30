//! fo76:fo4: first-person arms for the converted humanoid races that have none (the scorched, the Lost, ...). A race's
//! skin add-on covering the body or hands with a 3rd-person model but no `MOD4`/`MOD5` gets the arms cut from that
//! model (`nif_core::skin::first_person_arms`) under [`MESH_DIR`], and the add-on names them in `MOD4`/`MOD5`; the
//! engine draws them in first person with no other record. Only arms bound like the human ones are cut: creatures
//! sharing the bone names (super mutants) keep their own rig.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use conversion_native::game::Game;
use esp_authoring_core::plugin_api::{Plugin, SearchOptions};
use nif_core_native::model::NifFile;
use nif_core_native::skin::first_person_arms::{ArmPart, Side, first_person_arms, is_human_arm};
use serde_json::{Value, json};

use super::catalogs::{log, native};
use super::legacy_pipboy::{edit_written_plugin, target_file};
use super::table::PostEnv;
use crate::api::LogLevel;
use crate::unified::error::UnifiedResult;

/// Meshes-relative folder of the generated arms; each sits at the path of the model it was cut from.
pub const MESH_DIR: &str = "FirstPersonArms";
const REFERENCE_MALE: &str = "meshes/actors/character/characterassets/1stpersonmalehands.nif";
const REFERENCE_FEMALE: &str = "meshes/actors/character/characterassets/1stpersonfemalehands.nif";
const FIRST_PERSON_SLOTS: [&str; 3] = ["33BODY", "34LHand", "35RHand"];
const BOTH: &[Side] = &[Side::Left, Side::Right];

/// Generated arms of one 3rd-person model, or why there are none.
type Cut = Result<String, String>;

pub fn generate_first_person_arms(env: &PostEnv) -> UnifiedResult<()> {
    if (env.request.source_game, env.request.target_game) != (Game::Fo76, Game::Fo4) {
        return Ok(());
    }
    let [Some(male), Some(female)] = [REFERENCE_MALE, REFERENCE_FEMALE].map(|relative| target_file(env, relative)) else {
        log(env, LogLevel::Warn, "First-person arms skipped: the Fallout 4 first-person hands are not available");
        return Ok(());
    };
    let references = [NifFile::load(male).map_err(native)?, NifFile::load(female).map_err(native)?];
    let data = env.ctx.mod_path.join("data");
    let path = env.ctx.mod_path.join(&env.ctx.output_plugin_name);
    let lines = edit_written_plugin(&path, |plugin| add_arms(plugin, &data, &references))?;
    for (level, line) in lines {
        log(env, level, &line);
    }
    Ok(())
}

/// Load-order form id of an authoring `{plugin, object_id}` reference into `plugin` or one of its masters.
fn form_id(plugin: &Plugin, masters: &[String], reference: &Value) -> Option<u32> {
    let name = reference["reference"]["plugin"].as_str()?;
    let object_id = u32::from_str_radix(reference["reference"]["object_id"].as_str()?, 16).ok()?;
    let index = if name.eq_ignore_ascii_case(plugin.name()) { masters.len() } else { masters.iter().position(|m| m.eq_ignore_ascii_case(name))? };
    Some((index as u32) << 24 | object_id)
}

fn fields<'a>(record: &'a Value, key: &'a str) -> impl Iterator<Item = &'a Value> + 'a {
    record["fields"].as_array().into_iter().flatten().filter_map(move |field| field.get(key))
}

/// Cuts `model`'s arms into `data/Meshes/MESH_DIR/<model>` (once per model); the `MOD4`/`MOD5` path, or why not.
fn cut(data: &Path, model: &str, reference: &NifFile, cuts: &mut HashMap<String, Cut>) -> Cut {
    let key = model.to_ascii_lowercase().replace('/', "\\");
    if let Some(done) = cuts.get(&key) {
        return done.clone();
    }
    let relative = format!("{MESH_DIR}\\{}", model.trim_start_matches(['\\', '/']));
    let source = data.join("Meshes").join(model.replace('\\', "/"));
    let result = (|| {
        let nif = NifFile::load(&source).map_err(|_| "the converted model is not loose in the mod".to_string())?;
        let part = [ArmPart { nif: &nif, shape: None, sides: BOTH }];
        if !is_human_arm(&part, reference) {
            return Err("not bound to the human arm".into());
        }
        let stem = Path::new(&source).file_stem().map_or_else(String::new, |s| s.to_string_lossy().into_owned());
        let (mut arms, _) = first_person_arms(&format!("{stem}_1stPerson"), &part)?;
        let out = data.join("Meshes").join(relative.replace('\\', "/"));
        crate::util::named_fs::create_dir_all(out.parent().unwrap_or(data)).map_err(|e| e.to_string())?;
        arms.save(Some(out)).map_err(|e| e.to_string())?;
        Ok(relative)
    })();
    cuts.insert(key, result.clone());
    result
}

/// `{"1stPersons": [{MOD4, MOD5}]}` after the add-on's biped models.
fn add_first_person_models(record: &mut Value, male: &str, female: &str) {
    let Some(list) = record["fields"].as_array_mut() else { return };
    let at = list.iter().position(|f| f.get("BipedModels").is_some()).map_or(list.len(), |i| i + 1);
    list.insert(at, json!({ "1stPersons": [{ "MOD4": male, "MOD5": female }] }));
}

/// Every race of `plugin` whose skin add-ons lack first-person models gets them; returns the log lines.
fn add_arms(plugin: &Plugin, data: &Path, references: &[NifFile; 2]) -> Result<Vec<(LogLevel, String)>, String> {
    let error = |e: esp_authoring_core::error::EspError| e.to_string();
    let masters = plugin.masters().map_err(error)?;
    let own = (masters.len() as u32) << 24;
    let read = |form_id: u32| plugin.read_authoring_record(form_id, false).map_err(error);
    let races = plugin.search_records("*", &SearchOptions { signatures: vec!["RACE".into()], ..Default::default() }).map_err(error)?;
    let mut cuts: HashMap<String, Cut> = HashMap::new();
    let mut done: HashSet<u32> = HashSet::new();
    let mut lines = Vec::new();
    let (mut armed, mut skipped) = (Vec::new(), Vec::new());
    for race in races {
        let Some(record) = read(race.form_id)? else { continue };
        let Some(skin) = fields(&record, "Skin").next().and_then(|r| form_id(plugin, &masters, r)).filter(|id| id & 0xFF00_0000 == own) else { continue };
        let Some(skin) = read(skin)? else { continue };
        let race_name = race.editor_id.clone().unwrap_or_else(|| format!("{:06X}", race.form_id & 0xFF_FFFF));
        let mut race_cuts = Vec::new();
        for addon in fields(&skin, "ArmorAddon").filter_map(|r| form_id(plugin, &masters, r)).filter(|id| id & 0xFF00_0000 == own) {
            if done.contains(&addon) {
                continue;
            }
            let Some(mut arma) = read(addon)? else { continue };
            let slots: Vec<&str> = fields(&arma, "BipedBodyTemplate").flat_map(|v| v.as_array().into_iter().flatten()).filter_map(Value::as_str).collect();
            if fields(&arma, "1stPersons").next().is_some() || !slots.iter().any(|s| FIRST_PERSON_SLOTS.contains(s)) {
                continue;
            }
            let models = fields(&arma, "BipedModels").next().and_then(|m| m.as_array()).and_then(|m| m.first()).cloned().unwrap_or_default();
            let model = |key: &str| models.get(key).and_then(Value::as_str).filter(|p| p.to_ascii_lowercase().ends_with(".nif")).map(str::to_string);
            let Some(male_model) = model("MOD2").or_else(|| model("MOD3")) else { continue };
            done.insert(addon);
            let eid = arma["eid"].as_str().unwrap_or("?").to_string();
            let male = cut(data, &male_model, &references[0], &mut cuts).map_err(|why| format!("{male_model}: {why}"));
            // No female model: women wear the male one in 3rd person, so they get its arms too.
            let female = match model("MOD3") {
                Some(m) => cut(data, &m, &references[1], &mut cuts).map_err(|why| format!("{m}: {why}")),
                None => male.clone(),
            };
            match (male, female) {
                (Ok(m), Ok(f)) => {
                    add_first_person_models(&mut arma, &m, &f);
                    arma["signature"] = json!("ARMA");
                    plugin.upsert_authoring_record(&arma).map_err(error)?;
                    race_cuts.push(eid);
                }
                (Err(why), _) | (_, Err(why)) => skipped.push(format!("{race_name} {eid} ({why})")),
            }
        }
        if !race_cuts.is_empty() {
            armed.push(format!("{race_name} ({})", race_cuts.join(", ")));
        }
    }
    lines.push((LogLevel::Info, format!("First-person arms: {} race(s): {}", armed.len(), armed.join("; "))));
    if !skipped.is_empty() {
        lines.push((LogLevel::Info, format!("First-person arms skipped for {} add-on(s): {}", skipped.len(), skipped.join("; "))));
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_person_models_follow_the_biped_models() {
        let mut arma = json!({ "fields": [{ "RNAM": 1 }, { "BipedModels": [{ "MOD2": "a.nif" }] }, { "MODL": 2 }] });
        add_first_person_models(&mut arma, "FirstPersonArms\\a.nif", "FirstPersonArms\\b.nif");
        assert_eq!(arma["fields"][2], json!({ "1stPersons": [{ "MOD4": "FirstPersonArms\\a.nif", "MOD5": "FirstPersonArms\\b.nif" }] }));
        assert_eq!(arma["fields"][3], json!({ "MODL": 2 }));
    }

    /// With `FO76_ARMS_DATA` (a converted mod's data folder) and `FO4_EXTRACTED_DIR` set: the scorched hands are cut and
    /// written; `FO76_ARMS_DATA` keeps the result.
    #[test]
    fn cuts_the_scorched_hands() {
        let (Some(data), Some(fo4)) = (std::env::var_os("FO76_ARMS_DATA"), std::env::var_os("FO4_EXTRACTED_DIR")) else { return };
        let reference = NifFile::load(Path::new(&fo4).join(REFERENCE_MALE)).unwrap();
        let mut cuts = HashMap::new();
        for model in ["actors\\scorched\\characterassets\\BaseMaleBodyScorched_Hands.nif", "Actors\\Scorched\\CharacterAssets\\BaseMaleBodyScorched.nif"] {
            println!("{model}: {:?}", cut(Path::new(&data), model, &reference, &mut cuts));
        }
        assert!(cuts.values().any(Result::is_ok));
    }

    /// With `FO76_ARMS_PLUGIN` (a copy of a converted plugin: it is rewritten), `FO76_ARMS_DATA` and
    /// `FO4_EXTRACTED_DIR` set: prints which races get arms and which add-ons are skipped.
    #[test]
    fn arms_the_races_of_a_converted_plugin() {
        let (Some(path), Some(data), Some(fo4)) =
            (std::env::var_os("FO76_ARMS_PLUGIN"), std::env::var_os("FO76_ARMS_DATA"), std::env::var_os("FO4_EXTRACTED_DIR"))
        else {
            return;
        };
        let references = [REFERENCE_MALE, REFERENCE_FEMALE].map(|r| NifFile::load(Path::new(&fo4).join(r)).unwrap());
        let lines = edit_written_plugin(Path::new(&path), |plugin| add_arms(plugin, Path::new(&data), &references)).unwrap();
        for (_, line) in lines {
            println!("{line}");
        }
    }
}
