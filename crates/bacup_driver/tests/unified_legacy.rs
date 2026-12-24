mod unified_common;

use conversion_native::game::Game;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;

use unified_common::RecordingSink;
use bacup_driver::model::models::{ConversionContext, PluginPortRequest};
use bacup_driver::system::target_assets::TargetAssetStore;
use bacup_driver::unified::UnifiedCtx;
use bacup_driver::unified::record::legacy::{
    LegacyWeaponAnimations, account_and_check, fnv_legacy_phase_applies, fnv_legacy_raises_on_error,
    python_json_dumps_indent2, target_face_params, weapon_animation_gate,
};
use conversion_native::fnv_legacy_scripting::FnvLegacyScriptingResult;
use serde_json::json;

fn request(source: &str) -> PluginPortRequest {
    let mut request = PluginPortRequest::new(Game::from_str(source).unwrap(), Game::Fo4, Vec::new(), PathBuf::new());
    request.options.convert_animations = true;
    request.options.convert_nifs = true;
    request.options.translate_records = true;
    request
}

fn ctx(mod_path: &str) -> UnifiedCtx {
    let conversion = ConversionContext { mod_path: PathBuf::from(mod_path), ..Default::default() };
    UnifiedCtx::new(conversion, PathBuf::from("FalloutNV.esm"))
}

fn messages(sink: &RecordingSink) -> Vec<String> {
    sink.events().iter().filter(|e| e["type"] == "log").map(|e| format!("{} {}", e["level"], e["message"].as_str().unwrap())).collect()
}

#[test]
fn legacy_phase_gate_and_raise_policy() {
    let ctx = ctx("out/Mod");
    assert!(fnv_legacy_phase_applies(&request("fnv"), &ctx));
    assert!(!fnv_legacy_phase_applies(&request("fo76"), &ctx));
    let mut oblivion = request("oblivion");
    assert!(fnv_legacy_phase_applies(&oblivion, &ctx));
    oblivion.options.convert_scripts = false;
    assert!(!fnv_legacy_phase_applies(&oblivion, &ctx));
    ctx.fnv_legacy.completed.store(true, Ordering::SeqCst);
    assert!(!fnv_legacy_phase_applies(&request("fnv"), &ctx));

    let mut req = request("fnv");
    assert!(fnv_legacy_raises_on_error(&req));
    req.options.fnv_unmapped_function_policy = bacup_driver::model::models::FnvUnmappedFunctionPolicy::SkipRecord;
    assert!(!fnv_legacy_raises_on_error(&req));
}

#[test]
fn accounting_updates_summary_and_logs_script_and_quest_skips() {
    let ctx = ctx("out/Mod");
    let sink = RecordingSink::default();
    let result = FnvLegacyScriptingResult {
        records_written: 5,
        records_failed: 1,
        psc_files_written: 2,
        psc_files_skipped: 1,
        skipped_records: vec![
            ("scpt".into(), "A".into(), "no_map".into()),
            ("SCPT".into(), "B".into(), "no_map".into()),
            ("QUST".into(), "C".into(), "other".into()),
        ],
        ..Default::default()
    };
    account_and_check(&result, &ctx, &request("fnv"), &sink).unwrap();

    let summary = ctx.summary.lock().unwrap();
    assert_eq!(summary.records_translated, 5);
    assert_eq!(summary.records_warnings, 1 + 3);
    assert!(summary.lip_regeneration_needed.is_empty());
    let reasons: BTreeMap<String, u64> = ctx.fnv_legacy.skip_reasons.lock().unwrap().clone();
    assert_eq!(reasons, BTreeMap::from([("QUST:other".to_string(), 1), ("SCPT:no_map".to_string(), 2)]));
    assert_eq!(
        messages(&sink),
        vec![
            "\"WARN\" FNV legacy QUST skipped: reason='other' count=1 examples=C".to_string(),
            "\"WARN\" FNV legacy SCPT skipped: reason='no_map' count=2 examples=A, B".to_string(),
            "\"INFO\" FNV legacy scripting: translated 0 SCPT, 0 QUST, 0 INFO, 0 SCEN; written=5 failed=1; psc=2/3; skipped 3"
                .to_string(),
        ]
    );
}

