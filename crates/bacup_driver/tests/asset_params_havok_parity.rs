//! Havok / postprocess params and the contracts root against `$MK_PARITY_DIR/b4/params`.
//! Skipped when `MK_PARITY_DIR` is unset, and for cases that only describe the `phase_*_native` dispatch shape.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use bacup_driver::api::LogLevel;
use bacup_driver::asset_phases::havok_contracts::{fo4_behavior_contracts_root, is_fo4_havok_contract, target_havok_contract_root};
use bacup_driver::asset_phases::params::havok::{HavokInputs, havok_params};
use bacup_driver::asset_phases::target_dedupe::TargetDedupe;
use bacup_driver::model::models::AssetRef;
use bacup_driver::system::target_assets::TargetAssetStore;
use mk_core::game_profiles::get_profile;
use serde_json::{Value, json};

struct FakeStore {
    present: Vec<String>,
    hkx_listing: Vec<String>,
    cache_root: PathBuf,
}

impl TargetAssetStore for FakeStore {
    fn has_asset(&self, path: &str) -> bool {
        self.present.contains(&path.replace('\\', "/").to_lowercase())
    }
    fn has_asset_for_type(&self, path: &str, _: &str) -> bool {
        self.has_asset(path)
    }
    fn list_assets(&self, prefix: &str, suffix: &str) -> Vec<String> {
        let source = if self.hkx_listing.is_empty() { &self.present } else { &self.hkx_listing };
        source.iter().filter(|p| p.starts_with(prefix) && p.ends_with(suffix)).cloned().collect()
    }
    fn dependency_closure(&self, _: &[String]) -> Vec<String> {
        Vec::new()
    }
    fn resolve(&self, _: &str) -> Option<PathBuf> {
        None
    }
    fn data_root(&self) -> PathBuf {
        self.cache_root.clone()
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

struct Env {
    root: String,
    _dir: tempfile::TempDir,
}

impl Env {
    fn new(case: &Value) -> Self {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tmp_b4_t8");
        fs::create_dir_all(&base).unwrap();
        let dir = tempfile::Builder::new().prefix("t8_").tempdir_in(base).unwrap();
        let root = dir.path().canonicalize().unwrap().to_string_lossy().replace('\\', "/");
        let root = root.strip_prefix("//?/").unwrap_or(&root).to_string();
        let env = Self { root, _dir: dir };
        for file in case["input"]["files"].as_array().into_iter().flatten() {
            let (rel, text) = match file {
                Value::String(rel) => (rel.as_str(), ""),
                other => (other["path"].as_str().unwrap(), other["text"].as_str().unwrap_or("")),
            };
            let path = Path::new(&env.root).join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        env
    }

    fn sub(&self, text: &str) -> String {
        text.replace("{ROOT}", &self.root)
    }

    fn opt(&self, value: &Value) -> Option<String> {
        value.as_str().map(|s| self.sub(s))
    }

    fn path(&self, value: &Value) -> Option<PathBuf> {
        self.opt(value).map(PathBuf::from)
    }

    fn norm(&self, text: &str) -> String {
        let slashed = text.replace('\\', "/");
        if slashed.contains(&self.root) { slashed.replace(&self.root, "{ROOT}") } else { text.to_string() }
    }

    fn norm_value(&self, value: &Value) -> Value {
        match value {
            Value::String(s) => Value::String(self.norm(s)),
            Value::Array(items) => Value::Array(items.iter().map(|v| self.norm_value(v)).collect()),
            Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), self.norm_value(v))).collect()),
            other => other.clone(),
        }
    }

    fn asset(&self, spec: &Value) -> AssetRef {
        AssetRef {
            asset_type: spec["asset_type"].as_str().unwrap_or_default().to_string(),
            source_path: spec["source_path"].as_str().unwrap_or_default().to_string(),
            resolved_path: self.opt(&spec["resolved_path"]),
            ..Default::default()
        }
    }

    fn assets(&self, case: &Value) -> Vec<AssetRef> {
        case["input"]["assets"].as_array().into_iter().flatten().map(|a| self.asset(a)).collect()
    }

    fn store(&self, case: &Value) -> Option<FakeStore> {
        let spec = case["input"].get("target_store")?;
        let list = |key: &str| spec[key].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect();
        Some(FakeStore {
            present: list("present"),
            hkx_listing: list("hkx_listing"),
            cache_root: PathBuf::from(format!("{}/cache/Data", self.root)),
        })
    }
}

struct ProfileFacts {
    asset_prefix: String,
    havok_version_id: Option<i64>,
}

fn profile_facts(spec: &Value) -> Option<ProfileFacts> {
    match spec {
        Value::String(id) => {
            let p = get_profile(id).unwrap_or_else(|| panic!("profile {id}"));
            Some(ProfileFacts {
                asset_prefix: p.asset_prefix.to_string(),
                havok_version_id: p.havok_version_id,
            })
        }
        Value::Object(map) => Some(ProfileFacts {
            asset_prefix: map.get("asset_prefix").and_then(Value::as_str).unwrap_or_default().to_string(),
            havok_version_id: map.get("havok_version_id").and_then(Value::as_i64),
        }),
        _ => None,
    }
}

