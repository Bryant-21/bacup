//! Real-data asset plan dump (ignored test): collects one source plugin's assets, builds every
//! wave's stages and writes them, for plan-equality runs against another build.
//!
//! `MK_PLAN_SOURCE_GAME`, `MK_PLAN_TARGET_GAME`, `MK_PLAN_SOURCE_PLUGIN`, `MK_PLAN_SOURCE_DATA_DIR`,
//! `MK_PLAN_TARGET_EXTRACTED`, `MK_PLAN_TARGET_DATA`, `MK_PLAN_CATALOG`, `MK_PLAN_CACHE`, `MK_PLAN_OUT`;
//! `MK_PLAN_NATIVE_OVERWRITE=1` builds the native-overwrite set with a native run (FO76).

use std::io::Write;
use std::path::PathBuf;

use serde_json::{Value, json};

use super::node::{PlanNode, plan_stages};
use super::pair::AssetWaveToggles;
use super::planner::{AssetPlanner, NoAssetPolicy, PlanInputs, AssetPolicy, WaveRunIds};
use super::planner_late::WaveA4Inputs;
use crate::api::{FinalReport, LogLevel, PhaseProgress};
use crate::asset_phases::nif_options::NifSkinInputs;
use crate::asset_phases::params::nifs::DecisionView;
use crate::asset_phases::target_dedupe::{TargetDedupe, TargetIndexLookup};
use crate::model::models::{ConversionSummary, PluginPortRequest};
use crate::system::run_diagnostics::RunnerSink;
use crate::system::target_assets::TargetAssetStore;
use crate::unified::record::collect_assets::collect_assets_native;
use crate::unified::record::setup::build_context;
use crate::unified::record::track::SharedStore;

struct LogRunner(std::sync::Mutex<std::fs::File>);

impl RunnerSink for LogRunner {
    fn is_cancelled(&self) -> bool {
        false
    }
    fn emit_log(&self, level: LogLevel, message: &str) {
        let _ = writeln!(self.0.lock().unwrap(), "{level:?} {message}");
    }
    fn emit_status(&self, _: &str) {}
    fn emit_phase_start(&self, _: &PhaseProgress) {}
    fn emit_item_progress(&self, _: &PhaseProgress) {}
    fn emit_phase_complete(&self, _: &PhaseProgress) {}
    fn emit_complete(&self, _: &str, _: &FinalReport) {}
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn env_path(name: &str) -> Option<PathBuf> {
    env(name).map(PathBuf::from)
}

const IDS: WaveRunIds = WaveRunIds { textures: Some(1), nifs: Some(2), havok: Some(3), sounds: Some(4) };

fn slot_name(id: u64) -> &'static str {
    ["?", "textures", "nifs", "havok", "sounds"].get(id as usize).copied().unwrap_or("?")
}

fn named_runs(nodes: &[PlanNode], mod_path: &str) -> Vec<Value> {
    let mut stages: Vec<Value> = plan_stages(nodes, mod_path).iter().map(|s| serde_json::to_value(s).unwrap()).collect();
    for stage in &mut stages {
        let id = stage["run_id"].as_u64().unwrap_or(0);
        stage["run_id"] = json!(slot_name(id));
    }
    stages
}

fn native_overwrite(request: &PluginPortRequest, conversion: &crate::model::models::ConversionContext) -> Vec<String> {
    use conversion_native::api::run::{self as native_run, CreateRunParams, RunTarget};
    use conversion_native::run::RunConfig;
    let config = RunConfig {
        output_plugin_name: conversion.output_plugin_name.clone(),
        is_whole_plugin: true,
        conversion_workers: conversion.conversion_workers,
        native_assets: conversion.native_assets,
        replace_fo4_materials: conversion.replace_fo4_materials,
        base_asset_namespace: conversion.base_asset_namespace.clone(),
        base_asset_relocation_mesh_roots: conversion.base_asset_relocation_mesh_roots.clone(),
        target_data_dir: conversion.target_data_dir.clone(),
        target_extracted_dir: conversion.target_extracted_dir.clone(),
        source_extracted_dir: conversion.source_data_dir.clone(),
        mod_path: Some(conversion.mod_path.clone()),
        ..RunConfig::default()
    };
    let id = native_run::create_run_from_paths(CreateRunParams {
        source: request.source_game,
        target: request.target_game,
        source_plugin_path: Some(request.source_plugins[0].clone()),
        target_plugin: RunTarget::New { plugin_name: conversion.output_plugin_name.clone() },
        master_plugin_paths: Vec::new(),
        source_strings_dir: None,
        config,
    })
    .unwrap();
    let paths = native_run::native_overwrite_paths(&id).unwrap();
    drop(id);
    paths
}

