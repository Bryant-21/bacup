//! The FNV voice manifest over the real merged FNV+FO3 source, without a conversion run. The merged id stands in
//! for the target INFO id, and a voice-type folder counts as mapped when the merged plugin has a VTYP with that EditorID.
//!
//! Skipped unless `MK_FNV_VOICE_REAL` names a directory holding `merged_infos.json`
//! (`modkit --format json --fields form_id,fields esp query <merged esm> --type INFO`),
//! `merged_vtyp.json` (same with `--fields form_id,eid --type VTYP`) and `info_origins.json`
//! (the merge report's INFO `runtime_origins`), and `MK_FNV_VOICE_ROOTS` lists the extracted roots.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;

use bacup_driver::assets::fnv_voice::{ProcessOptions, VoiceStatus, process_voice_manifest};
use conversion_native::fnv_legacy_scripting::component::LegacyRuntimeOriginRow;
use conversion_native::fnv_legacy_scripting::voice::{VoiceInfoInput, VoiceOrigin, build_voice_manifest, index_voice_files};
use serde_json::Value;

fn as_list(value: &Value) -> Vec<&Value> {
    match value {
        Value::Array(items) => items.iter().collect(),
        Value::Null => Vec::new(),
        other => vec![other],
    }
}

fn read_json(dir: &std::path::Path, name: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(dir.join(name)).unwrap()).unwrap()
}

#[test]
fn merged_source_infos_resolve_to_voice_files() {
    let (Some(dir), Some(roots)) = (std::env::var_os("MK_FNV_VOICE_REAL"), std::env::var_os("MK_FNV_VOICE_ROOTS")) else {
        eprintln!("skipped: MK_FNV_VOICE_REAL / MK_FNV_VOICE_ROOTS are not set");
        return;
    };
    let dir = PathBuf::from(dir);
    let roots: Vec<PathBuf> = std::env::split_paths(&roots).collect();
    let origins: Vec<LegacyRuntimeOriginRow> = serde_json::from_value(read_json(&dir, "info_origins.json")).unwrap();
    let origins: HashMap<u32, &LegacyRuntimeOriginRow> = origins
        .iter()
        .map(|row| (u32::from_str_radix(row.merged_form_key.split('@').next().unwrap(), 16).unwrap(), row))
        .collect();
    let vtyp: HashSet<String> = read_json(&dir, "merged_vtyp.json")["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|row| row["eid"].as_str().map(str::to_lowercase))
        .collect();
    let infos: Vec<VoiceInfoInput> = read_json(&dir, "merged_infos.json")["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|record| {
            let local = u32::from_str_radix(record["form_id"].as_str().unwrap(), 16).unwrap();
            let fields = &record["fields"];
            let texts = as_list(&fields["ResponseText"]);
            let responses = as_list(&fields["TRDT"])
                .iter()
                .enumerate()
                .map(|(i, trdt)| {
                    let raw = trdt["raw_hex"].as_str().unwrap_or_default();
                    let number = raw.get(24..26).and_then(|hex| u8::from_str_radix(hex, 16).ok()).unwrap_or(i as u8 + 1);
                    (number, texts.get(i).and_then(|t| t.as_str()).filter(|t| !t.trim().is_empty()).map(str::to_string))
                })
                .collect();
            VoiceInfoInput { target_info_local: local, origin: origins.get(&local).and_then(|row| VoiceOrigin::from_runtime_origin(row)), responses }
        })
        .collect();

    let index = index_voice_files(&roots);
    let (manifest, stats) = build_voice_manifest(&infos, &index, "FalloutNV.esm", |_, folder| {
        if vtyp.contains(folder) { Ok(folder.to_string()) } else { Err("voice-type folder names no source VTYP".into()) }
    });
    eprintln!("indexed voice keys: {}", index.len());
    eprintln!(
        "INFOs {} | with entries {} | entries {} | entries without transcript {}",
        stats.infos, stats.infos_with_entries, stats.entries, stats.entries_without_transcript
    );
    eprintln!("unresolved: {:#?}", stats.unresolved);

    let mut silent = BTreeMap::<(String, bool), usize>::new();
    let with_entries: HashSet<u32> = manifest.entries.iter().map(|e| u32::from_str_radix(&e.info_form_id, 16).unwrap()).collect();
    for info in &infos {
        if let (Some(origin), false) = (&info.origin, with_entries.contains(&info.target_info_local)) {
            let voiced_text = info.responses.iter().any(|(_, text)| text.is_some());
            let count = silent.entry((origin.plugin.clone(), voiced_text)).or_default();
            *count += 1;
            if voiced_text && *count <= 3 {
                eprintln!("  no OGG: {} {:06X} {:?}", origin.plugin, origin.info_local, info.responses.first());
            }
        }
    }
    eprintln!("INFOs without entries by (origin plugin, has response text): {silent:#?}");

    let tmp = tempfile::tempdir().unwrap();
    let manifest_path = tmp.path().join("manifest.json");
    std::fs::write(&manifest_path, serde_json::to_string(&manifest).unwrap()).unwrap();
    let source_roots = vec![("fnv-base".to_string(), roots.clone()), ("fo3-base".to_string(), roots.clone())];
    let options = ProcessOptions {
        source_roots: &source_roots,
        output_mod_dir: &tmp.path().join("out"),
        target_plugin: "FalloutNV.esm",
        strict: false,
        workers: 1,
    };
    let results = process_voice_manifest(&manifest_path, &options).unwrap();
    let mut statuses = BTreeMap::<String, usize>::new();
    for result in &results {
        *statuses.entry(format!("{:?}", result.status)).or_default() += 1;
    }
    eprintln!("driver discovery statuses: {statuses:?}");
    let mut per_origin = BTreeMap::<&str, usize>::new();
    for entry in &manifest.entries {
        *per_origin.entry(entry.origin_plugin.as_str()).or_default() += 1;
    }
    eprintln!("entries by origin plugin: {per_origin:?}");
    for (entry, result) in manifest.entries.iter().zip(&results).filter(|(_, r)| r.status == VoiceStatus::SourceAmbiguous).take(12) {
        eprintln!("  ambiguous {}: {}", entry.source_candidates[0], result.detail);
    }
    let found = results.iter().filter(|r| !matches!(r.status, VoiceStatus::SourceUnavailable | VoiceStatus::SourceAmbiguous)).count();
    eprintln!("entries resolved to a source OGG by the driver: {found}/{}", results.len());
    // FNV/FO3 ship a few lines twice under different topic prefixes; the driver refuses to guess.
    let ambiguous = results.iter().filter(|r| r.status == VoiceStatus::SourceAmbiguous).count();
    assert_eq!(found + ambiguous, results.len());
}
