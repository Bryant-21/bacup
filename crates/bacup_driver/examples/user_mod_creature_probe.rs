//! The creature conversion of one third-party plugin on top of an already-converted base, without a regen: the
//! mapper seed a `--user-mod` run builds (`regen::user_mod::seed_from_paths`), then the record maps, the creature
//! dependency plan, `translate_v2`, and creature corpus discovery and execution, in the record track's order.
//! Everything is written under `<work dir>`; nothing is saved to a plugin. Prints each family's terminal
//! (ready / blocked) and the blocker codes from the preparation registry.
//!
//! cargo run -p bacup_driver --release --example user_mod_creature_probe -- <fnv|fo3|skyrimse> <mod plugin>
//!     <source game Data dir> <converted base plugin> <extracted source> <extracted fo4> <FO4 Data> <work dir>
//!     [workers] [--no-execute] [--weapons] [--asset-root=<dir>]...
//!
//! The mod's folder is its first asset root; each `--asset-root` (its unpacked archives) follows it. `--weapons`
//! runs `translate_v2` and the fixups instead of the creature phases, and prints whether translation mapped every
//! source WEAP.
//!
//! shortcut: the FNV/FO3 scripting phases are not run, so a creature with a script is blocked on its missing PEX;
//! run a regen to judge those.
use std::path::{Path, PathBuf};

use bacup_driver::model::user_mod::read_masters;
use bacup_driver::regen::user_mod::{UserModPaths, seed_from_paths};
use conversion_native::api::run::{CreateRunParams, RunTarget, create_run_from_paths, drain_decisions, run_phase, target_form_keys, weapon_metadata};
use conversion_native::game::Game;
use conversion_native::phase::{DispatchParams, PhaseId};
use conversion_native::run::RunConfig;
use serde_json::json;

const FO4_MASTERS: [&str; 8] =
    ["Fallout4.esm", "DLCRobot.esm", "DLCworkshop01.esm", "DLCCoast.esm", "DLCworkshop02.esm", "DLCworkshop03.esm", "DLCNukaWorld.esm", "XDI.esm"];
const DEBUG_DIR: &str = "debug/creature_corpus";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [game, plugin, source_data, base, extracted, fo4_extracted, fo4_data, work, rest @ ..] = args.as_slice() else {
        return Err("usage: <fnv|fo3|skyrimse> <mod plugin> <source game Data dir> <converted base plugin> <extracted source> <extracted fo4> <FO4 Data> <work dir> [workers] [--no-execute]".into());
    };
    let source = Game::from_str(game).ok_or("unknown source game")?;
    let workers = rest.iter().find_map(|arg| arg.parse().ok()).unwrap_or(8usize);
    let execute = !rest.iter().any(|arg| arg == "--no-execute");
    let weapons = rest.iter().any(|arg| arg == "--weapons");
    let (plugin, base, extracted, fo4_data, work) = (PathBuf::from(plugin), PathBuf::from(base), PathBuf::from(extracted), PathBuf::from(fo4_data), PathBuf::from(work));
    std::fs::create_dir_all(&work)?;
    let asset_roots: Vec<PathBuf> =
        plugin.parent().map(Path::to_path_buf).into_iter().chain(rest.iter().filter_map(|arg| arg.strip_prefix("--asset-root=")).map(PathBuf::from)).collect();
    let started = std::time::Instant::now();

    let base_masters = read_masters(&plugin)?.into_iter().map(|name| (name.clone(), Path::new(source_data).join(name))).collect();
    let base_root = base.parent().unwrap_or(Path::new("."));
    let (seed, _) = seed_from_paths(&UserModPaths { plugin: plugin.clone(), base_plugin: Some(base.clone()), base_masters, assets_only: false, regen_master_lod: false, maps_dir: None }, base_root)?;
    println!("seed {:.0}s: by EditorID {} by object id {} unmapped {}", started.elapsed().as_secs_f64(), seed.by_editor_id, seed.by_object_id, seed.unmapped);

    let output = plugin.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let base_name = base.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let strings = plugin.parent().unwrap_or(Path::new(".")).join("Strings");
    let run = create_run_from_paths(CreateRunParams {
        source,
        target: Game::Fo4,
        source_plugin_path: Some(plugin),
        target_plugin: RunTarget::New { plugin_name: output.clone() },
        master_plugin_paths: FO4_MASTERS.iter().map(|name| fo4_data.join(name)).chain([base]).collect(),
        source_strings_dir: strings.is_dir().then_some(strings),
        config: RunConfig {
            use_base_game_assets: true,
            preserve_source_ids: true,
            output_plugin_name: output,
            is_whole_plugin: true,
            mod_path: Some(work.clone()),
            source_extracted_dir: Some(extracted.clone()),
            target_extracted_dir: Some(PathBuf::from(fo4_extracted)),
            target_data_dir: Some(fo4_data.clone()),
            conversion_workers: Some(workers),
            target_master_names: FO4_MASTERS.map(String::from).into_iter().chain([base_name.clone()]).collect(),
            converted_masters: vec![base_name],
            mapper_seed: seed.rows,
            user_mod_base_settings: seed.settings,
            user_mod_base_body_parts: seed.body_parts,
            retargeted_source_weapons: seed.weapons,
            user_mod_asset_roots: asset_roots,
            user_mod: true,
            ..RunConfig::default()
        },
    })?;
    let step = |name: &str, phase, params| -> Result<(), Box<dyn std::error::Error>> {
        let dispatch = DispatchParams {
            mod_path: work.clone(),
            source_extracted_dir: extracted.clone(),
            target_extracted_dir: Some(PathBuf::from(fo4_extracted)),
            target_data_dir: Some(fo4_data.clone()),
            params,
        };
        let report = run_phase(&run, phase, dispatch).map_err(|error| format!("{name}: {error}"))?;
        println!("{name} {:.0}s: changed {} deferred {} dropped {} warnings {}", started.elapsed().as_secs_f64(), report.records_changed, report.records_deferred, report.records_dropped, report.warnings);
        Ok(())
    };
    step("record_translation_maps", PhaseId::RecordTranslationMaps, json!({"validate_only": false}))?;
    if weapons {
        step("translate_v2", PhaseId::TranslateV2, json!({}))?;
        let decisions = drain_decisions(&run)?;
        step("fixups_v2", PhaseId::FixupsV2, json!({}))?;
        return summarize_weapons(&run, &decisions);
    }
    step("plan_creature_dependencies", PhaseId::PlanCreatureDependencies, json!({"debug_dir": DEBUG_DIR}))?;
    step("translate_v2", PhaseId::TranslateV2, json!({}))?;
    let discovery = step("discover_creature_corpus", PhaseId::DiscoverCreatureCorpus, json!({"profile": "all_creatures_v1", "debug_dir": DEBUG_DIR}));
    summarize(&work.join(DEBUG_DIR))?;
    discovery?;
    if execute {
        step("execute_creature_corpus", PhaseId::ExecuteCreatureCorpus, json!({"plan_path": format!("{DEBUG_DIR}/plan.json"), "mode": "strict"}))?;
    }
    Ok(())
}

