//! FNV/FO3 → FO4 outfits on a real merged source, without a regen: RecordTranslationMaps, TranslateV2 and FixupsV2 as the unified record
//! track runs them (sync_armo_hand_slots_from_addons synthesizes the ARMAs, their MOD4/MOD5 and the alternate-texture MSWPs), then
//! ConvertGamebryoNifs with the default legacy skin options on the body models those ARMAs name. Prints ready/blocked counts for every
//! body-slot ARMO and saves the plugin for `modkit esp get-record`.
//!
//! cargo run -p conversion_native --release --example legacy_outfit_probe -- <merged esm> <extracted fnv>
//!     <extracted fo3> <extracted fo4> <Fallout4.esm> <work dir> <pack origins.json> [max models]
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use conv_core::plugin::{Plugin, Rec};
use conversion_native::api::run::{CreateRunParams, RunTarget, SaveTargetParams, create_run_from_paths, run_phase, save_target};
use conversion_native::game::Game;
use conversion_native::phase::{DispatchParams, PhaseId};
use conversion_native::run::RunConfig;
use nif_core_native::model::{NifFile, NifValue};
use serde_json::{Value, json};

const BODY_SLOT: u32 = 1 << (33 - 30);
const ARM_SLOTS: u32 = (1 << (33 - 30)) | (1 << (34 - 30)) | (1 << (35 - 30)) | (1 << (37 - 30)) | (1 << (38 - 30));

fn zstring(data: &[u8]) -> String {
    String::from_utf8_lossy(&data[..data.iter().position(|b| *b == 0).unwrap_or(data.len())]).into_owned()
}

fn first(rec: &Rec, sig: &[u8; 4]) -> Option<String> {
    rec.subs.iter().find(|s| &s.sig == sig).map(|s| zstring(&s.data))
}

fn mask(rec: &Rec) -> u32 {
    rec.subs.iter().find(|s| &s.sig == b"BOD2").and_then(|s| s.data.get(0..4)).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()))
}

fn first_person(model: &str) -> String {
    let (stem, _) = model.rsplit_once('.').unwrap_or((model, ""));
    format!("{stem}_1stPerson.nif")
}

