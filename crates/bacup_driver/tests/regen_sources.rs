mod regen_common;

use std::path::{Path, PathBuf};

use bacup_driver::api::PairId;
use bacup_driver::model::source_pairs::get_pair;
use bacup_driver::regen::sources::{
    MergeStageInputs, merge_stage_options, publish_verified_merge, resolve_source_plugins, run_merge_stage,
};
use bacup_driver::regen::RegenError;
use regen_common::{parity_dir, temp_root, write_file};
use conversion_native::merge_sources::MergeReport;
use serde_json::Value;

fn golden_full(name: &str) -> Option<Value> {
    let path = parity_dir()?.join("cases").join("full").join(format!("{name}.json"));
    let text = std::fs::read_to_string(path).ok()?;
    Some(serde_json::from_str(&text).expect("golden json"))
}

fn golden_merge_call(golden: &Value) -> &Value {
    golden["calls"]
        .as_array()
        .expect("calls")
        .iter()
        .find(|call| call["call"] == "_run_merge_stage")
        .expect("_run_merge_stage call")
}

/// Maps the golden's `<ROOT>` and backslash spelling onto a temp root.
fn at_root(text: &str, root: &Path) -> PathBuf {
    PathBuf::from(text.replace("<ROOT>", &root.display().to_string()))
}

fn normalize(text: &str, root: &Path) -> String {
    let native = root.display().to_string();
    let forward = native.replace('\\', "/");
    text.replace(&native, "<ROOT>").replace(&forward, "<ROOT>").replace('\\', "/")
}

#[test]
fn resolve_prefers_data_dir_then_extracted_dir() {
    let root = temp_root();
    let data = root.path().join("src").join("Data");
    let extracted = root.path().join("src_extracted");
    let names = vec!["Both.esm".to_owned(), "Extracted.esm".to_owned()];
    write_file(&data, "Both.esm", b"data");
    write_file(&extracted, "Both.esm", b"extracted");
    write_file(&extracted, "Extracted.esm", b"extracted");

    let found = resolve_source_plugins(&names, Some(&data), &extracted).expect("resolve");

    assert_eq!(found, vec![data.join("Both.esm"), extracted.join("Extracted.esm")]);

    let found = resolve_source_plugins(&names[..1], None, &extracted).expect("resolve without a data dir");

    assert_eq!(found, vec![extracted.join("Both.esm")]);
}

#[test]
fn resolve_missing_plugin_names_every_checked_path() {
    let root = temp_root();
    let data = root.path().join("src").join("Data");
    let extracted = root.path().join("src_extracted");

    let err = resolve_source_plugins(&["SeventySix.esm".to_owned()], Some(&data), &extracted)
        .expect_err("missing plugin");

    let RegenError::NotFound(message) = err else {
        panic!("expected NotFound, got {err:?}");
    };
    let normalized = normalize(&message, root.path());
    assert_eq!(
        normalized,
        "missing source plugin SeventySix.esm; checked <ROOT>/src/Data/SeventySix.esm, <ROOT>/src_extracted/SeventySix.esm"
    );
    if let Some(golden) = golden_full("source_plugin_missing") {
        assert_eq!(golden["result"]["error"], normalized.as_str(), "source_plugin_missing golden");
    }
}

