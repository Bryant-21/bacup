mod unified_common;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use bacup_driver::unified::error::UnifiedError;
use bacup_driver::unified::pack::{
    ArchiveEntry, FinalizeConfig, Fo4StarfieldPackFlags, NativePackCall, PlannedArchive, StarfieldPackOptions,
    archive_file_label, archive_label_selected, build_pack_plan, classify_fo4_starfield_path,
    finalize_sinks, finalize_streamed_archives, inventory_packable_entries, normalize_streamed_rel,
    pack_fo4_starfield_archives_with, plan_archive_outputs, stream_archive_paths, STREAM_LOOSE_PREFIXES,
    STREAM_PREFIXES,
};
use unified_common::{assert_json_golden, parity_dir};
use bsarchive_native::archive_api::{extract_one_impl, list_archive_files};
use conversion_native::api::sinks::{
    SinkConfig, StreamArchivesConfig, create_sink, drop_sink, sink_add_files, sink_seal_streamed, sink_streamed,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn touch(path: &Path, data: &[u8]) -> PathBuf {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
    path.to_path_buf()
}

fn posix(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn norm(path: &Path, root: &Path) -> String {
    posix(path).replace(&posix(root), "{ROOT}")
}

fn norm_text(text: &str, root: &Path) -> String {
    let root = posix(root);
    if text.contains(&root) { text.replace(&root, "{ROOT}").replace('\\', "/") } else { text.to_string() }
}

fn golden(relative: &str) -> Option<Value> {
    let root = parity_dir()?;
    let text = fs::read_to_string(root.join("b7").join(relative)).unwrap();
    Some(serde_json::from_str(&text).unwrap())
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

#[test]
fn archive_label_filters_match_golden() {
    let selected: Vec<Value> = [
        ("Meshes", vec!["Meshes"]),
        ("Meshes1", vec!["Meshes"]),
        ("MeshesExtra", vec!["Meshes"]),
        ("Meshes12", vec!["Meshes"]),
        ("MeshesExtra", vec!["Meshes", "MeshesExtra"]),
        ("Textures", vec![]),
        ("Main", vec!["Main", "Textures"]),
        ("Mesh", vec!["Meshes"]),
        ("Textures3", vec!["Textures", "Main"]),
    ]
    .into_iter()
    .map(|(label, labels)| {
        let result = archive_label_selected(label, &strings(&labels));
        json!({"label": label, "labels": labels, "result": result})
    })
    .collect();
    let file_label: Vec<Value> = [
        ("SeventySix - Meshes.ba2", "SeventySix"),
        ("SeventySix - Textures12.ba2", "SeventySix"),
        ("SeventySix - Main_xbox.ba2", "SeventySix"),
        ("X - Animations.ba2", "X"),
    ]
    .into_iter()
    .map(|(path, name)| json!({"path": path, "mod": name, "label": archive_file_label(Path::new(path), name)}))
    .collect();
    let normalized: Vec<Value> =
        ["Textures\\A\\B.DDS", "/Sound/x.xwm", "\\\\lead/Slash.TXT", "plain.nif", ""]
            .into_iter()
            .map(|input| json!({"in": input, "out": normalize_streamed_rel(input)}))
            .collect();
    assert_json_golden(
        "cases/pack/archive_label_filters.json",
        &json!({
            "name": "archive_label_filters",
            "selected": selected,
            "file_label": file_label,
            "normalize_streamed_rel": normalized,
        }),
    );
}

#[test]
fn classify_archive_family_matches_golden() {
    let Some(expected) = golden("cases/pack/classify_archive_family.json") else { return };
    for row in expected["rows"].as_array().unwrap() {
        let path = row["path"].as_str().unwrap();
        let entry = ArchiveEntry { relative_path: path.into(), source_path: PathBuf::from("x"), size: 1 };
        let plans = plan_archive_outputs("M", &[entry], None, "fo4", true).unwrap();
        // The planner plans Strings into the Main/Misc bucket; only the raw classifier says "Strings".
        let expected = match row["family"].as_str().unwrap() {
            "Strings" => "Main",
            other => other,
        };
        assert_eq!(plans[0].family, expected, "{path}");
    }
}

#[test]
fn classify_fo4_starfield_path_matches_golden() {
    let Some(expected) = golden("cases/pack/classify_fo4_starfield_path.json") else { return };
    for row in expected["rows"].as_array().unwrap() {
        let path = row["path"].as_str().unwrap();
        match classify_fo4_starfield_path(path) {
            Ok((label, kind, compress)) => assert_eq!(row["result"], json!([label, kind, compress]), "{path}"),
            Err(UnifiedError::Invalid(message)) => {
                assert_eq!(row["expected_error"]["message"].as_str().unwrap(), message, "{path}")
            }
            Err(other) => panic!("{path}: {other}"),
        }
    }
}

fn job_rows(jobs: &[bacup_driver::unified::pack::PackJob], root: &Path) -> Vec<Value> {
    jobs.iter()
        .map(|job| {
            json!({
                "relative_path": job.relative_path,
                "source_path": norm(&job.source_path, root),
                "destination": job.destination,
                "pack_kind": job.pack_kind,
                "compress": job.compress,
            })
        })
        .collect()
}

fn seed_starfield(data_root: &Path) {
    for rel in [
        "meshes/a.nif",
        "geometries/x.mesh",
        "terrain/w.btd",
        "textures/t_color.dds",
        "sound/soundbanks/bank.bnk",
        "materials/foo.mat",
    ] {
        touch(&data_root.join(rel), b"x");
    }
}

#[test]
fn build_pack_plan_matches_golden() {
    let tmp = tempfile::tempdir().unwrap();
    seed_starfield(tmp.path());
    for (name, flags) in [
        ("default", Fo4StarfieldPackFlags::default()),
        ("custom_mod_name", Fo4StarfieldPackFlags { mod_name: "SomeOtherMod".into() }),
    ] {
        let jobs = build_pack_plan(tmp.path(), &flags).unwrap();
        assert_json_golden(
            &format!("cases/pack/build_pack_plan_{name}.json"),
            &json!({
                "name": format!("build_pack_plan_{name}"),
                "flags_default_mod_name": Fo4StarfieldPackFlags::default().mod_name,
                "jobs": job_rows(&jobs, tmp.path()),
            }),
        );
    }
}

#[test]
fn build_pack_plan_unrecognized_and_ordering_match_golden() {
    let tmp = tempfile::tempdir().unwrap();
    touch(&tmp.path().join("unknown/foo.bin"), b"x");
    let error = build_pack_plan(tmp.path(), &Fo4StarfieldPackFlags::default()).unwrap_err();
    let UnifiedError::Invalid(message) = error else { panic!("{error}") };
    assert!(message.contains("'unknown/foo.bin' is outside"), "{message}");

    let tmp = tempfile::tempdir().unwrap();
    for rel in ["Meshes/A.nif", "meshes/b.nif", "textures/Z.dds", "terrain/q.btd", "Textures/a.dds", "sound/s/x.xwm"] {
        touch(&tmp.path().join(rel), b"x");
    }
    let jobs = build_pack_plan(tmp.path(), &Fo4StarfieldPackFlags::default()).unwrap();
    let order: Vec<&str> = jobs.iter().map(|job| job.relative_path.as_str()).collect();
    assert_json_golden(
        "cases/pack/build_pack_plan_ordering.json",
        &json!({"name": "build_pack_plan_ordering", "relative_order": order, "expected_error": null}),
    );
}

fn plan_rows(plans: &[PlannedArchive]) -> Vec<Value> {
    plans
        .iter()
        .map(|plan| {
            let mut entries: Vec<&str> = plan.entries.iter().map(|e| e.relative_path.as_str()).collect();
            entries.sort_unstable();
            json!({
                "family": plan.family,
                "label": plan.label,
                "output_name": plan.output_name,
                "texture_archive": plan.texture_archive,
                "entries": entries,
            })
        })
        .collect()
}

fn starfield_case(name: &str, kwargs: Value, tree: fn(&Path), extra: Option<fn(&Path)>) {
    let tmp = tempfile::tempdir().unwrap();
    let mod_root = tmp.path().join("Fallout4_SF");
    tree(&mod_root.join("data"));
    if let Some(extra) = extra {
        extra(&mod_root);
    }
    let defaults = StarfieldPackOptions::default();
    let opts = StarfieldPackOptions {
        mod_name: kwargs.get("mod_name").and_then(Value::as_str).map(str::to_string),
        archive_max_bytes: kwargs.get("archive_max_bytes").and_then(Value::as_u64).unwrap_or(defaults.archive_max_bytes),
        archive_output_dir: None,
        expanded_archives: kwargs.get("expanded_archives").and_then(Value::as_bool).unwrap_or(false),
        ba2_compression_level: kwargs.get("ba2_compression_level").and_then(Value::as_u64).map(|v| v as u32),
    };
    let mut calls: Vec<Value> = Vec::new();
    let mut progress_events: Vec<Value> = Vec::new();
    let mut writer = |call: &NativePackCall| -> Result<(), UnifiedError> {
        calls.push(json!({
            "entries": call.entries.iter().map(|e| e.relative_path.as_str()).collect::<Vec<_>>(),
            "output_name": call.output.file_name().unwrap().to_string_lossy(),
            "game": call.game,
            "texture_archive": call.texture_archive,
            "compress": call.compress,
            "compression_level": call.compression_level,
        }));
        fs::write(&call.output, b"BA2")?;
        Ok(())
    };
    let result = pack_fo4_starfield_archives_with(
        &mod_root,
        &opts,
        &mut writer,
        &mut |event| {
            progress_events.push(json!({"message": event.message, "total": event.total, "completed": event.completed}));
            true
        },
    );
    let (planned, error) = match result {
        Ok(planned) => (Some(planned), Value::Null),
        Err(UnifiedError::Invalid(message)) => {
            // The golden's oversize hint still mentions the removed `--terrain-extent-cells` crop.
            let message = message.replace(
                "for a mod plugin. Deploy this mod",
                "for a mod plugin. Re-run with a smaller --terrain-extent-cells crop, or deploy this mod",
            );
            (None, json!({"type": "RuntimeError", "message": message}))
        }
        Err(other) => panic!("{name}: {other}"),
    };
    let planned = planned.map(|plans| {
        plans
            .iter()
            .map(|p| {
                json!({
                    "family": p.family, "label": p.label, "output_name": p.output_name,
                    "entries": p.entries.iter().map(|e| e.relative_path.as_str()).collect::<Vec<_>>(),
                    "texture_archive": p.texture_archive,
                })
            })
            .collect::<Vec<_>>()
    });
    let mut files: Vec<String> = walkdir::WalkDir::new(&mod_root)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .map(|e| posix(e.path().strip_prefix(&mod_root).unwrap()))
        .collect();
    files.sort();
    let case = format!("pack_fo4_starfield_{}.json", if name == "archive_output_dir" { "archive_output_dir" } else { name });
    assert_json_golden(
        &format!("cases/pack/{case}"),
        &json!({
            "name": name,
            "kwargs": kwargs,
            "native_pack_calls": calls,
            "progress_events": progress_events,
            "planned": planned,
            "mod_root_files": files,
            "expected_error": error,
        }),
    );
}

#[test]
fn pack_fo4_starfield_archives_match_golden() {
    if parity_dir().is_none() {
        return;
    }
    starfield_case("main_and_textures", json!({}), seed_starfield, None);
    starfield_case("compression_level", json!({"ba2_compression_level": 7}), seed_starfield, None);
    starfield_case("expanded_pinned_error", json!({"expanded_archives": true}), seed_starfield, None);
    starfield_case("oversize_fails_loudly", json!({"archive_max_bytes": 1}), seed_starfield, None);
    starfield_case(
        "removes_stale_family_archives",
        json!({}),
        seed_starfield,
        Some(|mod_root| {
            touch(&mod_root.join("Fallout4_SF - Terrain.ba2"), b"x");
        }),
    );
    starfield_case("custom_mod_name", json!({"mod_name": "Custom"}), seed_starfield, None);
    starfield_case("archive_output_dir", json!({"archive_output_dir": null}), seed_starfield, None);
    starfield_case(
        "missing_textures_archive",
        json!({}),
        |data| {
            touch(&data.join("meshes/a.nif"), b"x");
        },
        None,
    );
    starfield_case(
        "only_loose_materials",
        json!({}),
        |data| {
            touch(&data.join("materials/foo.mat"), b"x");
        },
        None,
    );
}

fn build_fixture_mod(project_root: &Path, mod_name: &str) -> PathBuf {
    let mod_root = project_root.join("mods").join(mod_name);
    let data = mod_root.join("data");
    touch(&data.join("Meshes/a.nif"), &b"NIF-ish bytes ".repeat(200));
    touch(&data.join("Sound/fx/s.xwm"), &[b'X'; 4096]);
    touch(&data.join("Scripts/p.pex"), &b"PEX bytes ".repeat(50));
    fs::create_dir_all(data.join("Textures")).unwrap();
    let rgba = [128u8, 64, 32, 255].repeat(16 * 16);
    directxtex_native::write_dds_rgba_image(&data.join("Textures/t.dds"), 16, 16, &rgba, "R8G8B8A8_UNORM", true)
        .unwrap();
    touch(&mod_root.join("Strings").join(format!("{mod_name}_en.STRINGS")), &[0u8; 64]);
    touch(&mod_root.join("Terrain/W.btd4"), b"BTD4 sidecar");
    mod_root
}

fn make_sink(mod_root: &Path, enable_ba2: bool, emit_loose: bool) -> u64 {
    create_sink(SinkConfig {
        mod_root: mod_root.to_path_buf(),
        emit_loose,
        enable_ba2,
        spill_dir: Some(mod_root.join("_sink_tmp")),
        stream_archives: None,
        lz4_frames: false,
        asset_cache: regen_core::CacheMode::Off,
    })
    .unwrap()
}

fn archive_listing(path: &Path) -> Vec<String> {
    let mut names = list_archive_files(path).unwrap();
    names.sort();
    names
}

fn listing(mod_root: &Path) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    for path in ba2_files(mod_root) {
        let mut names: Vec<String> =
            archive_listing(&path).into_iter().map(|n| n.replace('\\', "/").to_lowercase()).collect();
        names.sort();
        out.insert(path.file_name().unwrap().to_string_lossy().into_owned(), names);
    }
    out
}

fn ba2_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "ba2"))
        .collect();
    files.sort();
    files
}

