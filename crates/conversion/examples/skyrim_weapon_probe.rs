//! The Skyrim SE → FO4 weapon animation path on the real Skyrim.esm, without a regen: the record translation maps, the whole-plugin
//! translate (TranslateV2) and ConvertSkyrimWeaponAnimations, as the unified record track runs them. Prints, per Skyrim animation type,
//! how many source WEAPs got a registered subgraph profile (ready) and how many did not (blocked), plus the phase's RACE/KYWD record
//! counts and staged assets. The target plugin is saved for `modkit esp get-record --authoring`.
//!
//! cargo run -p conversion_native --release --example skyrim_weapon_probe -- <Skyrim.esm> <Strings dir>
//!     <extracted skyrimse> <extracted fo4> <Fallout4.esm> <work dir>
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use conversion_native::api::run::{CreateRunParams, RunTarget, SaveTargetParams, create_run_from_paths, run_phase, save_target};
use conversion_native::game::Game;
use conversion_native::phase::{DispatchParams, PhaseId};
use conversion_native::run::RunConfig;
use serde_json::{Value, json};

const TYPES: [&str; 10] =
    ["HandToHand", "1HSword", "Dagger", "1HAxe", "Mace", "2HSword", "2HAxe", "Bow", "Staff", "Crossbow"];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [skyrim, strings, source_extracted, fo4, fo4_esm, work] = args.as_slice() else {
        return Err("usage: skyrim_weapon_probe <Skyrim.esm> <Strings dir> <extracted skyrimse> <extracted fo4> <Fallout4.esm> <work dir>".into());
    };
    let work = PathBuf::from(work);
    std::fs::create_dir_all(&work)?;
    let started = std::time::Instant::now();

    let source = conv_core::plugin::Plugin::open(Path::new(skyrim))?;
    let mut by_type = BTreeMap::<u8, BTreeSet<u32>>::new();
    for &form_id in source.form_ids(b"WEAP") {
        let Some(record) = source.read(form_id) else { continue };
        if let Some(dnam) = record.subs.iter().find(|sub| &sub.sig == b"DNAM") {
            by_type.entry(dnam.data.first().copied().unwrap_or(0)).or_default().insert(form_id & 0x00FF_FFFF);
        }
    }

    let plugin_name = "B21_SkyrimWeaponProbe.esm".to_string();
    let run = create_run_from_paths(CreateRunParams {
        source: Game::SkyrimSe,
        target: Game::Fo4,
        source_plugin_path: Some(PathBuf::from(skyrim)),
        target_plugin: RunTarget::New { plugin_name: plugin_name.clone() },
        master_plugin_paths: vec![PathBuf::from(fo4_esm)],
        source_strings_dir: Some(PathBuf::from(strings)),
        config: RunConfig { output_plugin_name: plugin_name.clone(), is_whole_plugin: true, ..RunConfig::default() },
    })?;
    let dispatch = |params| DispatchParams {
        mod_path: work.clone(),
        source_extracted_dir: PathBuf::from(source_extracted),
        target_extracted_dir: Some(PathBuf::from(fo4)),
        target_data_dir: None,
        params,
    };
    run_phase(&run, PhaseId::RecordTranslationMaps, dispatch(json!({"validate_only": false})))?;
    let translated = run_phase(&run, PhaseId::TranslateV2, dispatch(json!({})))?;
    println!("translate {:.0}s: records_added={}", started.elapsed().as_secs_f64(), translated.records_added);
    let phase = run_phase(&run, PhaseId::ConvertSkyrimWeaponAnimations, dispatch(json!({"mod_prefix": "B21_Skyrim"})));
    match &phase {
        Ok(report) => println!(
            "weapon animations {:.0}s: records_added={} records_changed={} assets_written={}",
            started.elapsed().as_secs_f64(),
            report.records_added,
            report.records_changed,
            report.assets_written
        ),
        Err(error) => println!("weapon animations FAILED: {error}"),
    }
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(work.join("debug/skyrim_weapon_animations.json")).unwrap_or_default())
            .unwrap_or(Value::Null);
    let ready: BTreeSet<u32> = manifest["profiles"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p["source"].as_str())
        .filter_map(|s| u32::from_str_radix(s.split('@').next()?, 16).ok())
        .collect();
    let (mut total_ready, mut total_blocked) = (0, 0);
    for (kind, ids) in &by_type {
        let hit = ids.iter().filter(|id| ready.contains(id)).count();
        total_ready += hit;
        total_blocked += ids.len() - hit;
        let sample: Vec<String> = ids.iter().filter(|id| !ready.contains(id)).take(4).map(|id| format!("{id:06X}")).collect();
        println!(
            "{:>10}: {:4} source WEAP, {:4} ready, {:4} blocked {:?}",
            TYPES.get(*kind as usize).copied().unwrap_or("?"),
            ids.len(),
            hit,
            ids.len() - hit,
            sample
        );
    }
    println!("total: ready={total_ready} blocked={total_blocked} clip receipts={}", manifest["clips"].as_array().map_or(0, Vec::len));
    // Hand states: a spec without a source clip, or a graph the surgery cannot anchor, fails the phase above.
    for (kind, label) in [("dual_wield", "3rd"), ("dual_wield", "1st"), ("magic", "3rd"), ("magic", "1st")] {
        let staged = &manifest["hand_states"][kind][label];
        let graphs: usize = staged["graphs"].as_object().map_or(0, |sets| sets.values().filter_map(Value::as_object).map(|g| g.len()).sum());
        let missing = staged["clips"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|clip| !work.join("data/meshes").join(clip).is_file())
            .count();
        println!(
            "hand states {kind} {label}: clips={} (missing on disk {missing}) graph sets={} cloned graphs={graphs}",
            staged["clips"].as_array().map_or(0, Vec::len),
            staged["graphs"].as_object().map_or(0, |sets| sets.len()),
        );
    }
    save_target(&run, SaveTargetParams { output_path: Some(work.join(&plugin_name)), emit_authoring_yaml: false, run_nvnm_validator: false, preserve_target_identity: false })?;
    println!("saved {} in {:.0}s", work.join(&plugin_name).display(), started.elapsed().as_secs_f64());
    phase.map(|_| ()).map_err(Into::into)
}
