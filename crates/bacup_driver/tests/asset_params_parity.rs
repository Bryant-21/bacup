//! Nif / texture / material params builders and their helpers against the goldens in `data/parity/b4/params`.
//! Skipped unless `MK_PARITY_DIR` names `data/parity`. Wrapper cases (`phase_*`) are counted as skipped.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use bacup_driver::asset_phases::material_overrides::{
    normalize_material_source_override, resolve_material_source_override, source_root_from_resolved_asset,
};
use bacup_driver::asset_phases::namespace::{self as ns, AssetEnv, ProfileView};
use bacup_driver::asset_phases::nif_options::{NifSkinInputs, resolve_nif_conversion_options};
use bacup_driver::asset_phases::nif_params::{self as nifp, WeaponRoles};
use bacup_driver::asset_phases::params::materials::{build_material_params, build_materials_params_from_graph};
use bacup_driver::asset_phases::params::nifs::{DecisionView, NifBuildInputs, build_nif_params};
use bacup_driver::asset_phases::params::textures::{build_texture_params, texture_remix_params};
use bacup_driver::assets::weapon_report::MetadataRow;
use bacup_driver::model::models::{AssetProvenance, AssetRef, ConversionContext, DependencyGraph, RecordNode};
use bacup_driver::system::target_assets::TargetAssetStore;
use mk_core::game_profiles::get_profile;
use serde_json::{Map, Value, json};

type OutputFn = Box<dyn Fn(&AssetRef) -> Option<String>>;
type BaseFn = Box<dyn Fn(&AssetRef) -> bool>;
type RunFn = fn(&World, &str, &[Value]) -> Option<Result<Value, String>>;

const MAPS_DEFAULT: &str = "Z:/b4_default_translation_maps";

fn params_dir() -> Option<PathBuf> {
    let dir = std::env::var_os("MK_PARITY_DIR").map(|dir| PathBuf::from(dir).join("b4").join("params"));
    if dir.is_none() {
        eprintln!("skipped: MK_PARITY_DIR is not set");
    }
    dir
}

fn cases_in(dir: &Path) -> Vec<(String, Value)> {
    let mut files: Vec<PathBuf> =
        std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())).flatten().map(|e| e.path()).collect();
    files.sort();
    files
        .into_iter()
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .map(|path| {
            let text = std::fs::read_to_string(&path).unwrap();
            (path.file_name().unwrap().to_string_lossy().into_owned(), serde_json::from_str(&text).unwrap())
        })
        .collect()
}

struct FakeStore {
    cache: PathBuf,
    present: HashSet<String>,
}

impl FakeStore {
    fn key(path: &str) -> String {
        path.replace('\\', "/").to_lowercase()
    }
}

impl TargetAssetStore for FakeStore {
    fn has_asset(&self, path: &str) -> bool {
        self.present.contains(&Self::key(path))
    }
    fn has_asset_for_type(&self, path: &str, _asset_type: &str) -> bool {
        self.has_asset(path)
    }
    fn list_assets(&self, _prefix: &str, _suffix: &str) -> Vec<String> {
        Vec::new()
    }
    fn dependency_closure(&self, _paths: &[String]) -> Vec<String> {
        Vec::new()
    }
    fn resolve(&self, path: &str) -> Option<PathBuf> {
        let key = Self::key(path);
        if !self.present.contains(&key) {
            return None;
        }
        let out = self.cache.join(&key);
        std::fs::create_dir_all(out.parent().unwrap()).unwrap();
        std::fs::write(&out, b"x").unwrap();
        Some(out)
    }
    fn data_root(&self) -> PathBuf {
        self.cache.clone()
    }
    fn archive_paths(&self) -> Vec<PathBuf> {
        Vec::new()
    }
    fn asset_count(&self) -> u64 {
        self.present.len() as u64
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

fn sub(value: &Value, root: &str) -> Value {
    match value {
        Value::String(text) => Value::String(text.replace("{ROOT}", root)),
        Value::Array(items) => Value::Array(items.iter().map(|v| sub(v, root)).collect()),
        Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), sub(v, root))).collect()),
        other => other.clone(),
    }
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