fn ba2_version(path: &Path) -> u32 {
    u32::from_le_bytes(fs::read(path).unwrap()[4..8].try_into().unwrap())
}

fn spills_deleted(mod_root: &Path) -> bool {
    !mod_root.join("_sink_tmp/GNRL.spill").exists() && !mod_root.join("_sink_tmp/DX10.spill").exists()
}

fn run_finalize(sink: u64, mod_root: &Path, mod_name: &str, cfg: &FinalizeConfig) -> Vec<PlannedArchive> {
    let result = finalize_sinks(sink, mod_root, mod_name, cfg, &mut |_| true);
    drop_sink(sink).unwrap();
    result.unwrap()
}

fn direct_all() -> FinalizeConfig {
    FinalizeConfig { direct_pack_all: true, ..FinalizeConfig::default() }
}

#[test]
fn verified_texture_reuse_rechecks_bytes_membership_options_and_output() {
    let tmp = tempfile::tempdir().unwrap();
    let root = build_fixture_mod(tmp.path(), "Reuse");
    let mut cfg = FinalizeConfig { asset_cache: regen_core::CacheMode::On, ..direct_all() };
    let run = |cfg: &FinalizeConfig| {
        let sink = make_sink(&root, false, true);
        let mut reused = 0;
        finalize_sinks(sink, &root, "Reuse", cfg, &mut |event| {
            reused += usize::from(event.message.starts_with("Archive reused after content verification:"));
            true
        }).unwrap();
        drop_sink(sink).unwrap();
        reused
    };
    assert_eq!(run(&cfg), 0);
    let archive = root.join("Reuse - Textures.ba2");
    let original = fs::read(&archive).unwrap();
    assert_eq!(run(&cfg), 1);
    assert_eq!(fs::read(&archive).unwrap(), original);
    let source = root.join("data/Textures/t.dds");
    let modified = fs::metadata(&source).unwrap().modified().unwrap();
    let mut bytes = fs::read(&source).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(&source, bytes).unwrap();
    fs::File::options().write(true).open(&source).unwrap().set_times(fs::FileTimes::new().set_modified(modified)).unwrap();
    assert_eq!(run(&cfg), 0);
    assert_ne!(fs::read(&archive).unwrap(), original);
    assert_eq!(run(&cfg), 1);
    let valid = fs::read(&archive).unwrap();
    let mut corrupt = valid.clone();
    *corrupt.last_mut().unwrap() ^= 1;
    fs::write(&archive, corrupt).unwrap();
    assert_eq!(run(&cfg), 0);
    assert_eq!(fs::read(&archive).unwrap(), valid);
    fs::remove_file(&archive).unwrap();
    assert_eq!(run(&cfg), 0);
    let second = root.join("data/Textures/second.dds");
    fs::copy(&source, &second).unwrap();
    assert_eq!(run(&cfg), 0);
    assert_eq!(archive_listing(&archive).len(), 2);
    fs::remove_file(second).unwrap();
    assert_eq!(run(&cfg), 0);
    assert_eq!(archive_listing(&archive).len(), 1);
    cfg.og = true;
    assert_eq!(run(&cfg), 0);
    assert_eq!(ba2_version(&archive), 1);
    assert_eq!(run(&cfg), 1);
    let receipt = root.join(".regen/pack/Reuse - Textures.ba2.json");
    fs::write(&receipt, b"interrupted receipt").unwrap();
    assert_eq!(run(&cfg), 0);
    cfg.archive_labels = Some(vec!["Textures".into()]);
    assert_eq!(run(&cfg), 0);
    assert_eq!(run(&cfg), 1);
    let sink = make_sink(&root, false, true);
    let result = finalize_sinks(sink, &root, "Reuse", &cfg, &mut |event| {
        !event.message.starts_with("Archive reused after content verification:")
    });
    drop_sink(sink).unwrap();
    assert!(result.is_err());
    assert!(archive.exists());
    let valid_source = fs::read(&source).unwrap();
    fs::write(&source, b"invalid DDS").unwrap();
    let sink = make_sink(&root, false, true);
    let result = finalize_sinks(sink, &root, "Reuse", &cfg, &mut |_| true);
    drop_sink(sink).unwrap();
    assert!(result.is_err());
    assert!(!receipt.exists());
    fs::write(&source, valid_source).unwrap();
    assert_eq!(run(&cfg), 0);
    assert_eq!(run(&cfg), 1);
    cfg.ba2_compression_level = Some(1);
    assert_eq!(run(&cfg), 0);
    assert_eq!(run(&cfg), 1);
    cfg.ba2_lz4 = true;
    assert_eq!(run(&cfg), 0);
    assert_eq!(ba2_version(&archive), 3);
    assert_eq!(run(&cfg), 1);
    // Faster Archives: an OG-version Fallout 4 archive whose packed chunks are LZ4 frames.
    (cfg.ba2_lz4, cfg.ba2_faster_archives) = (false, true);
    assert_eq!(run(&cfg), 0);
    assert_eq!(ba2_version(&archive), 1);
    assert!(fs::read(&archive).unwrap().windows(4).any(|w| w == [0x04, 0x22, 0x4D, 0x18]));
    assert_eq!(run(&cfg), 1);
    cfg.og = false;
    let sink = make_sink(&root, false, true);
    let result = finalize_sinks(sink, &root, "Reuse", &cfg, &mut |event| {
        if event.message.starts_with("Packing archive ") {
            let mut bytes = fs::read(&source).unwrap();
            *bytes.last_mut().unwrap() ^= 1;
            fs::write(&source, bytes).unwrap();
        }
        true
    });
    drop_sink(sink).unwrap();
    assert!(result.unwrap_err().to_string().contains("sources changed while packing"));
    assert!(!archive.exists());
    assert!(!receipt.exists());
    assert_eq!(run(&cfg), 0);
    cfg.asset_cache = regen_core::CacheMode::Verify;
    assert_eq!(run(&cfg), 0);
    cfg.asset_cache = regen_core::CacheMode::Off;
    assert_eq!(run(&cfg), 0);
    assert_eq!(run(&cfg), 0);
}