#[test]
fn merge_stage_options_match_diagnostics_goldens() {
    let cases = [
        "skyrim_merge_diagnostics_path",
        "fo4_starfield_merge_diagnostics_path",
        "starfield_fo4_merge_diagnostics_path",
        "fnv_merge_preflight_path",
    ];
    let mut checked = 0;
    for case in cases {
        let Some(golden) = golden_full(case) else {
            eprintln!("skip {case}: MK_PARITY_DIR not set");
            continue;
        };
        let root = temp_root();
        let call = golden_merge_call(&golden);
        let pair_id: PairId = golden["inputs"]["pair"].as_str().expect("pair").parse().expect("pair id");
        let pair = get_pair(pair_id);
        let primary: Vec<PathBuf> = call["primary_paths"].as_array().unwrap().iter().map(|v| at_root(v.as_str().unwrap(), root.path())).collect();
        let work_dir = at_root(call["work_dir"].as_str().unwrap(), root.path());
        let strings = at_root(call["source_strings_dir"].as_str().unwrap(), root.path());
        let inputs = MergeStageInputs {
            primary_paths: &primary,
            work_dir: &work_dir,
            source_strings_dir: Some(&strings),
            conversion_workers: call["conversion_workers"].as_u64().unwrap() as usize,
            source_id_map_path: None,
            pair_rules: None,
            dropped_source_records: &[],
        };

        let options = merge_stage_options(pair, &inputs).expect("options");

        let merged_name = golden["calls"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["call"] == "run_unified")
            .map(|c| c["request"]["source_plugins"][0].as_str().unwrap().to_owned())
            .expect("run_unified source plugin");
        let expected_name = Path::new(&merged_name).file_name().unwrap();
        assert_eq!(options.output_path.file_name().unwrap(), expected_name, "{case}");
        assert_eq!(options.game, pair.source_game, "{case}");
        assert_eq!(options.conversion_workers, Some(8), "{case}");
        assert_eq!(options.primary_paths, primary, "{case}");
        assert_eq!(options.report_path, Some(work_dir.join("merge_report.json")), "{case}");
        assert_eq!(options.source_strings_dir, None, "{case}: the Strings dir is absent in the fixture");
        checked += 1;
    }
    if checked == 0 {
        eprintln!("skip merge_stage_options_match_diagnostics_goldens: MK_PARITY_DIR not set");
    }
}

#[test]
fn run_merge_stage_passes_baseline_options_to_the_merge() {
    let root = temp_root();
    let pair = get_pair(PairId::FnvFo4);
    let primary = vec![root.path().join("fnv").join("FalloutNV.esm")];
    let work_dir = root.path().join("mods").join("preflight").join("merge");
    let strings = root.path().join("src_extracted").join("Strings");
    fn inputs<'a>(primary: &'a [PathBuf], work_dir: &'a Path, strings: Option<&'a Path>) -> MergeStageInputs<'a> {
        MergeStageInputs { primary_paths: primary, work_dir, source_strings_dir: strings, conversion_workers: 8, source_id_map_path: None, pair_rules: None, dropped_source_records: &[] }
    }

    let (output, report) = run_merge_stage(pair, &inputs(&primary, &work_dir, Some(&strings)), |options| {
        assert_eq!(options.game, "fnv");
        assert_eq!(options.source_strings_dir, None, "a missing Strings dir is not passed");
        assert_eq!(options.report_path, Some(work_dir.join("merge_report.json")));
        std::fs::write(&options.output_path, b"TES4").unwrap();
        Ok(MergeReport::default())
    })
    .expect("merge stage");

    assert_eq!(output, work_dir.join("FalloutNV.esm"));
    assert!(work_dir.is_dir(), "the work dir is created before the merge");
    assert!(output.is_file());
    assert_eq!(report.primary_records, 0);

    std::fs::create_dir_all(&strings).unwrap();
    run_merge_stage(pair, &inputs(&primary, &work_dir, Some(&strings)), |options| {
        assert_eq!(options.source_strings_dir.as_deref(), Some(strings.as_path()));
        Ok(MergeReport::default())
    })
    .expect("merge stage with strings");
}

#[test]
fn run_merge_stage_refuses_a_pair_without_a_merge_stage() {
    let root = temp_root();
    let primary: Vec<PathBuf> = Vec::new();
    let inputs = MergeStageInputs {
        primary_paths: &primary,
        work_dir: root.path(),
        source_strings_dir: None,
        conversion_workers: 1,
        source_id_map_path: None,
        pair_rules: None,
        dropped_source_records: &[],
    };

    let err = run_merge_stage(get_pair(PairId::Fo76Fo4), &inputs, |_| panic!("merge must not run"))
        .expect_err("fo76 has no merge");

    assert!(matches!(err, RegenError::Invalid(ref message) if message.contains("has no merge stage")), "{err:?}");
}