fn make_asset(spec: &Value) -> AssetRef {
    let claims = |key: &str| -> Vec<Map<String, Value>> {
        spec[key].as_array().map(|a| a.iter().map(|c| c.as_object().unwrap().clone()).collect()).unwrap_or_default()
    };
    let provenance = spec["provenance"].as_object().map(|p| {
        let get = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
        AssetProvenance {
            added_by_record_fk: get("record_fk"),
            added_by_record_eid: get("record_eid"),
            added_by_field: get("field"),
            walk_depth: p.get("walk_depth").and_then(Value::as_u64).unwrap_or(0) as u32,
            walker_pass: p.get("walker_pass").and_then(Value::as_str).unwrap_or("main").to_string(),
            added_by_record_sig: get("record_sig"),
        }
    });
    AssetRef {
        asset_type: text(&spec["asset_type"]),
        source_path: text(&spec["source_path"]),
        resolved_path: spec["resolved_path"].as_str().map(String::from),
        is_cdb_ref: spec["is_cdb_ref"].as_bool().unwrap_or(false),
        provenance,
        force_convert: spec["force_convert"].as_bool().unwrap_or(false),
        output_subpath: spec["output_subpath"].as_str().map(String::from),
        workshop_wire_point: spec["workshop_wire_point"].as_array().map(|p| (p[0].as_f64().unwrap(), p[1].as_f64().unwrap(), p[2].as_f64().unwrap())),
        owner_claims: claims("owner_claims"),
        cloth_companion_claims: claims("cloth_companion_claims"),
        ..AssetRef::default()
    }
}

struct World {
    root_posix: String,
    spec: Value,
    ctx: ConversionContext,
    assets: Vec<AssetRef>,
    graph: Option<DependencyGraph>,
    store: Option<FakeStore>,
    forced_output: Option<OutputFn>,
    forced_base: Option<BaseFn>,
    profile: Option<(String, String)>,
    skin: NifSkinInputs,
    decisions: Vec<(String, String)>,
    weapon_rows: Vec<MetadataRow>,
    source_overrides: BTreeMap<String, String>,
    _guard: tempfile::TempDir,
}

fn plain_path(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    PathBuf::from(text.strip_prefix("\\\\?\\").unwrap_or(&text).to_string())
}