/// Shapes with the Skin Tint shader, and the share of shapes skinned to FO4 `_skin` helpers.
fn nif_traits(path: &Path) -> Option<(usize, usize, usize)> {
    let nif = NifFile::load(path.to_path_buf()).ok()?;
    let name = |id: i64| match nif.get_block(id as usize).and_then(|b| b.get_field("Name")) {
        Some(NifValue::String(s)) => s.to_ascii_lowercase(),
        _ => String::new(),
    };
    let tinted = nif.blocks.iter().filter(|b| b.type_name == "BSLightingShaderProperty" && b.get_field("Shader Type").map(NifValue::as_i64) == Some(5)).count();
    let (mut skinned, mut helpers) = (0, 0);
    for block in nif.blocks.iter().filter(|b| b.type_name == "BSSkin::Instance") {
        skinned += 1;
        if let Some(NifValue::Array(bones)) = block.get_field("Bones")
            && bones.iter().any(|b| name(b.as_i64()).ends_with("_skin"))
        {
            helpers += 1;
        }
    }
    Some((tinted, skinned, helpers))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [source, fnv, fo3, fo4, fo4_esm, work, packs, rest @ ..] = args.as_slice() else {
        return Err("usage: legacy_outfit_probe <merged esm> <extracted fnv> <extracted fo3> <extracted fo4> <Fallout4.esm> <work dir> <pack origins.json> [max models]".into());
    };
    let max_models: usize = rest.first().map_or(usize::MAX, |n| n.parse().unwrap());
    let packs: Value = serde_json::from_slice(&std::fs::read(packs)?)?;
    let work = PathBuf::from(work);
    std::fs::create_dir_all(&work)?;
    let started = std::time::Instant::now();
    let plugin_name = "B21_OutfitProbe.esm".to_string();
    let run = create_run_from_paths(CreateRunParams {
        source: Game::Fnv,
        target: Game::Fo4,
        source_plugin_path: Some(PathBuf::from(source)),
        target_plugin: RunTarget::New { plugin_name: plugin_name.clone() },
        master_plugin_paths: vec![PathBuf::from(fo4_esm)],
        source_strings_dir: None,
        config: RunConfig {
            output_plugin_name: plugin_name.clone(),
            is_whole_plugin: true,
            mod_path: Some(work.clone()),
            additional_source_asset_roots: vec![PathBuf::from(fo3)],
            legacy_pack_origins: serde_json::from_value(packs["origins"].clone())?,
            legacy_pack_raw_source_counts: Some(serde_json::from_value(packs["raw"].clone())?),
            legacy_pack_expected_counts: Some(serde_json::from_value(packs["survivors"].clone())?),
            legacy_pack_provenance_required: true,
            ..RunConfig::default()
        },
    })?;
    let dispatch = |params| DispatchParams {
        mod_path: work.clone(),
        source_extracted_dir: PathBuf::from(fnv),
        target_extracted_dir: Some(PathBuf::from(fo4)),
        target_data_dir: None,
        params,
    };
    run_phase(&run, PhaseId::RecordTranslationMaps, dispatch(json!({"validate_only": false})))?;
    let translated = run_phase(&run, PhaseId::TranslateV2, dispatch(json!({})))?;
    println!("translate {:.0}s: records_added={}", started.elapsed().as_secs_f64(), translated.records_added);
    let fixups = run_phase(&run, PhaseId::FixupsV2, dispatch(json!({})))?;
    println!("fixups {:.0}s: changed={} added={}", started.elapsed().as_secs_f64(), fixups.records_changed, fixups.records_added);
    let plugin_path = work.join(&plugin_name);
    save_target(&run, SaveTargetParams { output_path: Some(plugin_path.clone()), emit_authoring_yaml: false, run_nvnm_validator: false, preserve_target_identity: false })?;

    let target = Plugin::open(&plugin_path)?;
    let own = |raw: u32| raw >> 24 == target.masters.len() as u32;
    let arma: BTreeMap<u32, Rec> = target.form_ids(b"ARMA").iter().filter_map(|raw| Some((*raw, target.read(*raw)?))).collect();
    let mswp = target.form_ids(b"MSWP").len();
    let mut armors = Vec::new();
    for &raw in target.form_ids(b"ARMO") {
        let Some(rec) = target.read(raw) else { continue };
        if !own(raw) || mask(&rec) & BODY_SLOT == 0 {
            continue;
        }
        let addons: Vec<u32> = rec.subs.iter().filter(|s| &s.sig == b"MODL").filter_map(|s| s.data.get(0..4)).map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect();
        armors.push((raw, first(&rec, b"EDID").unwrap_or_default(), addons));
    }
    let source_plugin = Plugin::open(Path::new(source))?;
    let source_outfits = source_plugin
        .form_ids(b"ARMO")
        .iter()
        .filter_map(|raw| source_plugin.read(*raw))
        .filter(|r| r.subs.iter().any(|s| &s.sig == b"BMDT" && s.data.first().is_some_and(|f| f & 0x4 != 0)) && first(r, b"MODL").is_some())
        .count();
    println!("source UpperBody ARMO with a biped model: {source_outfits}; target body-slot ARMO: {}; target MSWP: {mswp}", armors.len());

    let mut models = BTreeSet::new();
    for (_, _, addons) in &armors {
        for addon in addons.iter().filter_map(|a| arma.get(a)) {
            models.extend([b"MOD2", b"MOD3"].iter().filter_map(|sig| first(addon, sig)).map(|m| m.replace('/', "\\").to_ascii_lowercase()));
        }
    }
    let roots = [PathBuf::from(fnv), PathBuf::from(fo3)];
    let resolve = |model: &str| roots.iter().map(|r| r.join("meshes").join(model.replace('\\', "/"))).find(|p| p.is_file());
    let entries: Vec<Value> = models
        .iter()
        .filter_map(|m| resolve(m).map(|p| (m, p)))
        .take(max_models)
        .map(|(m, p)| json!({"source_path": format!("Meshes\\{m}"), "resolved_path": p.to_string_lossy(), "output_subpath": format!("Meshes\\{m}")}))
        .collect();
    let converted_models: BTreeSet<String> = entries.iter().map(|e| e["output_subpath"].as_str().unwrap()[7..].to_string()).collect();
    let maps = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/embedded/translation_maps");
    let nifs = run_phase(
        &run,
        PhaseId::ConvertGamebryoNifs,
        dispatch(json!({
            "nif_paths": entries,
            "material_out_rel": "materials/B21_OutfitProbe/gamebryo",
            "translation_maps_dir": maps.to_string_lossy(),
            "emit_first_person": true,
            "morph_weight_cap": 0.5,
            "target_skeleton": Path::new(fo4).join("meshes/actors/character/characterassets/skeleton.nif").to_string_lossy(),
        })),
    )?;
    println!("nifs {:.0}s: models={} (resolved {}), written={} failed={}", started.elapsed().as_secs_f64(), models.len(), converted_models.len(), nifs.assets_written, nifs.items_failed);

    let data = work.join("data");
    let out = |model: &str| data.join("meshes").join(model.replace('\\', "/"));
    let (mut ready, mut blocked) = (0usize, BTreeMap::<&str, usize>::new());
    let (mut tinted, mut skinned, mut helper_skinned, mut first_person_files) = (0, 0, 0, 0);
    let mut seen = BTreeSet::new();
    for (raw, edid, addons) in &armors {
        let body: Vec<&Rec> = addons.iter().filter_map(|a| arma.get(a)).filter(|a| mask(a) & BODY_SLOT != 0).collect();
        let reason = if body.is_empty() {
            Some("no body ARMA")
        } else if body.iter().any(|a| first(a, b"MOD2").is_none()) {
            Some("body ARMA without MOD2")
        } else {
            let model = first(body[0], b"MOD2").unwrap().replace('/', "\\").to_ascii_lowercase();
            if resolve(&model).is_none() {
                Some("model not in the extracted source")
            } else if !converted_models.contains(&model) {
                Some("over the probe's model limit")
            } else if !out(&model).is_file() {
                Some("NIF conversion failed")
            } else if mask(body[0]) & ARM_SLOTS != 0 && first(body[0], b"MOD4").is_none() {
                Some("no MOD4")
            } else if first(body[0], b"MOD4").is_some_and(|fp| !out(&fp).is_file()) {
                Some("MOD4 names no 1st-person file (no arm geometry)")
            } else {
                if seen.insert(model.clone()) {
                    if let Some((t, s, h)) = nif_traits(&out(&model)) {
                        tinted += usize::from(t > 0);
                        skinned += s;
                        helper_skinned += h;
                    }
                    first_person_files += usize::from(out(&first_person(&model)).is_file());
                }
                None
            }
        };
        match reason {
            None => ready += 1,
            Some(reason) => {
                *blocked.entry(reason).or_default() += 1;
                println!("  blocked {raw:08X} {edid}: {reason}");
            }
        }
    }
    println!("outfits: ready={ready} blocked={}", blocked.values().sum::<usize>());
    for (reason, count) in &blocked {
        println!("  blocked {count:5} {reason}");
    }
    println!("ready models: {} distinct, {first_person_files} with a 1st-person file, {tinted} with Skin Tint shapes, {helper_skinned}/{skinned} skins on FO4 _skin helpers", seen.len());
    let swaps: Vec<Value> = std::fs::read(work.join("debug/legacy_material_swaps.json")).map(|b| serde_json::from_slice(&b).unwrap()).unwrap_or_default();
    let written = swaps.iter().filter(|s| data.join("materials").join(s["replacement"].as_str().unwrap().replace('\\', "/")).is_file()).count();
    println!("material swaps: {} rows, {written} replacement BGSMs written", swaps.len());
    for swap in swaps.iter().take(3) {
        println!("  {swap}");
    }
    let mut unapplied = BTreeMap::<String, usize>::new();
    for swap in swaps.iter().filter(|s| !data.join("materials").join(s["replacement"].as_str().unwrap().replace('\\', "/")).is_file()) {
        let model = swap["model"].as_str().unwrap().replace('/', "\\").to_ascii_lowercase();
        let state = if !converted_models.contains(&model) { "model not converted" } else { "no such shape" };
        *unapplied.entry(format!("{state}: {model} [{}]", swap["shape"].as_str().unwrap())).or_default() += 1;
    }
    for (row, count) in &unapplied {
        println!("  unapplied {count:3} {row}");
    }
    println!("done {:.0}s; plugin {}", started.elapsed().as_secs_f64(), plugin_path.display());
    Ok(())
}