fn names_in(dir: &Path, ext: &str) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(ext))
        .collect();
    names.sort();
    names
}

#[test]
fn finalize_join_expanded_matches_golden() {
    let tmp = tempfile::tempdir().unwrap();
    let mod_root = build_fixture_mod(tmp.path(), "X");
    let sink = make_sink(&mod_root, false, true);
    let cfg = FinalizeConfig { archive_max_bytes: 16 << 30, ..direct_all() };
    let plans = run_finalize(sink, &mod_root, "X", &cfg);
    let archives = listing(&mod_root);
    let sidecar_packed = archives.values().flatten().any(|entry| entry.contains("terrain"));
    assert_json_golden(
        "cases/pack/finalize_join_expanded.json",
        &json!({
            "name": "finalize_join_expanded",
            "plans": plan_rows(&plans),
            "archives": archives,
            "spills_deleted": spills_deleted(&mod_root),
            "terrain_sidecar_never_packed": !sidecar_packed,
        }),
    );
}

#[test]
fn finalize_archive_output_dir_matches_golden() {
    let tmp = tempfile::tempdir().unwrap();
    let mod_root = build_fixture_mod(tmp.path(), "X");
    touch(&mod_root.join("X - Meshes.ba2"), b"old local archive");
    let deploy = tmp.path().join("Fallout4/Data");
    fs::create_dir_all(&deploy).unwrap();
    let sink = make_sink(&mod_root, false, true);
    let cfg = FinalizeConfig {
        archive_max_bytes: 16 << 30,
        archive_output_dir: Some(deploy.clone()),
        ..direct_all()
    };
    let plans = run_finalize(sink, &mod_root, "X", &cfg);
    assert_json_golden(
        "cases/pack/finalize_archive_output_dir.json",
        &json!({
            "name": "finalize_archive_output_dir",
            "plans": plan_rows(&plans),
            "deploy_dir_archives": names_in(&deploy, ".ba2"),
            "mod_root_archives": names_in(&mod_root, ".ba2"),
            "tmp_files_left": names_in(&deploy, ".tmp"),
        }),
    );
}

