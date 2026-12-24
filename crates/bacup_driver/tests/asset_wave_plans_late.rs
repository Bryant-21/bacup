//! Golden `wave_plans/*` for the last two asset waves, driven through all four waves per case.

mod unified_common;
mod retired_convert;

use std::fs;
use std::path::{Path, PathBuf};

use bacup_driver::asset_phases::nif_options::NifSkinInputs;
use bacup_driver::asset_phases::target_dedupe::TargetDedupe;
use bacup_driver::model::models::{AssetRef, ConversionContext, ConversionSummary};
use bacup_driver::unified::error::UnifiedError;
use bacup_driver::asset_plan::planner_late::WaveA4Inputs;
use bacup_driver::asset_plan::{AssetPlanner, AssetWaveToggles, NoAssetPolicy, PlanInputs, WaveRunIds, plan_stages};
use conversion_native::terrain_textures::manifest::TerrainTextureJob;
use serde_json::{Value, json};

use unified_common::{RecordingSink, parity_dir};

/// Grass NIFs always precede the NIF plan, so this case has no counterpart; `*_with_grass` covers the shape.
const GRASS_AFTER_NIFS: &str = "fo76_fo4_grass_topup_delta";

/// The creature corpus is the only creature path, so the gecko and wolf exact-profile goldens are skipped.
fn retired_exact_profile_case(name: &str) -> bool {
    name.contains("gecko") || name.contains("wolf")
}

fn asset(root: &Path, kind: &str, rel: &str) -> AssetRef {
    let path = root.join("source").join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, b"x").unwrap();
    AssetRef { asset_type: kind.into(), source_path: rel.into(), resolved_path: Some(path.to_string_lossy().into_owned()), ..AssetRef::default() }
}

fn wave_assets(root: &Path, gamebryo: bool) -> Vec<AssetRef> {
    let tile = root.join("source/Meshes/Terrain/World/tile.bto");
    fs::create_dir_all(tile.parent().unwrap()).unwrap();
    fs::write(tile, b"bto").unwrap();
    let mut assets = vec![
        asset(root, "nif", "Meshes/a.nif"),
        asset(root, "nif", "Meshes/Actors/Foo/foo.nif"),
        asset(root, "sound", "Sound/fx/s.xwm"),
        asset(root, "behavior", "Meshes/b.hkx"),
        asset(root, "texture", "Textures/t_d.dds"),
        asset(root, "texture", "Textures/t_n.dds"),
        asset(root, "material", "Materials/m.bgsm"),
    ];
    if gamebryo {
        assets.push(asset(root, "animation", "Meshes/Characters/_male/idle.kf"));
        assets.push(asset(root, "skeleton", "Meshes/Characters/_male/skeleton.nif"));
    }
    assets
}

