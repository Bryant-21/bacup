//! BGSM texture augmentation and the raw-material helpers against the goldens in `data/parity/b4/params/helpers`.

use std::path::{Path, PathBuf};

use bacup_driver::api::LogLevel;
use bacup_driver::asset_phases::bgsm_texture_augment as aug;
use bacup_driver::model::models::{AssetProvenance, AssetRef, ConversionContext, DependencyGraph};
use materials_native::bgsm;
use serde_json::{Value, json};

const HELPER_DIRS: [&str; 12] = [
    "augment_raw_material_texture_assets",
    "filter_raw_bgsm_assets_for_texture_phase",
    "iter_raw_bgsm_assets",
    "read_raw_material_texture_refs",
    "raw_material_output_path",
    "source_material_root",
    "material_asset_key",
    "texture_asset_key",
    "texture_source_path_from_material_ref",
    "resolve_material_texture_ref",
    "is_bgsm_or_bgem_asset",
    "fx__register_heuristic_cubemap_assets",
];

fn make_bgsm(textures: &serde_json::Map<String, Value>) -> Vec<u8> {
    let mut material = materials_native::synthetic::synthetic_bgsm();
    for (key, value) in textures {
        let text = value.as_str().unwrap().to_string();
        match key.as_str() {
            "DiffuseTexture" => material.DiffuseTexture = text,
            "NormalTexture" => material.NormalTexture = text,
            "SmoothSpecTexture" => material.SmoothSpecTexture = text,
            "GreyscaleTexture" => material.GreyscaleTexture = text,
            "GlowTexture" => material.GlowTexture = Some(text),
            other => panic!("unsupported fixture field {other}"),
        }
    }
    bgsm::write(&material)
}

fn write_files(root: &Path, files: &Value) {
    for entry in files.as_array().into_iter().flatten() {
        let (rel, data) = match entry {
            Value::String(rel) => (rel.as_str(), Vec::new()),
            _ => {
                let data = if let Some(textures) = entry["bgsm"].as_object() {
                    make_bgsm(textures)
                } else {
                    entry["text"].as_str().unwrap_or_default().as_bytes().to_vec()
                };
                (entry["path"].as_str().unwrap(), data)
            }
        };
        let target = root.join(rel);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(target, data).unwrap();
    }
}

fn sub(value: &Value, root: &str) -> Value {
    match value {
        Value::String(text) => Value::String(text.replace("{ROOT}", root)),
        Value::Array(items) => Value::Array(items.iter().map(|v| sub(v, root)).collect()),
        Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), sub(v, root))).collect()),
        other => other.clone(),
    }
}

fn tokenise(value: &Value, root: &str) -> Value {
    match value {
        Value::String(text) => {
            let slashed = text.replace('\\', "/");
            Value::String(if slashed.contains(root) { slashed.replace(root, "{ROOT}") } else { text.clone() })
        }
        Value::Array(items) => Value::Array(items.iter().map(|v| tokenise(v, root)).collect()),
        Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), tokenise(v, root))).collect()),
        other => other.clone(),
    }
}

fn make_asset(spec: &Value) -> AssetRef {
    let text = |value: &Value| value.as_str().map(str::to_string);
    let provenance = spec["provenance"].as_object().map(|p| {
        let get = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
        AssetProvenance {
            added_by_record_fk: get("record_fk"),
            added_by_record_eid: get("record_eid"),
            added_by_field: get("field"),
            walk_depth: 0,
            walker_pass: "main".into(),
            added_by_record_sig: get("record_sig"),
        }
    });
    AssetRef {
        asset_type: text(&spec["asset_type"]).unwrap(),
        source_path: text(&spec["source_path"]).unwrap(),
        resolved_path: text(&spec["resolved_path"]),
        output_subpath: text(&spec["output_subpath"]),
        provenance,
        ..AssetRef::default()
    }
}