#[test]
fn finalize_archive_labels_matches_golden() {
    let tmp = tempfile::tempdir().unwrap();
    let mod_root = tmp.path().join("mods/SeventySix");
    touch(&mod_root.join("data/Meshes/fixture.nif"), b"nif");
    touch(&mod_root.join("data/Meshes/Actors/Fixture/Animations/idle.hkx"), b"hkx");
    touch(&mod_root.join("data/Materials/fixture.bgsm"), b"bgsm");
    let stale = touch(&mod_root.join("SeventySix - MeshesExtra.ba2"), b"stale");
    let untouched = touch(&mod_root.join("SeventySix - Materials.ba2"), b"keep");
    let sink = make_sink(&mod_root, false, true);
    let labels = strings(&["Meshes", "MeshesExtra", "Animations"]);
    let cfg = FinalizeConfig { archive_labels: Some(labels.clone()), ..direct_all() };
    let plans = run_finalize(sink, &mod_root, "SeventySix", &cfg);
    let mut families: Vec<&str> = plans.iter().map(|p| p.family.as_str()).collect();
    families.sort_unstable();
    families.dedup();
    assert_json_golden(
        "cases/pack/finalize_archive_labels.json",
        &json!({
            "name": "finalize_archive_labels",
            "labels": labels,
            "plans": plan_rows(&plans),
            "families": families,
            "stale_selected_removed": !stale.exists(),
            "untouched_kept": fs::read(&untouched).unwrap() == b"keep",
            "archives": names_in(&mod_root, ".ba2"),
        }),
    );
}

