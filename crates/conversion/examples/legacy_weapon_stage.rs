//! Stage FNV/FO3 weapons the way a regen does, without a regen: weapon NIF conversion, 1P/3P actor
//! clips from the source KFs, per-weapon behaviour graph wrappers, moving-part graphs and textures.
//!
//! cargo run -p conversion_native --example legacy_weapon_stage -- <spec.json> <manifest_out.json>
//! spec: {"fo4": extracted FO4 dir, "mod": out mod root, "ns": "B21_AB_Weapons",
//!   "weapons": [{"id", "source_roots": [extracted dirs, primary first], "fields": WeaponAnimationFields,
//!     "model": "weapons/x/y.nif" (relative to meshes), "role": "gun"|"melee",
//!     "donor_graphs": [[0|1, "Actors\\Character\\Behaviors\\X.hkx"], ...],
//!     "sounds": {source SOUN EditorID: target SNDR EditorID} (optional)}]}

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use conversion_native::game::Game;
use conversion_native::phase::animations::{stage_model_parts, stage_weapon_actor_assets};
use conv_anims::weapon_events::WeaponAnimationFields;
use conversion_native::phase::textures_v2::ConvertTexturesV2Phase;
use conversion_native::phase::gamebryo_nifs::ConvertGamebryoNifsPhase;
use conversion_native::phase::{Phase, PhaseCtx, PhaseEvent, PhaseReport};
use conversion_native::run::{RunConfig, RunError, RunParams, create_run};
use conversion_native::sinks::{LooseSink, SinkSet, TerrainSidecarSink};
use conv_anims::weapon_events::WeaponPerspective;
use nif_core_native::model::{NifFile, NifValue};
use serde_json::{Value, json};

fn textures(nif: &std::path::Path, out: &mut Vec<String>) {
    let nif = NifFile::load(nif.to_path_buf()).unwrap();
    for block in &nif.blocks {
        if let Some(NifValue::Array(values)) = block.get_field("Textures") {
            out.extend(values.iter().filter_map(|v| match v {
                NifValue::String(s) if !s.is_empty() => Some(s.clone()),
                _ => None,
            }));
        }
    }
}