fn asset_json(asset: &AssetRef) -> Value {
    json!({
        "asset_type": asset.asset_type,
        "source_path": asset.source_path,
        "resolved_path": asset.resolved_path,
        "resolution_error": asset.resolution_error,
        "output_subpath": asset.output_subpath,
        "force_convert": asset.force_convert,
        "provenance": asset.provenance.as_ref().map(|p| json!({
            "added_by_field": p.added_by_field,
            "added_by_record_eid": p.added_by_record_eid,
            "added_by_record_fk": p.added_by_record_fk,
            "added_by_record_sig": p.added_by_record_sig,
            "walk_depth": p.walk_depth,
            "walker_pass": p.walker_pass,
        })),
    })
}

struct Case {
    root_dir: tempfile::TempDir,
    root: String,
    input: Value,
    ctx: ConversionContext,
    assets: Vec<AssetRef>,
}

impl Case {
    fn new(case: &Value) -> Self {
        let root_dir = tempfile::tempdir().unwrap();
        let root = root_dir.path().to_string_lossy().replace('\\', "/");
        let input = sub(&case["input"], &root);
        write_files(root_dir.path(), &input["files"]);
        let orch = &input["orch"];
        let path = |key: &str| orch[key].as_str().map(PathBuf::from);
        let ctx = ConversionContext {
            source_game: orch["source_game"].as_str().unwrap_or("fo76").into(),
            target_game: orch["target_game"].as_str().unwrap_or("fo4").into(),
            mod_path: path("mod_path").unwrap_or_default(),
            source_data_dir: path("source_data_dir"),
            ..ConversionContext::default()
        };
        let assets = input["assets"].as_array().into_iter().flatten().map(make_asset).collect();
        Self { root_dir, root, input, ctx, assets }
    }

    fn roots(&self) -> Vec<PathBuf> {
        let orch = &self.input["orch"];
        ["source_data_dir", "source_extracted_dir", "extracted_dir"]
            .iter()
            .filter_map(|key| orch[key].as_str().map(PathBuf::from))
            .collect()
    }

    fn graph(&self) -> DependencyGraph {
        let in_graph: Vec<usize> = match self.input["graph_assets"].as_array() {
            Some(indexes) => indexes.iter().map(|i| i.as_u64().unwrap() as usize).collect(),
            None => (0..self.assets.len()).collect(),
        };
        DependencyGraph { all_assets: in_graph.iter().map(|i| self.assets[*i].clone()).collect(), ..DependencyGraph::default() }
    }

    fn arg_asset(&self, arg: &Value) -> &AssetRef {
        &self.assets[arg["asset"].as_u64().unwrap() as usize]
    }
}

fn level_name(level: LogLevel) -> &'static str {
    match level {
        LogLevel::Warn => "WARNING",
        _ => "INFO",
    }
}