impl World {
    fn new(case: &Value) -> World {
        let guard = tempfile::tempdir().unwrap();
        let root = plain_path(&std::fs::canonicalize(guard.path()).unwrap());
        let root_posix = root.to_string_lossy().replace('\\', "/");
        let spec = sub(&case["input"], &root_posix);

        for entry in spec["files"].as_array().into_iter().flatten() {
            let (rel, data) = match entry {
                Value::String(rel) => (rel.clone(), String::new()),
                other => (text(&other["path"]), text(&other["text"])),
            };
            let target = root.join(rel);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::write(target, data).unwrap();
        }

        let assets: Vec<AssetRef> = spec["assets"].as_array().into_iter().flatten().map(make_asset).collect();
        let graph_assets: Vec<AssetRef> = match spec["graph_assets"].as_array() {
            Some(indices) => indices.iter().map(|i| assets[i.as_u64().unwrap() as usize].clone()).collect(),
            None => assets.clone(),
        };
        let mut records: Vec<RecordNode> = spec["records"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|r| RecordNode {
                form_key: text(&r["form_key"]),
                editor_id: text(&r["editor_id"]),
                record_type: text(&r["record_type"]),
                assets: r["assets"].as_array().into_iter().flatten().map(|i| assets[i.as_u64().unwrap() as usize].clone()).collect(),
                ..RecordNode::default()
            })
            .collect();
        let root_record = records.first().cloned().unwrap_or_else(|| RecordNode {
            form_key: "000800:SeventySix.esm".into(),
            editor_id: "B21_Test".into(),
            record_type: "STAT".into(),
            assets: graph_assets.clone(),
            ..RecordNode::default()
        });
        if records.is_empty() {
            records.push(root_record.clone());
        }
        let graph = (!spec["graph_none"].as_bool().unwrap_or(false)).then(|| DependencyGraph {
            root: root_record,
            all_records: records,
            all_assets: graph_assets,
            errors: Vec::new(),
        });

        let orch = spec["orch"].as_object().cloned().unwrap_or_default();
        let mut ctx = ConversionContext { source_game: "fo76".into(), target_game: "fo4".into(), ..ConversionContext::default() };
        let mut skin = NifSkinInputs::new(PathBuf::from(MAPS_DEFAULT));
        let path_of = |key: &str| orch.get(key).and_then(Value::as_str).map(PathBuf::from);
        if let Some(v) = orch.get("source_game") {
            ctx.source_game = text(v);
        }
        if let Some(v) = orch.get("target_game") {
            ctx.target_game = text(v);
        }
        if let Some(v) = orch.get("base_asset_namespace") {
            ctx.base_asset_namespace = text(v);
        }
        let flag = |key: &str| orch.get(key).and_then(Value::as_bool).unwrap_or(false);
        ctx.overwrite_existing = flag("overwrite_existing");
        ctx.disable_nif_collision_memo = flag("disable_nif_collision_memo");
        ctx.pbr_carry = flag("pbr_carry");
        ctx.force_cpu_textures = flag("force_cpu_textures");
        ctx.texture_landscape_mip_flooding = flag("texture_landscape_mip_flooding");
        ctx.is_whole_plugin = flag("is_whole_plugin");
        ctx.conversion_workers = orch.get("conversion_workers").and_then(Value::as_u64).map(|n| n as usize);
        ctx.target_extracted_dir = path_of("target_extracted_dir");
        ctx.target_data_dir = path_of("target_data_dir");
        ctx.source_data_dir = path_of("source_data_dir");
        if let Some(Value::Object(overrides)) = orch.get("_material_overrides") {
            ctx.material_overrides = overrides.clone();
        }
        for (key, value) in spec["addon_index_map"].as_object().into_iter().flatten() {
            ctx.addon_index_map.insert(key.parse().unwrap(), value.as_i64().unwrap());
        }
        skin.translation_maps_dir = path_of("translation_maps_dir");
        skin.target_skeleton = path_of("target_skeleton");
        skin.auto_skin_reference_body = path_of("auto_skin_reference_body");
        skin.first_person_reference = path_of("first_person_reference");
        skin.emit_first_person = flag("emit_first_person");
        if let Some(cap) = orch.get("morph_weight_cap").and_then(Value::as_f64) {
            skin.morph_weight_cap = cap;
        }

        let profile = match &spec["source_profile"] {
            Value::String(id) => get_profile(id).map(|p| (p.id.to_string(), p.asset_prefix.to_string())),
            Value::Object(stub) => Some((text(&stub["id"]), text(&stub["asset_prefix"]))),
            _ => None,
        };
        let forced: HashMap<String, String> =
            spec["forced_output"].as_object().into_iter().flatten().map(|(k, v)| (k.clone(), text(v))).collect();
        let forced_base: HashSet<String> = spec["forced_base"].as_array().into_iter().flatten().map(text).collect();
        let store = spec["target_store"].as_object().map(|store| FakeStore {
            cache: root.join("cache").join("Data"),
            present: store["present"].as_array().into_iter().flatten().map(|p| FakeStore::key(&text(p))).collect(),
        });

        World {
            decisions: spec["conversion_decisions"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|d| (text(&d["kind"]), text(&d["message"])))
                .collect(),
            weapon_rows: spec["weapon_metadata_index"]
                .as_object()
                .into_iter()
                .flat_map(|rows| rows.values())
                .map(|row| row.as_object().unwrap().clone())
                .collect(),
            source_overrides: spec["material_source_overrides"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(k, v)| (k.clone(), text(v)))
                .collect(),
            forced_output: (!forced.is_empty()).then(|| Box::new(move |a: &AssetRef| forced.get(&a.source_path).cloned()) as OutputFn),
            forced_base: (!forced_base.is_empty()).then(|| Box::new(move |a: &AssetRef| forced_base.contains(&a.source_path)) as BaseFn),
            root_posix,
            spec,
            ctx,
            assets,
            graph,
            store,
            profile,
            skin,
            _guard: guard,
        }
    }