fn normalize(value: &Value, root: &str) -> Value {
    match value {
        Value::String(text) => {
            let slashed = text.replace('\\', "/");
            Value::String(if slashed.contains(root) { slashed.replace(root, "{ROOT}") } else { text.clone() })
        }
        Value::Array(items) => Value::Array(items.iter().map(|v| normalize(v, root)).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| {
                    let v = if k == "translation_maps_dir" { json!("<maps>") } else { normalize(v, root) };
                    (k.clone(), v)
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

fn slot_names(value: &mut Value, ids: &WaveRunIds) {
    match value {
        Value::Object(map) => {
            for (key, v) in map.iter_mut() {
                if key == "run_id" {
                    let id = v.as_u64();
                    let name = [("textures", ids.textures), ("nifs", ids.nifs), ("havok", ids.havok), ("sounds", ids.sounds)]
                        .into_iter()
                        .find_map(|(name, slot)| (slot.is_some() && slot == id).then_some(name))
                        .expect("known run id");
                    *v = json!(name);
                } else {
                    slot_names(v, ids);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|v| slot_names(v, ids)),
        _ => {}
    }
}

fn run_ids(golden: &Value) -> WaveRunIds {
    let present: Vec<&str> = golden["present_run_slots"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    let slot = |name: &str, id: u64| present.contains(&name).then_some(id);
    WaveRunIds { textures: slot("textures", 1), nifs: slot("nifs", 2), havok: slot("havok", 3), sounds: slot("sounds", 4) }
}

fn late_wave_inputs(name: &str) -> WaveA4Inputs {
    WaveA4Inputs {
        creature_corpus_policy_present: name.contains("corpus"),
        creature_corpus_executed: name.ends_with("corpus_executed"),
        fnv_weapon_animation_profiles: name == "fnv_fo4_weapon_profiles",
    }
}

fn error_message(error: UnifiedError) -> String {
    match error {
        UnifiedError::Invalid(message) => message,
        other => panic!("unexpected error kind: {other}"),
    }
}

fn run_case(path: &Path) -> usize {
    let golden = retired_convert::stripped(serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap());
    let name = golden["name"].as_str().unwrap().to_string();
    if name == GRASS_AFTER_NIFS || retired_exact_profile_case(&name) {
        return 0;
    }
    let (source, target) = golden["pair"].as_str().unwrap().split_once(':').map(|(s, t)| (s.to_string(), t.to_string())).unwrap();

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().to_path_buf();
    let root_text = root.to_string_lossy().replace('\\', "/");
    let root_text = root_text.trim_start_matches("//?/").to_string();
    let mut assets = wave_assets(&root, name.starts_with("fnv_fo4"));
    let mod_path = root.join("out/X");
    let target_extracted = root.join("fo4_extracted");
    let ctx = ConversionContext {
        source_game: source.clone(),
        target_game: target.clone(),
        mod_path: mod_path.clone(),
        output_plugin_name: "X.esm".into(),
        is_whole_plugin: true,
        target_extracted_dir: Some(target_extracted.clone()),
        source_data_dir: Some(root.join("source")),
        conversion_workers: Some(2),
        overwrite_existing: true,
        addon_index_map: [(3, 7)].into(),
        base_asset_namespace: "FO76".into(),
        convert_precombined_nifs: false,
        ..ConversionContext::default()
    };

    let toggles: AssetWaveToggles = {
        let t = &golden["toggles"];
        let flag = |k: &str| t[k].as_bool().unwrap();
        AssetWaveToggles {
            nifs: flag("nifs"),
            textures: flag("textures"),
            materials: flag("materials"),
            havok: flag("havok"),
            drivers: flag("drivers"),
            sounds: flag("sounds"),
            animations: flag("animations"),
        }
    };
    let ids = run_ids(&golden);
    let sink = RecordingSink::default();
    let workers = (name == "fo76_fo4_workers_override").then_some(6);
    let mut builder = AssetPlanner::new(&source, &target, toggles, ids, &sink, workers, ConversionSummary::default());
    let skin = NifSkinInputs::new(PathBuf::from("TMAPS"));
    let mut dedupe = TargetDedupe::default();
    dedupe.use_base_game_assets = true;
    dedupe.source_game = source.clone();
    dedupe.target_game = target.clone();
    dedupe.target_is_fo4 = target == "fo4";
    dedupe.target_extracted_dir = Some(target_extracted);
    dedupe.mod_path = mod_path;
    dedupe.apply_source_prefix = true;

    let terrain_jobs: Vec<TerrainTextureJob> = if name == "fo76_fo4_no_terrain_jobs" {
        Vec::new()
    } else {
        vec![serde_json::from_value(json!({
            "diffuse_path": "source/dirt01_d.dds", "normal_path": "source/dirt01_n.dds",
            "reflectivity_path": "source/dirt01_r.dds", "lighting_path": "source/dirt01_l.dds",
            "output_prefix": "textures/terrain/appalachia/dirt01",
        }))
        .unwrap()]
    };
    let a4 = late_wave_inputs(&name);

    let mut checked = 0;
    for step in golden["step_order"].as_array().unwrap().iter().map(|s| s.as_str().unwrap()) {
        if step == "grass" {
            assets.push(asset(&root, "nif", "Meshes/grass.nif"));
            continue;
        }
        let mut inputs = PlanInputs {
            ctx: &ctx,
            assets: &assets,
            translate_records: true,
            source_extracted_dir: None,
            extracted_dir: None,
            decisions: &[],
            weapon_metadata_rows: &[],
            skin: &skin,
            target_store: None,
            dedupe: &mut dedupe,
            forced_output: None,
            forced_base: None,
            policies: &NoAssetPolicy,
        };
        let result = match step {
            "A1" => builder.build_wave_a1(&mut inputs),
            "A2" => builder.build_wave_a2(&mut inputs),
            "A3" => builder.build_wave_a3(&mut inputs, &terrain_jobs),
            "A4" => builder.build_wave_a4(&mut inputs, &a4),
            other => panic!("unknown step {other}"),
        };
        let expected = &golden["waves"][step];
        match result {
            Ok(stages) => {
                let mut plan = serde_json::to_value(plan_stages(&stages, &ctx.mod_path.to_string_lossy())).unwrap();
                slot_names(&mut plan, &ids);
                // Listed delta: the FNV/FO3 last wave ends with `copy_materialized_facegen` (FaceGen for the
                // template-actor clones); the goldens lack it.
                if step == "A4" && source == "fnv" && let Some(stages) = plan.as_array_mut() {
                    stages.retain(|s| s["phase"] != "copy_materialized_facegen");
                }
                let actual = json!({ "stages": normalize(&plan, &root_text) });
                assert_eq!(actual, normalize(expected, &root_text), "{name}: wave {step}");
            }
            Err(error) => {
                let message = error_message(error);
                assert_eq!(expected["expected_error"]["message"], json!(message), "{name}: wave {step} error");
            }
        }
        if matches!(step, "A3" | "A4") {
            checked += 1;
        }
    }

    let logs: Vec<Value> = sink
        .events()
        .iter()
        .filter(|e| e["type"] == "log")
        .map(|e| json!([e["level"].as_str().unwrap().to_uppercase(), e["message"]]))
        .collect();
    let expected_logs: Vec<Value> = golden["logs"].as_array().unwrap().clone();
    assert_eq!(normalize(&Value::Array(logs), &root_text), Value::Array(expected_logs), "{name}: logs");

    let summary = &builder.planning_summary;
    let mut delta = serde_json::Map::new();
    for (key, value) in [("nifs_total", summary.nifs_total), ("audio_total", summary.audio_total)] {
        if value != 0 {
            delta.insert(key.into(), json!(value));
        }
    }
    let mut expected_delta = golden["planning_summary_delta"].as_object().unwrap().clone();
    expected_delta.remove("mod_path");
    assert_eq!(delta, expected_delta, "{name}: planning summary");
    checked
}

#[test]
fn wave_plans_a3_a4_match_baseline() {
    let Some(parity) = parity_dir() else {
        eprintln!("MK_PARITY_DIR not set; skipping");
        return;
    };
    let dir = parity.join("b7/cases/wave_plans");
    let mut cases: Vec<PathBuf> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| !p.file_name().unwrap().to_string_lossy().starts_with("asset_track_order_"))
        .collect();
    cases.sort();
    assert!(cases.len() >= 20, "{} wave_plans cases", cases.len());
    let waves: usize = cases.iter().map(|case| run_case(case)).sum();
    eprintln!("wave_plans cases run: {}, A3/A4 waves compared: {waves}", cases.len());
}