fn run(case: &Value) -> Result<(), String> {
    let name = case["fn"].as_str().unwrap();
    let c = Case::new(case);
    let args = c.input["args"].as_array().cloned().unwrap_or_default();
    let mut logs: Vec<Value> = Vec::new();
    let mut log = |level: LogLevel, msg: &str| logs.push(json!([level_name(level), msg]));
    let root_paths = c.roots();
    let roots: Vec<&Path> = root_paths.iter().map(PathBuf::as_path).collect();
    let mut extra: Vec<(&str, Value)> = Vec::new();

    let actual = match name {
        "_augment_raw_material_texture_assets" => {
            let mut graph = c.graph();
            let mut augmented = c.input["orch"]["_raw_material_texture_assets_augmented"].as_bool().unwrap_or(false);
            let added = aug::augment_raw_material_texture_assets(&c.ctx, &roots, &mut graph, &mut augmented, &mut log);
            extra.push(("graph_assets", Value::Array(graph.all_assets.iter().map(asset_json).collect())));
            let log_file = c.ctx.mod_path.join("debug").join("raw_material_unresolved_textures.json");
            if let Ok(text) = std::fs::read_to_string(&log_file) {
                extra.push(("debug_json", serde_json::from_str(&text).unwrap()));
                if !text.ends_with("]\n") || !text.contains("\n    \"field\"") {
                    return Err(format!("log file is not indent=2 json: {text:?}"));
                }
            }
            json!(added)
        }
        "_filter_raw_bgsm_assets_for_texture_phase" => {
            let queued = args[2]["assets"].as_array().unwrap().iter().map(|i| c.assets[i.as_u64().unwrap() as usize].clone()).collect();
            let mut summary = Default::default();
            let kept = aug::filter_raw_bgsm_assets_for_texture_phase(&c.ctx.mod_path, None, &mut summary, queued, &mut log);
            Value::Array(kept.iter().map(asset_json).collect())
        }
        "_iter_raw_bgsm_assets" => Value::Array(aug::iter_raw_bgsm_assets(&roots, Some(&c.graph())).iter().map(asset_json).collect()),
        "_read_raw_material_texture_refs" => {
            let refs = aug::read_raw_material_texture_refs(Path::new(args[0].as_str().unwrap()));
            Value::Array(refs.into_iter().map(|(field, value)| json!([field, value])).collect())
        }
        "_raw_material_output_path" => {
            let path = aug::raw_material_output_path(&c.ctx.mod_path, c.arg_asset(&args[1]), None);
            json!(path.to_string_lossy())
        }
        "_source_material_root" => json!(aug::source_material_root(&roots).map(|p| p.to_string_lossy().into_owned())),
        "_material_asset_key" => json!(aug::material_asset_key(args[0].as_str().unwrap())),
        "_texture_asset_key" => json!(aug::texture_asset_key(args[0].as_str().unwrap())),
        "_texture_source_path_from_material_ref" => json!(aug::texture_source_path_from_material_ref(args[0].as_str().unwrap())),
        "_resolve_material_texture_ref" => {
            let found = aug::resolve_material_texture_ref(Path::new(args[0]["path"].as_str().unwrap()), args[1].as_str().unwrap());
            found.as_ref().map_or(Value::Null, asset_json)
        }
        "_is_bgsm_or_bgem_asset" => json!(aug::is_bgsm_or_bgem_asset(c.arg_asset(&args[0]))),
        "fx._register_heuristic_cubemap_assets" => {
            let mut graph = c.graph();
            let id = |key: &str| c.input[key].as_str().unwrap_or("").to_string();
            aug::register_heuristic_cubemap_assets(&id("source_profile"), &id("target_profile"), &mut graph);
            extra.push(("graph_assets", Value::Array(graph.all_assets.iter().map(asset_json).collect())));
            Value::Null
        }
        other => return Err(format!("unhandled fn {other}")),
    };

    let root = c.root.as_str();
    let mut mismatches = Vec::new();
    if tokenise(&actual, root) != case["expected"] {
        mismatches.push(format!("result: {} != {}", tokenise(&actual, root), case["expected"]));
    }
    for (key, value) in extra {
        if tokenise(&value, root) != case["side_effects"][key] {
            mismatches.push(format!("{key}: {} != {}", tokenise(&value, root), case["side_effects"][key]));
        }
    }
    if let Some(expected_logs) = case["side_effects"]["logs"].as_array() {
        let tokenised = tokenise(&Value::Array(logs), root);
        if tokenised != Value::Array(expected_logs.clone()) {
            mismatches.push(format!("logs: {tokenised} != {}", Value::Array(expected_logs.clone())));
        }
    }
    drop(c.root_dir);
    if mismatches.is_empty() { Ok(()) } else { Err(mismatches.join("\n  ")) }
}

#[test]
fn bgsm_texture_augment_goldens() {
    let Some(dir) = std::env::var_os("MK_PARITY_DIR") else {
        eprintln!("skipped: MK_PARITY_DIR is not set");
        return;
    };
    let helpers = PathBuf::from(dir).join("b4").join("params").join("helpers");
    let (mut passed, mut total) = (0, 0);
    let mut failures = Vec::new();
    for helper in HELPER_DIRS.iter() {
        let mut files: Vec<PathBuf> = std::fs::read_dir(helpers.join(helper)).unwrap().flatten().map(|e| e.path()).collect();
        files.sort();
        for path in files.iter().filter(|p| p.extension().is_some_and(|e| e == "json")) {
            total += 1;
            let case: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
            match run(&case) {
                Ok(()) => passed += 1,
                Err(error) => failures.push(format!("{}: {error}", path.file_name().unwrap().to_string_lossy())),
            }
        }
    }
    eprintln!("bgsm_texture_augment_parity: {passed}/{total} passed");
    assert!(failures.is_empty(), "{} failed:\n{}", failures.len(), failures.join("\n"));
}