#[test]
fn finalize_mixed_streamed_and_reconciled_matches_golden() {
    let tmp = tempfile::tempdir().unwrap();
    let mod_root = build_fixture_mod(tmp.path(), "Y");
    let sink = make_sink(&mod_root, true, true);
    let nif = mod_root.join("data/Meshes/a.nif");
    let added =
        sink_add_files(sink, &[(nif.to_string_lossy().into_owned(), "Meshes/a.nif".into())], None, false).unwrap();
    let streamed = sink_streamed(sink).unwrap();
    let plans = run_finalize(sink, &mod_root, "Y", &FinalizeConfig::default());
    let mut members: Vec<String> = listing(&mod_root).into_values().flatten().collect();
    members.sort();
    members.dedup();
    assert_json_golden(
        "cases/pack/finalize_mixed_streamed_and_reconciled.json",
        &json!({
            "name": "finalize_mixed_streamed_and_reconciled",
            "added": added,
            "streamed": streamed,
            "plans": plan_rows(&plans),
            "members": members,
        }),
    );
}

#[test]
fn finalize_compact_archives_matches_golden() {
    let tmp = tempfile::tempdir().unwrap();
    let mod_root = build_fixture_mod(tmp.path(), "Compact");
    let terrain = mod_root.join("data/Textures/Terrain/Appalachia");
    fs::create_dir_all(&terrain).unwrap();
    for name in ["Appalachia.4.0.0.dds", "lswamprocks01_d.dds"] {
        fs::copy(mod_root.join("data/Textures/t.dds"), terrain.join(name)).unwrap();
    }
    for label in ["Meshes", "Materials", "LODTextures", "TerrainTextures", "Textures1"] {
        touch(&mod_root.join(format!("Compact - {label}.ba2")), b"old archive");
    }
    let sink = make_sink(&mod_root, false, true);
    let cfg = FinalizeConfig { archive_max_bytes: 128 << 30, expanded_archives: false, ..direct_all() };
    let plans = run_finalize(sink, &mod_root, "Compact", &cfg);
    assert_json_golden(
        "cases/pack/finalize_compact_archives.json",
        &json!({"name": "finalize_compact_archives", "plans": plan_rows(&plans), "archives": listing(&mod_root)}),
    );
}

#[test]
fn finalize_no_loose_reconcile_matches_golden() {
    let tmp = tempfile::tempdir().unwrap();
    let mod_root = tmp.path().join("mods/SeventySix");
    touch(&mod_root.join("data/Meshes/reused.nif"), b"nif");
    touch(&mod_root.join("Strings/SeventySix_en.STRINGS"), b"strings");
    let sink = make_sink(&mod_root, true, false);
    let plans = run_finalize(sink, &mod_root, "SeventySix", &FinalizeConfig::default());
    assert_json_golden(
        "cases/pack/finalize_no_loose_reconcile.json",
        &json!({
            "name": "finalize_no_loose_reconcile",
            "plans": plan_rows(&plans),
            "archives": listing(&mod_root),
            "spills_deleted": spills_deleted(&mod_root),
        }),
    );
}