    fn env(&self) -> AssetEnv<'_> {
        AssetEnv {
            ctx: &self.ctx,
            graph: self.graph.as_ref(),
            source_profile: self.profile.as_ref().map(|(id, asset_prefix)| ProfileView { id, asset_prefix }),
            target_store: self.store.as_ref().map(|s| s as &dyn TargetAssetStore),
            forced_output: self.forced_output.as_deref(),
            forced_base: self.forced_base.as_deref(),
        }
    }

    fn graph_assets_of(&self, asset_type: &str) -> Vec<AssetRef> {
        self.graph.iter().flat_map(|g| g.all_assets.iter()).filter(|a| a.asset_type == asset_type).cloned().collect()
    }

    fn asset_list(&self, arg: Option<&Value>) -> Option<Vec<AssetRef>> {
        match arg? {
            Value::Array(_) => Some(Vec::new()),
            other => Some(other["assets"].as_array()?.iter().map(|i| self.assets[i.as_u64().unwrap() as usize].clone()).collect()),
        }
    }

    fn asset(&self, arg: &Value) -> &AssetRef {
        &self.assets[arg["asset"].as_u64().unwrap() as usize]
    }

    /// Root and translation-map prefixes become tokens, as in the goldens.
    fn normalise(&self, value: Value) -> Value {
        match value {
            Value::String(text) => {
                let forward = text.replace('\\', "/");
                if forward.contains(&self.root_posix) {
                    Value::String(forward.replace(&self.root_posix, "{ROOT}"))
                } else if forward.contains(MAPS_DEFAULT) {
                    Value::String(forward.replace(MAPS_DEFAULT, "{TRANSLATION_MAPS}"))
                } else {
                    Value::String(text)
                }
            }
            Value::Array(items) => Value::Array(items.into_iter().map(|v| self.normalise(v)).collect()),
            Value::Object(map) => Value::Object(map.into_iter().map(|(k, v)| (k, self.normalise(v))).collect()),
            other => other,
        }
    }
}

fn nif_params(world: &World, args: &[Value]) -> Result<Value, String> {
    let nifs = world.asset_list(args.get(1)).unwrap_or_else(|| world.graph_assets_of("nif"));
    let decisions: Vec<DecisionView> = world.decisions.iter().map(|(kind, message)| DecisionView { kind, message }).collect();
    let inputs = NifBuildInputs { decisions: &decisions, weapon_metadata_rows: &world.weapon_rows, skin: &world.skin };
    build_nif_params(&world.env(), &inputs, &nifs).map(|p| serde_json::to_value(p).unwrap()).map_err(|e| e.to_string())
}

fn run_builder(world: &World, function: &str, args: &[Value]) -> Option<Result<Value, String>> {
    let env = world.env();
    let result = match function {
        "_params_for_convert_nifs" => nif_params(world, args),
        "_params_for_convert_textures" => {
            let assets = world.asset_list(args.get(1)).unwrap_or_else(|| world.graph_assets_of("texture"));
            let remix = match &world.spec["source_profile"] {
                Value::String(id) => Some(texture_remix_params(get_profile(id).and_then(|p| p.texture_remix.as_ref()))),
                Value::Object(_) => Some(texture_remix_params(None)),
                _ => None,
            };
            Ok(serde_json::to_value(build_texture_params(&env, &assets, remix)).unwrap())
        }
        "_params_for_convert_material_assets" => {
            let assets = world.asset_list(args.get(1)).unwrap_or_default();
            Ok(serde_json::to_value(build_material_params(&env, &assets, &world.source_overrides)).unwrap())
        }
        "_params_for_convert_materials" => {
            Ok(serde_json::to_value(build_materials_params_from_graph(&env, &world.source_overrides)).unwrap())
        }
        _ => return None,
    };
    Some(result)
}