#[test]
fn publish_verified_merge_replaces_older_plugin_report_and_registry() {
    let root = temp_root();
    let work = root.path().join("work");
    let merged = write_file(&work, "FalloutNV.esm", b"new plugin");
    write_file(&work, "merge_report.json", b"{\"new\":true}\n");
    write_file(&work, "merged_ids.next.tsv", b"# new merged ids\n");
    let diagnostics = root.path().join("diagnostics");
    write_file(&diagnostics, "merge/FalloutNV.esm", b"old plugin");
    write_file(&diagnostics, "merge/merge_report.json", b"{\"old\":true}\n");

    let published = publish_verified_merge(&merged, &diagnostics).expect("publish");

    assert_eq!(published, diagnostics.join("merge").join("FalloutNV.esm"));
    assert_eq!(std::fs::read(&published).unwrap(), b"new plugin");
    assert_eq!(std::fs::read(diagnostics.join("merge").join("merge_report.json")).unwrap(), b"{\"new\":true}\n");
    assert!(!merged.exists(), "the merged plugin moves out of the work dir");
    assert!(!work.join("merge_report.json").exists(), "the native report moves out of the work dir");
    assert_eq!(std::fs::read(diagnostics.join("merge").join("merged_ids.next.tsv")).unwrap(), b"# new merged ids\n");
}

/// Real-install gate (ignored: loads the 1.4 GB Starfield.esm): Starfield.esm + SFBGS004.esm through the native merge.
/// Every SFBGS004 record lands in the single-file output: overrides keep the base object id, the DLC's own records
/// (numbered from 0x001 in the light master) move to fresh ids at or above 0x800.
#[test]
#[ignore]
fn starfield_sfbgs004_merges_into_starfield_esm_with_stable_form_ids() {
    use esp_authoring_core::plugin_api::{LoadOptions, Plugin};
    let data = PathBuf::from(
        std::env::var("STARFIELD_DATA_DIR").unwrap_or_else(|_| "C:/Games/Starfield/Data".into()),
    );
    let (base, dlc) = (data.join("Starfield.esm"), data.join("SFBGS004.esm"));
    if !base.is_file() || !dlc.is_file() {
        eprintln!("skipped: Starfield.esm / SFBGS004.esm not under {}", data.display());
        return;
    }
    let options = LoadOptions { game: Some("starfield".into()), ..LoadOptions::default() };
    let source: Vec<(String, u32)> = Plugin::load(&dlc, &options)
        .unwrap()
        .records()
        .unwrap()
        .into_iter()
        .filter_map(|record| Some((format!("{}:{}", record.signature, record.editor_id.filter(|e| !e.is_empty())?), record.form_id)))
        .collect();
    assert!(!source.is_empty(), "no EditorID records read from SFBGS004.esm");

    let work = tempfile::tempdir().unwrap();
    let pair = get_pair(PairId::StarfieldFo4);
    let strings = std::env::var("STARFIELD_EXTRACTED_DIR").map(|dir| PathBuf::from(dir).join("Strings")).ok();
    let inputs = MergeStageInputs {
        primary_paths: &[base, dlc.clone()],
        work_dir: work.path(),
        source_strings_dir: strings.as_deref(),
        conversion_workers: 4,
        source_id_map_path: None,
        pair_rules: None,
        dropped_source_records: &[],
    };
    let (merged, _report) = run_merge_stage(pair, &inputs, bacup_driver::regen::sources::native_merge).unwrap();
    assert!(merged.ends_with("Starfield.esm"));

    let output = Plugin::load(&merged, &options).unwrap();
    assert!(output.masters().unwrap().is_empty());
    let merged_ids: std::collections::HashMap<String, u32> = output
        .records()
        .unwrap()
        .into_iter()
        .filter_map(|record| Some((format!("{}:{}", record.signature, record.editor_id?), record.form_id)))
        .collect();
    let (mut overrides, mut own) = (0, 0);
    for (key, form_id) in source {
        let merged_id = *merged_ids.get(&key).unwrap_or_else(|| panic!("{key} missing from the merged Starfield.esm"));
        assert_eq!(merged_id >> 24, 0, "{key}");
        // Light-master own records are stored as 0xFE______; master-0 ids are base overrides.
        if form_id >> 24 == 0 {
            overrides += 1;
            assert_eq!(merged_id, form_id, "{key} override moved");
        } else {
            own += 1;
            assert!(merged_id >= 0x800, "{key} kept hardcoded-range id {merged_id:06X}");
        }
    }
    eprintln!("SFBGS004: {overrides} overrides, {own} new records merged");
    assert!(own > 0);
}