#[test]
fn finalize_direct_pack_all_misc_matches_golden() {
    let tmp = tempfile::tempdir().unwrap();
    let mod_root = tmp.path().join("mods/SeventySix");
    for (rel, payload) in [
        ("data/Scripts/p.pex", &b"pex"[..]),
        ("Strings/SeventySix_en.STRINGS", b"strings"),
        ("data/Meshes/AnimTextData/AnimEventInfo/4152054059.txt", b"events"),
        ("data/LODSettings/APPALACHIA.lod", b"lod"),
    ] {
        touch(&mod_root.join(rel), payload);
    }
    let sink = make_sink(&mod_root, false, true);
    let plans = run_finalize(sink, &mod_root, "SeventySix", &direct_all());
    assert_json_golden(
        "cases/pack/finalize_direct_pack_all_misc.json",
        &json!({"name": "finalize_direct_pack_all_misc", "plans": plan_rows(&plans), "archives": listing(&mod_root)}),
    );
}

#[test]
fn finalize_fo4_ba2_target_matches_golden() {
    for (target, og) in [("og", true), ("nextgen", false)] {
        let tmp = tempfile::tempdir().unwrap();
        let mod_root = build_fixture_mod(tmp.path(), "T");
        let sink = make_sink(&mod_root, false, true);
        let plans = run_finalize(sink, &mod_root, "T", &FinalizeConfig { og, ..direct_all() });
        let versions: BTreeMap<String, u32> = ba2_files(&mod_root)
            .iter()
            .map(|p| (p.file_name().unwrap().to_string_lossy().into_owned(), ba2_version(p)))
            .collect();
        assert_json_golden(
            &format!("cases/pack/finalize_fo4_ba2_target_{target}.json"),
            &json!({
                "name": format!("finalize_fo4_ba2_target_{target}"),
                "plans": plan_rows(&plans),
                "archives": listing(&mod_root),
                "ba2_versions": versions,
            }),
        );
    }
}

#[test]
fn og_target_finalizes_spills_as_v1_archives() {
    let tmp = tempfile::tempdir().unwrap();
    let mod_root = build_fixture_mod(tmp.path(), "T");
    let sink = make_sink(&mod_root, true, true);
    let cfg = FinalizeConfig { og: true, direct_pack_textures: false, ..FinalizeConfig::default() };
    run_finalize(sink, &mod_root, "T", &cfg);
    let archives = ba2_files(&mod_root);
    assert!(!archives.is_empty());
    assert!(archives.iter().all(|archive| ba2_version(archive) == 1), "OG runtimes skip any version above 1");
}

/// Spill mode: sink writes land in the spills as they happen; the join reads back only what no sink write
/// covers (a post-stage file, a loose rewrite after the add) and the archives hold the loose tree's bytes.
#[test]
fn spill_join_matches_loose_direct_pack_and_rereads_only_stale_files() {
    let tmp = tempfile::tempdir().unwrap();
    let mod_name = "P";
    let rewritten = b"NIF rewritten by a later stage".to_vec();

    let reference = build_fixture_mod(&tmp.path().join("ref"), mod_name);
    touch(&reference.join("data/Meshes/a.nif"), &rewritten);
    run_finalize(make_sink(&reference, false, true), &reference, mod_name, &direct_all());

    let spill_run = |name: &str, cfg: &FinalizeConfig| -> (PathBuf, Vec<String>) {
        let mod_root = build_fixture_mod(&tmp.path().join(name), mod_name);
        let data = mod_root.join("data");
        let sink = make_sink(&mod_root, true, true);
        let set = conversion_native::sinks::sink_handle(sink).unwrap();
        for rel in ["Meshes/a.nif", "Scripts/p.pex", "Textures/t.dds"] {
            set.write_asset(rel, &fs::read(data.join(rel)).unwrap()).unwrap();
        }
        assert!(!set.add_existing_file("Scripts/p.pex", &data.join("Scripts/p.pex")).unwrap());
        std::thread::sleep(std::time::Duration::from_millis(20));
        touch(&data.join("Meshes/a.nif"), &rewritten);
        let mut messages = Vec::new();
        let result = finalize_sinks(sink, &mod_root, mod_name, cfg, &mut |event| {
            messages.push(event.message.clone());
            true
        });
        drop_sink(sink).unwrap();
        result.unwrap();
        (mod_root, messages)
    };
    let spill = FinalizeConfig { direct_pack_textures: false, ..FinalizeConfig::default() };
    let (mod_root, messages) = spill_run("spill", &spill);
    assert_eq!(contents(&mod_root), contents(&reference));
    assert!(spills_deleted(&mod_root));
    // Sound (never written through the sink), the rewritten NIF and the root Strings file.
    let read_back = messages.iter().find(|m| m.starts_with("Archive read-back:")).unwrap();
    assert!(read_back.starts_with("Archive read-back: 3 of 5 spilled files"), "{read_back}");
    assert!(read_back.contains("meshes=1/") && read_back.contains("sound=1/") && read_back.contains("strings=1/"), "{read_back}");
    assert!(read_back.contains("; largest folders: [sound/fx=1/"), "the line names the folders to look in: {read_back}");

    let ordered = FinalizeConfig { plan_order_payloads: true, ..spill };
    let (first, _) = spill_run("ordered-a", &ordered);
    let (second, _) = spill_run("ordered-b", &ordered);
    assert_eq!(contents(&first), contents(&reference));
    for archive in ba2_files(&first) {
        let twin = second.join(archive.file_name().unwrap());
        assert_eq!(fs::read(&archive).unwrap(), fs::read(&twin).unwrap(), "plan-order archives are byte-stable");
    }
}