fn run_helper(world: &World, function: &str, args: &[Value]) -> Option<Result<Value, String>> {
    let env = world.env();
    let asset = |i: usize| world.asset(&args[i]);
    let string = |i: usize| match &args[i] {
        Value::Null => String::new(),
        other => other.as_str().map(String::from).unwrap_or_else(|| other.to_string()),
    };
    let value = match function {
        "_append_unique_strings_apply" => {
            let mut target: Vec<String> = args[0].as_array().unwrap().iter().map(text).collect();
            let values: Vec<String> = args[1].as_array().unwrap().iter().map(text).collect();
            nifp::append_unique_strings(&mut target, &values);
            json!(target)
        }
        "_is_precombined_nif_asset" => json!(nifp::is_precombined_nif_asset(asset(0))),
        "_first_person_model_path" => json!(nifp::first_person_model_path(&string(0), &string(1))),
        "_armor_cloth_companions_kw" => json!(nifp::armor_cloth_companions(asset(0), args[1].as_bool().unwrap())),
        "_armor_model_roles" => {
            let mut every: Vec<&AssetRef> = Vec::new();
            if let Some(graph) = &world.graph {
                every.extend(graph.all_assets.iter());
                every.extend(graph.all_records.iter().flat_map(|r| r.assets.iter()));
            }
            let roles = nifp::armor_model_roles(&every);
            json!(roles.into_iter().map(|(k, v)| (k, v.into_iter().collect::<Vec<_>>())).collect::<BTreeMap<_, _>>())
        }
        "_nif_normalize_asset_key" => json!(nifp::nif_normalize_asset_key(&string(0))),
        "_weapon_model_key" => json!(nifp::weapon_model_key(&string(0))),
        "_weapon_role_for_asset" => {
            let graph_assets = world.graph.as_ref().map(|g| g.all_assets.clone()).unwrap_or_default();
            let roles = WeaponRoles::build(&graph_assets, &world.weapon_rows, true);
            json!(roles.role_for(&string(1)))
        }
        "resolve_nif_conversion_options" => match resolve_nif_conversion_options(&env, &world.skin) {
            Some(options) => serde_json::to_value(options).unwrap(),
            None => json!({}),
        },
        "_nif_material_namespace" => json!(ns::nif_material_namespace(&env, asset(1))),
        "_scol_namespaced_asset_output_subpath" => json!(ns::scol_namespaced_asset_output_subpath(&env, asset(1))),
        "_asset_is_claimed_by_scol_record" => json!(ns::asset_is_claimed_by_scol_record(&env, asset(1))),
        "_scol_records_claiming_asset_count" => json!(ns::scol_records_claiming_asset(&env, asset(1)).len()),
        "_scol_record_uses_asset_namespace" => json!(ns::scol_record_uses_asset_namespace(&env, asset(1))),
        "_target_has_data_relative_asset" => json!(ns::target_has_data_relative_asset(&env, &string(1))),
        "_data_relative_asset_subpath" => json!(ns::data_relative_asset_subpath(asset(0), &string(1))),
        "_insert_namespace_after_data_root" => json!(ns::insert_namespace_after_data_root(&string(0), &string(1))),
        "_asset_has_namespaced_output" => json!(ns::asset_has_namespaced_output(&env, asset(1), &string(2))),
        "_normalize_material_source_override" => json!(normalize_material_source_override(&string(0))),
        "_source_root_from_resolved_asset" => {
            json!(source_root_from_resolved_asset(&string(0), &string(1)).map(|p| p.to_string_lossy().into_owned()))
        }
        "_resolve_material_source_override" => json!(resolve_material_source_override(&string(0), &string(1), &string(2))),
        _ => return None,
    };
    Some(Ok(value))
}

#[derive(Default)]
struct Tally {
    passed: usize,
    total: usize,
    skipped: usize,
    failures: Vec<String>,
}

impl Tally {
    fn run(&mut self, label: &str, case: &Value, run: RunFn) {
        let function = text(&case["fn"]);
        if function.starts_with("phase_") {
            self.skipped += 1;
            return;
        }
        self.total += 1;
        let world = World::new(case);
        let args: Vec<Value> = world.spec["args"].as_array().cloned().unwrap_or_default();
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&world, &function, &args)));
        let verdict = match outcome {
            Err(_) => Err("panicked".to_string()),
            Ok(None) => Err(format!("no Rust binding for {function}")),
            Ok(Some(Err(message))) => match case["expected_error"]["message"].as_str() {
                Some(expected) if message.contains(expected) => Ok(()),
                _ => Err(format!("unexpected error: {message}")),
            },
            Ok(Some(Ok(actual))) => {
                if !case["expected_error"].is_null() {
                    Err(format!("expected error {}, got {actual}", case["expected_error"]))
                } else {
                    let actual = world.normalise(actual);
                    if actual == case["expected"] {
                        Ok(())
                    } else {
                        Err(format!("\n  actual:   {actual}\n  expected: {}", case["expected"]))
                    }
                }
            }
        };
        match verdict {
            Ok(()) => self.passed += 1,
            Err(message) => self.failures.push(format!("{label}: {message}")),
        }
        drop(world);
    }

    fn finish(self, group: &str) {
        eprintln!("b4 params {group}: {}/{} passed, {} wrapper cases skipped", self.passed, self.total, self.skipped);
        assert!(self.failures.is_empty(), "{group} failures:\n{}", self.failures.join("\n"));
    }
}