fn run_phase(phase: &dyn Phase, mod_path: &Path, fo4: &Path, source: &Path, ns: &str, params: &Value) -> PhaseReport {
    let owned = create_run(RunParams {
        source: if source.to_string_lossy().to_ascii_lowercase().ends_with("fo3") { Game::Fo3 } else { Game::Fnv },
        target: Game::Fo4,
        source_handle_id: 9999,
        target_handle_id: 9998,
        master_handle_ids: vec![],
        config: RunConfig { output_plugin_name: format!("{ns}.esp"), ..Default::default() },
    })
    .unwrap();
    let sink = Arc::new(SinkSet {
        ba2: None,
        loose: LooseSink { enabled: true, mod_root: mod_path.to_path_buf() },
        terrain: TerrainSidecarSink::default(),
    });
    let cancel = AtomicBool::new(false);
    let report = owned
        .with(|run| {
            run.output_sink = Some(Arc::clone(&sink));
            let mut ctx = PhaseCtx {
                run,
                mod_path,
                source_extracted_dir: source,
                target_extracted_dir: Some(fo4),
                target_data_dir: None,
                params,
                cancel: &cancel,
            };
            phase.run(&mut ctx).map_err(|e| RunError::InvalidConfig(e.to_string()))
        })
        .unwrap();
    while let Ok(event) = owned.events.try_recv() {
        if let PhaseEvent::Log { level, message, .. } = event {
            println!("[{level:?}] {message}");
        }
    }
    report
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let spec: Value = serde_json::from_slice(&std::fs::read(&args[1]).unwrap()).unwrap();
    let fo4 = PathBuf::from(spec["fo4"].as_str().unwrap());
    let mod_path = PathBuf::from(spec["mod"].as_str().unwrap());
    let ns = spec["ns"].as_str().unwrap();
    let meshes = mod_path.join("data/meshes");
    let maps = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/embedded/translation_maps");
    let mut manifest = json!({"weapons": {}});
    let mut by_root: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for weapon in spec["weapons"].as_array().unwrap() {
        let id = weapon["id"].as_str().unwrap();
        let roots: Vec<PathBuf> = weapon["source_roots"].as_array().unwrap().iter().map(|r| PathBuf::from(r.as_str().unwrap())).collect();
        let fields: WeaponAnimationFields = serde_json::from_value(weapon["fields"].clone()).unwrap();
        let model = weapon["model"].as_str().unwrap();
        let source_nif = roots.iter().map(|r| r.join("meshes").join(model)).find(|p| p.is_file()).unwrap();
        let converted = meshes.join(format!("Weapons/{ns}/{id}/Converted.nif"));
        // The regen's own Gamebryo NIF phase: inline FNV texture sets become a BGSM whose smooth-spec map is the _s built from the normal and the _m environment mask.
        let report = run_phase(&ConvertGamebryoNifsPhase, &mod_path, &fo4, &roots[0], ns, &json!({
            "nif_paths": [{"source_path": format!("Weapons/{ns}/{id}/Converted.nif"),
                "resolved_path": source_nif.to_string_lossy(), "weapon_role": weapon["role"]}],
            "material_out_rel": format!("materials/{ns}/gamebryo"),
            "translation_maps_dir": maps.to_string_lossy(),
        }));
        assert!(report.items_failed == 0, "{id}: Gamebryo NIF conversion failed");
        let donors: Vec<(u16, String)> = weapon["donor_graphs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| (d[0].as_u64().unwrap() as u16, d[1].as_str().unwrap().to_string()))
            .collect();
        if donors.is_empty() {
            // Thrown weapons: FO4 throws grenades from the held weapon's own subgraph; only the model converts.
            manifest["weapons"][id] = json!({"actor": null, "models": {"World": {"path": format!(r"Weapons\{ns}\{id}\Converted.nif")}},
                "nif_warnings": report.warnings});
            let mut tex = Vec::new();
            textures(&source_nif, &mut tex);
            by_root.entry(roots[0].to_string_lossy().to_string()).or_default().extend(tex);
            println!("{id}: model only");
            continue;
        }
        let donor_paths: Vec<(u16, Vec<String>)> = weapon["donor_paths"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|d| (d[0].as_u64().unwrap() as u16, d[1].as_array().unwrap().iter().map(|p| p.as_str().unwrap().to_string()).collect()))
            .collect();
        // Source SOUN EditorID -> target SNDR EditorID; `Sound:` text keys become SoundPlay.<target>.
        let sounds: HashMap<String, String> = serde_json::from_value(weapon["sounds"].clone()).unwrap_or_default();
        let actor = stage_weapon_actor_assets(&fields, &format!("{ns}_{id}"), &roots, &fo4, &meshes, &donors, &donor_paths, &sounds)
            .unwrap_or_else(|e| panic!("{id}: {e}"));
        let inventory: Vec<String> = ["meshes/characters/_male", "meshes/characters/_1stperson"]
            .iter()
            .flat_map(|folder| {
                roots.iter().filter_map(move |r| std::fs::read_dir(r.join(folder)).ok()).flatten().flatten().map(
                    move |e| format!("{folder}/{}", e.file_name().to_string_lossy()),
                )
            })
            .collect();
        let mut models = json!({});
        for (perspective, name) in [(WeaponPerspective::Third, "World"), (WeaponPerspective::First, "FirstPerson")] {
            let out = meshes.join(format!("Weapons/{ns}/{id}/{name}.nif"));
            let graph_id = format!("{ns}_{id}_{name}Parts");
            let key = format!("{ns}_{id}_{}", if perspective == WeaponPerspective::First { "1P" } else { "3P" });
            let grip = serde_json::from_value::<([f32; 4], [f32; 3])>(json!([actor[&key]["grip"]["q"], actor[&key]["grip"]["t"]])).ok();
            let (receipt, outputs) = stage_model_parts(&fields, perspective, &roots, &inventory, &fo4, &meshes, &converted, &out, &graph_id, grip)
                .unwrap_or_else(|e| panic!("{id} {name}: {e}"));
            models[name] = json!({"path": format!("Weapons\\{ns}\\{id}\\{name}.nif"), "parts": receipt,
                "outputs": outputs.iter().map(|p| p.strip_prefix(&mod_path).unwrap().to_string_lossy().replace('\\', "/")).collect::<Vec<_>>()});
        }
        let mut tex = Vec::new();
        textures(&source_nif, &mut tex);
        by_root.entry(roots[0].to_string_lossy().to_string()).or_default().extend(tex);
        manifest["weapons"][id] = json!({"actor": actor, "models": models, "nif_warnings": report.warnings});
        println!("{id}: staged");
    }
    for (root, textures) in by_root {
        let mut textures: Vec<String> = textures
            .into_iter()
            .map(|t| {
                let t = t.replace('/', "\\");
                if t.to_ascii_lowercase().starts_with("textures\\") { t } else { format!("textures\\{t}") }
            })
            .collect();
        textures.sort_by_key(|t| t.to_ascii_lowercase());
        textures.dedup_by_key(|t| t.to_ascii_lowercase());
        let params = json!({"textures": textures, "source_extracted": root, "use_gpu": false});
        let report = run_phase(&ConvertTexturesV2Phase, &mod_path, &fo4, &PathBuf::from(&root), ns, &params);
        println!("textures {root}: written={} failed={}", report.assets_written, report.items_failed);
    }
    std::fs::write(&args[2], serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
}