fn cases(group: &str) -> Vec<(String, Value)> {
    let Some(root) = std::env::var_os("MK_PARITY_DIR") else {
        eprintln!("MK_PARITY_DIR unset; skipping {group}");
        return Vec::new();
    };
    let dir = Path::new(&root).join("b4/params").join(group);
    let mut out: Vec<_> = fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .map(|p| (p.file_name().unwrap().to_string_lossy().into_owned(), serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap()))
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn run(group: &str, mut one: impl FnMut(&Env, &Value) -> bool) {
    let mut passed = 0;
    let mut skipped = 0;
    let all = cases(group);
    for (name, case) in &all {
        let env = Env::new(case);
        if one(&env, case) {
            passed += 1;
        } else {
            skipped += 1;
        }
        let _ = name;
    }
    eprintln!("{group}: {passed} passed, {skipped} skipped of {}", all.len());
}

fn orch_str(env: &Env, case: &Value, key: &str, default: &str) -> String {
    env.opt(&case["input"]["orch"][key]).unwrap_or_else(|| default.to_string())
}

#[test]
fn havok_cases() {
    run("havok", |env, case| {
        let input = &case["input"];
        let assets = env.assets(case);
        let source = profile_facts(&input["source_profile"]);
        let target = profile_facts(&input["target_profile"]);
        let source_game = orch_str(env, case, "source_game", "fo76");
        let target_game = orch_str(env, case, "target_game", "fo4");
        let target_extracted = env.path(&input["orch"]["target_extracted_dir"]);
        let behaviors: HashSet<String> = if input["real_havok_helpers"].as_bool() == Some(true) {
            let store = env.store(case);
            let mut dedupe = TargetDedupe::default();
            dedupe.use_base_game_assets = true;
            dedupe.source_game = source_game.clone();
            dedupe.target_game = target_game.clone();
            dedupe.target_extracted_dir = target_extracted;
            dedupe.target_store = store.map(|s| Box::new(s) as Box<dyn TargetAssetStore>);
            dedupe.target_behavior_paths().clone()
        } else {
            input["target_behaviors"].as_array().into_iter().flatten().map(|v| v.as_str().unwrap().to_string()).collect()
        };
        let roots: Vec<String> =
            input["orch"]["additional_source_asset_roots"].as_array().into_iter().flatten().map(|v| env.sub(v.as_str().unwrap())).collect();
        let inputs = HavokInputs {
            source_game: &source_game,
            target_game: &target_game,
            asset_prefix: source.as_ref().map_or("", |p| p.asset_prefix.as_str()),
            target_havok_version_id: target.as_ref().and_then(|p| p.havok_version_id),
            additional_source_asset_roots: &roots,
            overwrite_existing: input["orch"]["overwrite_existing"].as_bool().unwrap_or(false),
            assets: &assets,
            target_behaviors: &behaviors,
        };
        if case["fn"] == "phase_convert_havok_native" {
            return false;
        }
        let actual = env.norm_value(&serde_json::to_value(havok_params(&inputs)).unwrap());
        assert_eq!(case["expected"], actual);
        true
    });
}

#[test]
fn postprocess_cases() {
    run("postprocess", |env, case| {
        let orch = &case["input"]["orch"];
        if case["input"]["with_run"].as_bool() == Some(false) {
            return false;
        }
        let store = env.store(case);
        let mod_path = env.path(&orch["mod_path"]).unwrap();
        let mut logs: Vec<(String, String)> = Vec::new();
        let mut log = |level: LogLevel, msg: &str| logs.push((format!("{level:?}").to_uppercase(), msg.to_string()));
        let root = target_havok_contract_root(
            &orch_str(env, case, "source_game", "fo76"),
            &orch_str(env, case, "target_game", "fo4"),
            &mod_path,
            env.path(&orch["target_extracted_dir"]).as_deref(),
            store.as_ref().map(|s| s as &dyn TargetAssetStore),
            &mut log,
        );
        if let Some(error) = case.get("expected_error") {
            assert_eq!(root.unwrap_err().to_string().split_once(": ").map_or_else(String::new, |(_, m)| m.to_string()), error["message"]);
            return true;
        }
        root.unwrap();
        let expected_logs: Vec<(String, String)> = case["side_effects"]["logs"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|l| !l[1].as_str().unwrap().contains("postprocess done"))
            .map(|l| (l[0].as_str().unwrap().to_string(), l[1].as_str().unwrap().to_string()))
            .collect();
        assert_eq!(expected_logs, logs);
        true
    });
}

fn helper_cases(name: &str) -> Vec<(String, Value)> {
    cases(&format!("helpers/{name}"))
}

fn run_helper(name: &str, mut one: impl FnMut(&Env, &Value) -> Value) {
    let all = helper_cases(name);
    for (file, case) in &all {
        let env = Env::new(case);
        let actual = env.norm_value(&one(&env, case));
        assert_eq!(case["expected"], actual, "{name}/{file}");
    }
    eprintln!("helpers/{name}: {} passed of {}", all.len(), all.len());
}

fn arg_str(env: &Env, case: &Value, index: usize) -> String {
    env.sub(case["input"]["args"][index].as_str().unwrap())
}

#[test]
fn contract_helpers() {
    run_helper("is_fo4_havok_contract", |env, case| json!(is_fo4_havok_contract(&arg_str(env, case, 0))));
    let all = helper_cases("fo4_behavior_contracts_root");
    for (file, case) in &all {
        let env = Env::new(case);
        let store = env.store(case);
        let mut log = |_: LogLevel, _: &str| {};
        let result = fo4_behavior_contracts_root(
            env.path(&case["input"]["orch"]["target_extracted_dir"]).as_deref(),
            store.as_ref().map(|s| s as &dyn TargetAssetStore),
            &mut log,
        );
        match case.get("expected_error").filter(|e| !e.is_null()) {
            Some(error) => assert!(result.unwrap_err().to_string().ends_with(error["message"].as_str().unwrap()), "{file}"),
            None => {
                let actual = result.unwrap().map(|p| p.to_string_lossy().into_owned());
                assert_eq!(case["expected"], env.norm_value(&json!(actual)), "{file}");
            }
        }
    }
    eprintln!("helpers/fo4_behavior_contracts_root: {} passed of {}", all.len(), all.len());
}