#[test]
fn json_dumps_matches_indent_and_ascii_escapes() {
    let value = json!({"version": 1, "entries": [], "name": "caf\u{e9} \u{1F600}", "n": {"a": [1, 2]}});
    let text = python_json_dumps_indent2(&value);
    assert_eq!(
        text,
        "{\n  \"version\": 1,\n  \"entries\": [],\n  \"name\": \"caf\\u00e9 \\ud83d\\ude00\",\n  \"n\": {\n    \"a\": [\n      1,\n      2\n    ]\n  }\n}"
    );
}

struct FakeStore {
    present: Vec<&'static str>,
}

impl TargetAssetStore for FakeStore {
    fn has_asset(&self, path: &str) -> bool {
        self.present.contains(&path)
    }
    fn has_asset_for_type(&self, path: &str, _: &str) -> bool {
        self.has_asset(path)
    }
    fn list_assets(&self, prefix: &str, _: &str) -> Vec<String> {
        self.present.iter().filter(|path| path.starts_with(prefix)).map(|path| path.to_string()).collect()
    }
    fn dependency_closure(&self, paths: &[String]) -> Vec<String> {
        paths.to_vec()
    }
    fn resolve(&self, path: &str) -> Option<PathBuf> {
        self.has_asset(path).then(|| PathBuf::from("mount").join(path))
    }
    fn data_root(&self) -> PathBuf {
        PathBuf::from("mount")
    }
    fn archive_paths(&self) -> Vec<PathBuf> {
        Vec::new()
    }
    fn asset_count(&self) -> u64 {
        0
    }
    fn warnings(&self) -> Vec<String> {
        Vec::new()
    }
    fn stats(&self) -> BTreeMap<String, u64> {
        BTreeMap::new()
    }
    fn open_timings(&self) -> BTreeMap<String, f64> {
        BTreeMap::new()
    }
}

#[test]
fn target_face_params_take_first_present_head() {
    let store = FakeStore {
        present: vec![
            "Meshes/Actors/Character/CharacterAssets/FaceParts/MaleHead.nif",
            "Meshes/Actors/Character/CharacterAssets/BaseMaleHead.nif",
        ],
    };
    let params = target_face_params(&store);
    let keys: Vec<&str> = params.keys().map(String::as_str).collect();
    assert_eq!(keys, vec!["target_base_head_male"]);
    assert!(params["target_base_head_male"].as_str().unwrap().ends_with("BaseMaleHead.nif"));
}

#[test]
fn weapon_animation_gates() {
    let fnv = LegacyWeaponAnimations::Fnv;
    assert!(weapon_animation_gate(fnv, &request("fnv")).unwrap());
    assert!(!weapon_animation_gate(fnv, &request("fo76")).unwrap());
    assert!(!weapon_animation_gate(LegacyWeaponAnimations::Skyrim, &request("fnv")).unwrap());
    assert!(weapon_animation_gate(LegacyWeaponAnimations::Skyrim, &request("skyrimse")).unwrap());
    assert!(weapon_animation_gate(LegacyWeaponAnimations::Oblivion, &request("oblivion")).unwrap());
    assert!(!weapon_animation_gate(LegacyWeaponAnimations::Oblivion, &request("skyrimse")).unwrap());

    let mut req = request("fnv");
    req.options.translate_records = false;
    assert!(!weapon_animation_gate(fnv, &req).unwrap());

    let mut req = request("fnv");
    req.options.convert_nifs = false;
    let err = weapon_animation_gate(fnv, &req).unwrap_err();
    assert_eq!(
        err.message(),
        "FNV weapon animation conversion requires NIF conversion; enable convert_nifs or disable convert_animations"
    );
    req.source_game = Game::SkyrimSe;
    assert_eq!(
        weapon_animation_gate(LegacyWeaponAnimations::Skyrim, &req).unwrap_err().message(),
        "Skyrim weapon animation conversion requires NIF conversion"
    );
    req.source_game = Game::Oblivion;
    assert!(weapon_animation_gate(LegacyWeaponAnimations::Oblivion, &req).is_err());
    req.options.convert_animations = false;
    assert!(!weapon_animation_gate(LegacyWeaponAnimations::Oblivion, &req).unwrap());
}