fn group_test(group: &str, run: RunFn) {
    let Some(dir) = params_dir() else { return };
    let mut tally = Tally::default();
    for (name, case) in cases_in(&dir.join(group)) {
        tally.run(&format!("{group}/{name}"), &case, run);
    }
    tally.finish(group);
}

#[test]
fn nifs() {
    group_test("nifs", run_builder);
}

#[test]
fn textures() {
    group_test("textures", run_builder);
}

#[test]
fn materials() {
    group_test("materials", run_builder);
}

#[test]
fn helpers() {
    let Some(dir) = params_dir() else { return };
    let helpers = [
        "append_unique_strings_apply",
        "is_precombined_nif_asset",
        "first_person_model_path",
        "armor_cloth_companions_kw",
        "armor_model_roles",
        "nif_normalize_asset_key",
        "weapon_model_key",
        "weapon_role_for_asset",
        "resolve_nif_conversion_options",
        "nif_material_namespace",
        "scol_namespaced_asset_output_subpath",
        "asset_is_claimed_by_scol_record",
        "scol_records_claiming_asset_count",
        "scol_record_uses_asset_namespace",
        "target_has_data_relative_asset",
        "data_relative_asset_subpath",
        "insert_namespace_after_data_root",
        "asset_has_namespaced_output",
        "normalize_material_source_override",
        "source_root_from_resolved_asset",
        "resolve_material_source_override",
    ];
    let mut tally = Tally::default();
    for helper in helpers {
        for (name, case) in cases_in(&dir.join("helpers").join(helper)) {
            tally.run(&format!("helpers/{helper}/{name}"), &case, run_helper);
        }
    }
    tally.finish("helpers");
}

// The retarget reads the body, head, hand, Pip-Boy, first-person and power armor references by path beside the
// skeleton, so the skeleton must be the archive mount's own path.
#[test]
fn store_skeleton_is_the_mount_path_its_references_read_beside() {
    let world = World::new(&json!({"input": {"orch": {"source_game": "fnv", "target_game": "fo4"},
        "target_store": {"present": ["meshes/actors/character/characterassets/skeleton.nif"]}}}));
    let skeleton = PathBuf::from(resolve_nif_conversion_options(&world.env(), &world.skin).unwrap().target_skeleton.unwrap());
    let root = world.env().target_store.unwrap().data_root();
    assert_eq!(skeleton, root.join("meshes/actors/character/characterassets/skeleton.nif"));
}

// Armor skin takes FO4's per-region body tone only when the Skyrim NIF stage has a target root.
#[test]
fn skyrim_skin_tone_root_is_the_extracted_tree_or_the_store_mount() {
    use bacup_driver::asset_plan::planner::skyrim_skin_tone_root;
    assert_eq!(skyrim_skin_tone_root(Some(Path::new("X:/fo4")), None).as_deref(), Some("X:/fo4"));
    assert_eq!(skyrim_skin_tone_root(None, None), None);
    let world = World::new(&json!({"input": {"orch": {"source_game": "skyrimse", "target_game": "fo4"}, "target_store": {"present": []}}}));
    let store = world.env().target_store.unwrap();
    assert_eq!(skyrim_skin_tone_root(Some(Path::new("")), Some(store)).map(PathBuf::from), Some(store.data_root()));
}