#[test]
#[ignore]
fn dump_real_asset_plan() {
    let (Some(source), Some(target), Some(plugin), Some(out)) = (
        env("MK_PLAN_SOURCE_GAME"),
        env("MK_PLAN_TARGET_GAME"),
        env_path("MK_PLAN_SOURCE_PLUGIN"),
        env_path("MK_PLAN_OUT"),
    ) else {
        panic!("set MK_PLAN_SOURCE_GAME, MK_PLAN_TARGET_GAME, MK_PLAN_SOURCE_PLUGIN, MK_PLAN_OUT");
    };
    std::fs::create_dir_all(&out).unwrap();
    let runner = LogRunner(std::sync::Mutex::new(std::fs::File::create(out.join("log.txt")).unwrap()));
    let game = |name: &str| conversion_native::game::Game::from_str(name).unwrap();
    let mut request = PluginPortRequest::new(game(&source), game(&target), vec![plugin.clone()], out.join("mods"));
    request.source_data_dir = env_path("MK_PLAN_SOURCE_DATA_DIR");
    request.target_extracted_dir = env_path("MK_PLAN_TARGET_EXTRACTED");
    request.target_data_dir = env_path("MK_PLAN_TARGET_DATA");
    let fo76 = source == "fo76" && target == "fo4";
    let o = &mut request.options;
    o.translate_records = false;
    o.convert_nifs = true;
    o.convert_textures = true;
    o.convert_materials = true;
    o.convert_havok = true;
    o.convert_animations = true;
    o.synthesize_drivers = true;
    o.copy_sounds = true;
    o.native_assets = fo76;
    o.replace_fo4_materials = fo76;
    o.convert_precombined_nifs = !fo76;
    o.conversion_workers = Some(16);

    let started = std::time::Instant::now();
    let mut ctx = build_context(&request, &runner).unwrap();
    let collected = collect_assets_native(&request, &plugin, &mut ctx, None, &runner).unwrap();
    runner.emit_log(LogLevel::Info, &format!("dump: collected {} in {:.1}s", collected.assets.len(), started.elapsed().as_secs_f64()));
    let mut lines = std::io::BufWriter::new(std::fs::File::create(out.join("assets.txt")).unwrap());
    for asset in &collected.assets {
        writeln!(lines, "{asset:?}").unwrap();
    }
    drop(lines);

    let overwrite: Vec<String> =
        if env("MK_PLAN_NATIVE_OVERWRITE").is_some() { native_overwrite(&request, &ctx.conversion) } else { Vec::new() };
    std::fs::write(out.join("native_overwrite.txt"), overwrite.join("\n")).unwrap();

    let conversion = &ctx.conversion;
    let mut dedupe = TargetDedupe::default();
    dedupe.use_base_game_assets = true;
    dedupe.target_is_fo4 = target == "fo4";
    dedupe.apply_source_prefix = source != "fo4";
    dedupe.source_game = source.clone();
    dedupe.target_game = target.clone();
    dedupe.target_extracted_dir = conversion.target_extracted_dir.clone();
    dedupe.target_store = ctx.target_asset_store.clone().map(|s| Box::new(SharedStore(s)) as Box<dyn TargetAssetStore>);
    dedupe.target_index = ctx.target_asset_index.clone().map(|index| {
        Box::new(move |path: &str, kind: &str| index.has_asset(path, kind)) as TargetIndexLookup
    });
    dedupe.native_overwrite = overwrite.iter().map(|p| p.to_lowercase()).collect();
    dedupe.mod_path = ctx.mod_path.clone();

    let maps_dir = PathBuf::from("<maps>");
    let skin = NifSkinInputs::new(maps_dir);
    let toggles = AssetWaveToggles::default();
    let mut builder = AssetPlanner::new(
        &source,
        &target,
        toggles,
        IDS,
        &runner,
        Some(16),
        ConversionSummary { mod_path: conversion.mod_path.to_string_lossy().into_owned(), ..ConversionSummary::default() },
    );
    let decisions: Vec<DecisionView> = Vec::new();
    let store = ctx.target_asset_store.clone();
    let mut inputs = PlanInputs {
        ctx: conversion,
        assets: &collected.assets,
        translate_records: true,
        source_extracted_dir: None,
        extracted_dir: None,
        decisions: &decisions,
        weapon_metadata_rows: &[],
        skin: &skin,
        target_store: store.as_deref().map(|s| s as &dyn TargetAssetStore),
        dedupe: &mut dedupe,
        forced_output: None,
        forced_base: None,
        policies: &NoAssetPolicy as &dyn AssetPolicy,
    };
    let mod_path = conversion.mod_path.to_string_lossy().into_owned();
    let mut waves = serde_json::Map::new();
    let a1 = builder.build_wave_a1(&mut inputs).unwrap();
    waves.insert("A1".into(), json!(named_runs(&a1, &mod_path)));
    let a2 = builder.build_wave_a2(&mut inputs).unwrap();
    waves.insert("A2".into(), json!(named_runs(&a2, &mod_path)));
    let a3 = builder.build_wave_a3(&mut inputs, &[]).unwrap();
    waves.insert("A3".into(), json!(named_runs(&a3, &mod_path)));
    let a4 = builder.build_wave_a4(&mut inputs, &WaveA4Inputs::default()).unwrap();
    waves.insert("A4".into(), json!(named_runs(&a4, &mod_path)));
    // First position, last value per key.
    let mut skip_map = serde_json::Map::new();
    for skip in &builder.skips {
        let key = skip.source_path.replace('\\', "/");
        let entry = json!({"strategy": skip.reason.strategy(), "source_path": key, "reason": skip.reason.reason()});
        skip_map.insert(key, entry);
    }
    let skips: Vec<Value> = skip_map.values().cloned().collect();
    let dump = json!({
        "waves": waves,
        "skips": skips,
        "summary": format!("{:?}", builder.planning_summary),
    });
    std::fs::write(out.join("plan.json"), serde_json::to_string_pretty(&dump).unwrap()).unwrap();
    runner.emit_log(LogLevel::Info, &format!("dump: done in {:.1}s", started.elapsed().as_secs_f64()));
}