fn summarize(debug: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let registry = debug.join("live_preparation_registry.json");
    if !registry.is_file() {
        println!("no preparation registry under {}", debug.display());
        return Ok(());
    }
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&registry)?)?;
    let mut codes = std::collections::BTreeMap::<String, usize>::new();
    for family in value["terminals"].as_array().into_iter().flatten() {
        let members = family["member_source_keys"].as_array().map_or(0, Vec::len);
        println!("  {} family {} ({members} creatures)", family["disposition"].as_str().unwrap_or("?"), family["family_id"].as_str().unwrap_or("?"));
        for blocker in family["blockers"].as_array().into_iter().flatten() {
            let detail: String = blocker["detail"].as_str().unwrap_or("").chars().take(160).collect();
            *codes.entry(format!("{}: {detail}", blocker["code"].as_str().unwrap_or("?"))).or_default() += 1;
        }
    }
    println!("registry {}: {} creatures ready, {} blocked", registry.display(), value["ready_candidate_count"], value["blocked_candidate_count"]);
    let mut rows: Vec<_> = codes.into_iter().collect();
    rows.sort_by(|a, b| b.1.cmp(&a.1));
    for (code, count) in rows.iter().take(40) {
        println!("  blocker {count:4} {code}");
    }
    Ok(())
}

/// Every source WEAP of the mod and whether translation mapped it into the output.
fn summarize_weapons(run: &conversion_native::run::OwnedRun, decisions: &[(String, String)]) -> Result<(), Box<dyn std::error::Error>> {
    let rows = weapon_metadata(run)?;
    // Rows spell keys `Plugin:OBJID`; the mapper lookup takes `OBJID:Plugin`.
    let keys: Vec<String> = rows.iter().map(|row| row.source_form_key.rsplit_once(':').map_or(row.source_form_key.clone(), |(plugin, id)| format!("{id}:{plugin}"))).collect();
    let mapped = target_form_keys(run, &keys)?;
    let mut tally = std::collections::BTreeMap::<String, usize>::new();
    for (row, target) in rows.iter().zip(&mapped) {
        let outcome = format!("{} {}", if row.weapon_role.is_empty() { "other" } else { &row.weapon_role }, if target.is_some() { "mapped" } else { "not mapped" });
        println!("  {} {} {outcome} -> {}", row.source_form_key, row.editor_id, target.as_deref().unwrap_or("-"));
        *tally.entry(outcome).or_default() += 1;
    }
    println!("{} source WEAP", rows.len());
    for (outcome, count) in &tally {
        println!("  {count:4} {outcome}");
    }
    let mut dropped = std::collections::BTreeMap::<&str, usize>::new();
    for (kind, message) in decisions {
        if message.contains("WEAP") || kind.contains("weap") {
            *dropped.entry(kind.as_str()).or_default() += 1;
        }
    }
    for (kind, count) in dropped {
        println!("  translate decision {count:4} {kind}");
    }
    Ok(())
}