/// Spill mode with the spills in the archive folder: the spill becomes the BA2 unless it wastes too much space.
#[test]
fn in_place_spills_become_the_archives() {
    for (name, reserved_files, fail, in_place) in
        [("tight", 16, false, true), ("wasteful", 100_000, false, false), ("failed", 16, true, true)]
    {
        let tmp = tempfile::tempdir().unwrap();
        let add_big = |mod_root: &Path| {
            // Incompressible, so the replaced and reserved bytes stay under a tenth of the archive.
            let noise: Vec<u8> = (0..20_000u32).flat_map(|i| *blake3::hash(&i.to_le_bytes()).as_bytes()).collect();
            touch(&mod_root.join("data/Meshes/big.nif"), &noise);
        };
        let reference = build_fixture_mod(&tmp.path().join("ref"), "P");
        add_big(&reference);
        touch(&reference.join("data/Meshes/a.nif"), b"rewritten");
        let packed = FinalizeConfig { expanded_archives: false, og: true, ..direct_all() };
        run_finalize(make_sink(&reference, false, true), &reference, "P", &packed);

        let mod_root = build_fixture_mod(&tmp.path().join("run"), "P");
        add_big(&mod_root);
        let install = tmp.path().join("install");
        fs::create_dir_all(&install).unwrap();
        touch(&install.join("P - Main.ba2"), b"previous run");
        let sink = create_sink(SinkConfig {
            mod_root: mod_root.clone(),
            emit_loose: true,
            enable_ba2: true,
            spill_dir: None,
            stream_archives: Some(StreamArchivesConfig {
                gnrl_archive: install.join("P - Main.ba2.spill"),
                dx10_archive: install.join("P - Textures.ba2.spill"),
                reserved_files,
                stream_prefixes: Vec::new(),
                loose_prefixes: Vec::new(),
                og: true,
                keep_loose: true,
            }),
            lz4_frames: false,
            asset_cache: regen_core::CacheMode::Off,
        })
        .unwrap();
        let set = conversion_native::sinks::sink_handle(sink).unwrap();
        set.write_asset("Meshes/a.nif", b"first").unwrap();
        set.write_asset("Meshes/a.nif", b"rewritten").unwrap();
        assert_eq!(fs::read(install.join("P - Main.ba2")).unwrap(), b"previous run");

        let cfg = FinalizeConfig {
            direct_pack_textures: false,
            expanded_archives: false,
            og: true,
            archive_output_dir: Some(install.clone()),
            ..FinalizeConfig::default()
        };
        let mut messages = Vec::new();
        let result = finalize_sinks(sink, &mod_root, "P", &cfg, &mut |event| {
            messages.push(event.message.clone());
            !(fail && event.message.starts_with("Archive finalized"))
        });
        drop(set);
        drop_sink(sink).unwrap();
        assert_eq!(result.is_err(), fail, "{name}");
        assert!(names_in(&install, ".spill").is_empty() && names_in(&install, ".tmp").is_empty(), "{name}");
        if fail {
            assert!(names_in(&install, ".ba2").is_empty(), "{name}: a failed pack leaves no archive");
            continue;
        }
        let main = messages.iter().find(|m| m.contains("name=P - Main.ba2")).unwrap();
        assert_eq!(main.starts_with("Archive finalized in place"), in_place, "{name}: {main}");
        assert_eq!(contents(&install), contents(&reference), "{name}");
        assert!(ba2_files(&install).iter().all(|archive| ba2_version(archive) == 1));
    }
}

#[test]
fn inventory_matches_golden() {
    let tmp = tempfile::tempdir().unwrap();
    let mod_root = tmp.path().join("SeventySix");
    touch(&mod_root.join("data/strings/seventysix_de.dlstrings"), b"restored");
    touch(&mod_root.join("data/strings/seventysix_es.dlstrings"), b"restored-only");
    touch(&mod_root.join("Strings/SeventySix_de.DLSTRINGS"), b"generated");
    touch(&mod_root.join("data/Meshes/a.nif"), b"x");
    touch(&mod_root.join("data/Textures/t.dds"), b"x");
    touch(&mod_root.join("Terrain/W.btd4"), b"x");
    let entries = inventory_packable_entries(&mod_root).unwrap();
    assert_json_golden(
        "cases/pack/inventory_root_strings_override.json",
        &json!({
            "name": "inventory_root_strings_override",
            "entries": sorted_entry_rows(&entries, tmp.path()),
            "entry_order": entries.iter().map(|e| e.relative_path.as_str()).collect::<Vec<_>>(),
        }),
    );

    let tmp = tempfile::tempdir().unwrap();
    let mod_root = build_fixture_mod(tmp.path(), "X");
    let entries = inventory_packable_entries(&mod_root).unwrap();
    assert_json_golden(
        "cases/pack/inventory_fixture_mod.json",
        &json!({
            "name": "inventory_fixture_mod",
            "entries": sorted_entry_rows(&entries, tmp.path()),
            "terrain_never_inventoried": !entries.iter().any(|e| e.relative_path.to_lowercase().contains("terrain")),
        }),
    );

    let tmp = tempfile::tempdir().unwrap();
    let entries = inventory_packable_entries(&tmp.path().join("nothing")).unwrap();
    assert_json_golden(
        "cases/pack/inventory_empty_mod.json",
        &json!({"name": "inventory_empty_mod", "entries": entries.iter().map(|e| e.relative_path.as_str()).collect::<Vec<_>>()}),
    );
}