/// Real-install gate (ignored: loads FalloutNV.esm): each GRA variant in the fnv:fo4 swap table is the
/// `NVDLC05<original EditorID>Custom` of a vanilla weapon with the same name plus " (GRA)"; the two mod rows
/// pair the vanilla mod item with GRA's equivalent.
#[test]
#[ignore]
fn gra_variant_swaps_pair_each_variant_with_its_vanilla_original() {
    use esp_authoring_core::plugin_api::{LoadOptions, Plugin, SearchOptions};
    let data = PathBuf::from(
        std::env::var("FONV_DATA_DIR").unwrap_or_else(|_| "C:/Games/Fallout New Vegas/Data".into()),
    );
    let (base, gra) = (data.join("FalloutNV.esm"), data.join("GunRunnersArsenal.esm"));
    if !base.is_file() || !gra.is_file() {
        eprintln!("skipped: FalloutNV.esm / GunRunnersArsenal.esm not under {}", data.display());
        return;
    }
    let options = LoadOptions { game: Some("fnv".into()), ..LoadOptions::default() };
    let search = SearchOptions {
        signatures: vec!["WEAP".into(), "IMOD".into()],
        read_full: true,
        ..SearchOptions::default()
    };
    let rows = |path: &Path| -> std::collections::HashMap<u32, (String, String)> {
        Plugin::load(path, &options)
            .unwrap()
            .search_records("*", &search)
            .unwrap()
            .into_iter()
            .map(|hit| (hit.form_id & 0x00FF_FFFF, (hit.editor_id.unwrap_or_default(), hit.full_name.unwrap_or_default())))
            .collect()
    };
    let (base_rows, gra_rows) = (rows(&base), rows(&gra));
    let swaps = get_pair(PairId::FnvFo4).merge.as_ref().unwrap().variant_swaps;
    assert_eq!(swaps.len(), 14);
    for &(_, variant_id, _, original_id) in swaps {
        let (variant_edid, variant_name) = gra_rows.get(&variant_id).unwrap_or_else(|| panic!("GRA {variant_id:06X} missing"));
        let (original_edid, original_name) =
            base_rows.get(&original_id).unwrap_or_else(|| panic!("FalloutNV {original_id:06X} missing"));
        if original_edid.starts_with("Weap") {
            assert_eq!(variant_edid, &format!("NVDLC05{original_edid}Custom"), "{variant_id:06X}");
            assert_eq!(variant_name, &format!("{original_name} (GRA)"), "{variant_id:06X}");
        } else {
            let expected = match variant_id {
                0x000824 => ("NVDLC05ModNV127mmSMGSuppressor", "ModNV127mmSubmachinegunSilencer"),
                0x00082B => ("NVDLC05ModNVAssaultCarbineExtendedMags", "ModNVAssaultCarbineExtMags"),
                other => panic!("unexpected mod swap {other:06X}"),
            };
            assert_eq!((variant_edid.as_str(), original_edid.as_str()), expected);
        }
    }
}