#[test]
fn fo76_static_alias_uses_the_source_even_if_the_primary_is_target_owned() {
    let mut world = World::new(&json!({"input": {"orch": {"source_game": "fo76", "target_game": "fo4"},
        "assets": [{"asset_type": "nif", "source_path": "SetDressing/Bone.nif", "resolved_path": "source/Bone.nif"},
                   {"asset_type": "nif", "source_path": "Meshes/SetDressing/Bone.nif", "resolved_path": "source/Bone.nif"}]}}));
    let output = "Meshes/BACUP_Static/SetDressing/Bone.nif";
    world.decisions.push(("fo76_misc_static_model_variant".into(),
        json!({"source_path": "Meshes/SetDressing/Bone.nif", "output_subpath": output}).to_string()));
    for primary in [true, false] {
        let assets = if primary { json!({"assets": [0]}) } else { json!({"assets": []}) };
        let params = nif_params(&world, &[Value::Null, assets]).unwrap();
        let rows = params["nif_paths"].as_array().unwrap();
        assert_eq!(rows.len(), if primary { 2 } else { 1 });
        let variant = rows.iter().find(|e| e["output_subpath"] == output).unwrap();
        assert_eq!(variant["resolved_path"], "source/Bone.nif");
        assert_eq!(variant["strip_cloth"], true);
        assert_eq!(variant["movable_world_model"], false);
    }
}