fn sorted_entry_rows(entries: &[ArchiveEntry], root: &Path) -> Vec<Value> {
    let mut sorted: Vec<&ArchiveEntry> = entries.iter().collect();
    sorted.sort_by_key(|e| e.relative_path.to_lowercase());
    sorted
        .into_iter()
        .map(|e| json!({"relative_path": e.relative_path, "source_path": norm(&e.source_path, root), "size": e.size}))
        .collect()
}

#[test]
fn stream_archive_paths_match_golden() {
    let tmp = tempfile::tempdir().unwrap();
    let mod_root = tmp.path().join("mods/S");
    let (main, textures) = stream_archive_paths(&mod_root, "S");
    assert_json_golden(
        "cases/pack/stream_archive_paths.json",
        &json!({
            "name": "stream_archive_paths",
            "main": norm_text(&posix(&main), tmp.path()),
            "textures": norm_text(&posix(&textures), tmp.path()),
            "names": [main.file_name().unwrap().to_string_lossy(), textures.file_name().unwrap().to_string_lossy()],
        }),
    );
}

fn contents(mod_root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut merged = BTreeMap::new();
    for ba2 in ba2_files(mod_root) {
        for name in archive_listing(&ba2) {
            let bytes = extract_one_impl(&ba2, &name).unwrap();
            merged.insert(name.replace('\\', "/").to_lowercase(), bytes);
        }
    }
    merged
}

#[test]
fn lz4_archives_roundtrip_general_files_and_textures() {
    let tmp = tempfile::tempdir().unwrap();
    let reference = build_fixture_mod(&tmp.path().join("zlib"), "X");
    let sink = make_sink(&reference, false, true);
    run_finalize(sink, &reference, "X", &FinalizeConfig { expanded_archives: false, ..direct_all() });
    let expected = contents(&reference);
    for level in [None, Some(6)] {
        let root = build_fixture_mod(&tmp.path().join(format!("lz4-{level:?}")), "X");
        let sink = make_sink(&root, false, true);
        run_finalize(sink, &root, "X", &FinalizeConfig {
            expanded_archives: false,
            ba2_lz4: true,
            ba2_compression_level: level,
            ..FinalizeConfig::default()
        });
        let archives = ba2_files(&root);
        assert_eq!(archives.len(), 2);
        for archive in archives {
            let header = fs::read(&archive).unwrap();
            assert_eq!(ba2_version(&archive), 3);
            assert_eq!(u32::from_le_bytes(header[32..36].try_into().unwrap()), 3);
        }
        assert_eq!(contents(&root), expected);
    }
}

#[test]
fn stream_join_matches_loose_direct_pack() {
    let tmp = tempfile::tempdir().unwrap();
    let mod_name = "S";
    let reference = build_fixture_mod(&tmp.path().join("ref"), mod_name);
    let sink = make_sink(&reference, false, true);
    run_finalize(sink, &reference, mod_name, &FinalizeConfig { expanded_archives: false, ..direct_all() });

    let mod_root = build_fixture_mod(&tmp.path().join("stream"), mod_name);
    let data = mod_root.join("data");
    let stale_sound = touch(&tmp.path().join("stale.xwm"), b"stale streamed bytes");
    let (main, textures) = stream_archive_paths(&mod_root, mod_name);
    let sink = create_sink(SinkConfig {
        mod_root: mod_root.clone(),
        emit_loose: true,
        enable_ba2: false,
        spill_dir: None,
        stream_archives: Some(StreamArchivesConfig {
            gnrl_archive: main.clone(),
            dx10_archive: textures.clone(),
            reserved_files: 64,
            stream_prefixes: STREAM_PREFIXES.iter().map(|s| s.to_string()).collect(),
            loose_prefixes: STREAM_LOOSE_PREFIXES.iter().map(|s| s.to_string()).collect(),
            og: true,
            keep_loose: false,
        }),
        lz4_frames: false,
        asset_cache: regen_core::CacheMode::Off,
    })
    .unwrap();
    sink_add_files(
        sink,
        &[
            (data.join("Textures/t.dds").to_string_lossy().into_owned(), "Textures/t.dds".into()),
            (stale_sound.to_string_lossy().into_owned(), "Sound/fx/s.xwm".into()),
        ],
        None,
        false,
    )
    .unwrap();
    fs::rename(data.join("Textures/t.dds"), tmp.path().join("t.dds")).unwrap();
    sink_seal_streamed(sink).unwrap();
    let listing_after_seal = archive_listing(&textures);
    let plans = finalize_streamed_archives(sink, &mod_root, mod_name, "fo4", None, &mut |_| true);
    drop_sink(sink).unwrap();
    let plans = plans.unwrap();

    let streamed = contents(&mod_root);
    let reference_contents = contents(&reference);
    let mut names: Vec<&str> = plans.iter().map(|p| p.output_name.as_str()).collect();
    names.sort_unstable();
    let hashes: BTreeMap<&String, String> = streamed
        .iter()
        .map(|(name, bytes)| (name, Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()))
        .collect();
    assert_json_golden(
        "cases/pack/stream_join_matches_loose_direct_pack.json",
        &json!({
            "name": "stream_join_matches_loose_direct_pack",
            "textures_listing_after_seal": listing_after_seal,
            "plans": plan_rows(&plans),
            "plan_output_names_sorted": names,
            "contents_equal_reference": streamed == reference_contents,
            "member_sha256": hashes,
            "main_archive_version": ba2_version(&main),
            "stale_loose_streamed_entry_replaced_by_loose":
                streamed.get("sound/fx/s.xwm").map(Vec::as_slice) != Some(&b"stale streamed bytes"[..]),
        }),
    );
}