#[test]
fn oblivion_shared_wearable_ground_mesh_keeps_its_output_namespace() {
    let mut world = World::new(&json!({"input": {"orch": {"source_game": "oblivion", "target_game": "fo4"},
        "assets": [{"asset_type": "nif", "source_path": "Meshes/Clothes/Ring/RingSilver.nif", "output_subpath": "Meshes/Oblivion/Clothes/Ring/RingSilver.nif"}]}}));
    world.decisions.push(("oblivion_wearable_ground_variant".into(), json!({"source_path": "clothes\\ring\\ringsilver.NIF"}).to_string()));
    let params = nif_params(&world, &[]).unwrap();
    let entries = params["nif_paths"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    let ground = entries.iter().find(|e| e["oblivion_ground_model"] == true).unwrap();
    assert_eq!(ground["output_subpath"], "Meshes/Oblivion/Clothes/Ring/RingSilver.nif");
    assert_eq!(ground["source_path"], entries.iter().find(|e| e["oblivion_ground_model"] != true).unwrap()["source_path"]);
}

#[test]
fn oblivion_melee_weapon_models_reach_the_nif_stage_flagged() {
    let mut world = World::new(&json!({"input": {"orch": {"source_game": "oblivion", "target_game": "fo4"},
        "assets": [{"asset_type": "nif", "source_path": "Meshes/Clutter/Farm/Hoe01.nif"}, {"asset_type": "nif", "source_path": "Meshes/Clutter/Farm/Bucket01.nif"}]}}));
    world.decisions.push(("oblivion_melee_model".into(), json!({"source_path": "Clutter\\Farm\\Hoe01.NIF"}).to_string()));
    let params = nif_params(&world, &[]).unwrap();
    let roles: Vec<_> = params["nif_paths"].as_array().unwrap().iter().map(|e| (e["source_path"].clone(), e["weapon_role"].clone())).collect();
    assert_eq!(roles, [(json!("Meshes/Clutter/Farm/Hoe01.nif"), json!("oblivion_melee")), (json!("Meshes/Clutter/Farm/Bucket01.nif"), Value::Null)]);
}

#[test]
fn starfield_native_creature_meshes_skin_onto_their_converted_skeleton() {
    let mut world = World::new(&json!({"input": {"orch": {"source_game": "starfield", "target_game": "fo4"},
        "assets": [
            {"asset_type": "nif", "source_path": "Meshes/Actors/Terrormorph/Mesh/Base/Base.nif"},
            {"asset_type": "nif", "source_path": "Meshes/Actors/Terrormorph/CharacterAssets/skeleton_ref.nif"},
            {"asset_type": "nif", "source_path": "Meshes/Actors/Human/Body.nif"}]}}));
    world.decisions.push(("starfield_native_creature".into(), json!({"actor_dir": "terrormorph", "attack_events": ["MeleeAttack01"]}).to_string()));
    let params = nif_params(&world, &[]).unwrap();
    let entries = params["nif_paths"].as_array().unwrap();
    let entry = |part: &str| entries.iter().find(|e| e["source_path"].as_str().unwrap().contains(part)).unwrap();
    let skeleton = entry("Base.nif")["target_skeleton"].as_str().unwrap().replace('\\', "/");
    assert!(skeleton.ends_with("data/meshes/Actors/B21_SFTerrormorph/CharacterAssets/skeleton.nif"), "{skeleton}");
    assert!(entry("skeleton_ref").get("target_skeleton").is_none(), "character assets keep no target");
    assert!(entry("Human").get("target_skeleton").is_none());
}

#[test]
fn starfield_animated_model_carries_its_record_graph_to_the_nif_entry() {
    let mut world = World::new(&json!({"input": {"orch": {"source_game": "starfield", "target_game": "fo4"},
        "assets": [{"asset_type": "nif", "source_path": "Meshes/Doors/A/A.nif"}, {"asset_type": "nif", "source_path": "Meshes/Rock.nif"}]}}));
    let graph = |rig: &str| json!({"model": "Doors\\A\\a.NIF", "rig": rig, "animations": "doors\\a\\animations", "open_close": true}).to_string();
    world.decisions.push(("starfield_animated_model".into(), graph("doors\\a\\characterassets\\skeleton.rig")));
    world.decisions.push(("starfield_animated_model".into(), graph("other\\skeleton.rig")));
    let params = nif_params(&world, &[]).unwrap();
    let entries = params["nif_paths"].as_array().unwrap();
    let door = entries.iter().find(|e| e["source_path"].as_str().unwrap().contains("A.nif")).unwrap();
    assert_eq!(door["starfield_animation"], json!({"rig": "doors\\a\\characterassets\\skeleton.rig", "animations": "doors\\a\\animations", "open_close": true}));
    assert!(entries.iter().find(|e| e["source_path"].as_str().unwrap().contains("Rock")).unwrap().get("starfield_animation").is_none());
}

#[test]
fn starfield_weapon_receiver_takes_its_records_animation_folder() {
    let mut world = World::new(&json!({"input": {"orch": {"source_game": "starfield", "target_game": "fo4"},
        "assets": [{"asset_type": "nif", "source_path": "Meshes/Weapons/Bullpup/Bullpup_Receiver.nif"}, {"asset_type": "nif", "source_path": "Meshes/Weapons/Bullpup/Bullpup_Grip.nif"}]}}));
    let receiver = |animation: &str| json!({"animation": animation, "receiver": "Weapons\\Bullpup\\Bullpup_Receiver.nif"}).to_string();
    world.decisions.push(("starfield_weapon_receiver".into(), receiver("grendel")));
    world.decisions.push(("starfield_weapon_receiver".into(), receiver("other")));
    let params = nif_params(&world, &[]).unwrap();
    let entries = params["nif_paths"].as_array().unwrap();
    let entry = |part: &str| entries.iter().find(|e| e["source_path"].as_str().unwrap().contains(part)).unwrap();
    assert_eq!(entry("Receiver")["starfield_weapon_animation"], json!("grendel"), "the first weapon decides");
    assert!(entry("Grip").get("starfield_weapon_animation").is_none());
}

#[test]
fn starfield_weapon_meshes_convert_as_modular_weapons() {
    let world = World::new(&json!({"input": {"orch": {"source_game": "starfield", "target_game": "fo4"},
        "assets": [
            {"asset_type": "nif", "source_path": "Meshes/Weapons/AR99/AR99_Receiver.nif"},
            {"asset_type": "nif", "source_path": "Meshes/Weapons/AR99/AR99_Mag.nif"},
            {"asset_type": "nif", "source_path": "Meshes/SetDressing/Crate.nif"}]}}));
    let params = nif_params(&world, &[]).unwrap();
    let entries = params["nif_paths"].as_array().unwrap();
    let role = |part: &str| entries.iter().find(|e| e["source_path"].as_str().unwrap().contains(part)).unwrap().get("weapon_role").cloned();
    assert_eq!(role("Receiver"), Some(json!("gun")));
    assert_eq!(role("Mag"), Some(json!("gun")));
    assert_eq!(role("Crate"), None);
}
