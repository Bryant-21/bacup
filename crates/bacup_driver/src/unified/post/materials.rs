use std::fs;
use std::path::{Path, PathBuf};

use bsarchive_native::archive_api::ArchiveReader;
use conversion_native::game::Game;
use material_upgrade_native::options::UpgradeOptions;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use walkdir::WalkDir;

use crate::api::{LogLevel, PhaseProgress, PhaseStatus};
use crate::unified::error::{UnifiedError, UnifiedResult};
use crate::unified::events::Runner;
use crate::unified::post::table::PostEnv;

const UPGRADE_MANIFEST: &str = "debug/fo4_material_upgrade.json";
const UPGRADE_REPORT: &str = "materialupgrade/upgrade_report.json";
const UPGRADE_ORIGINALS: &str = ".bacup/upgrade_originals";
const UPGRADE_LABEL: &str = "Upgrade FO4 Materials";

#[derive(Debug, Default, Serialize, Deserialize)]
struct UpgradeManifest {
    written: Vec<String>,
    leftovers: Vec<String>,
    exclude_paths: Vec<String>,
}

/// Indent-1 JSON: ASCII-escaped, key order written/leftovers/exclude_paths, no trailing newline, `\n` stored as `\r\n`.
fn manifest_text(manifest: &UpgradeManifest) -> String {
    fn list(out: &mut String, key: &str, items: &[String], last: bool) {
        out.push_str(&format!("\n \"{key}\": "));
        if items.is_empty() {
            out.push_str("[]");
        } else {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                out.push_str(if index == 0 { "\n  " } else { ",\n  " });
                out.push_str(&ascii_json_string(item));
            }
            out.push_str("\n ]");
        }
        if !last {
            out.push(',');
        }
    }
    let mut out = String::from("{");
    list(&mut out, "written", &manifest.written, false);
    list(&mut out, "leftovers", &manifest.leftovers, false);
    list(&mut out, "exclude_paths", &manifest.exclude_paths, true);
    out.push_str("\n}");
    out.replace('\n', "\r\n")
}

fn ascii_json_string(value: &str) -> String {
    let mut out = String::from("\"");
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ch if (' '..='~').contains(&ch) => out.push(ch),
            ch => {
                let mut units = [0u16; 2];
                for unit in ch.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    out.push('"');
    out
}

fn native(error: impl std::fmt::Display) -> UnifiedError {
    UnifiedError::Native(error.to_string())
}

fn is_cancelled(runner: &Runner) -> bool {
    runner.is_cancelled()
}

/// The mod's pre-v22 BGSMs converted from FO4-era FO76 leftovers (an `_s` smooth/spec map).
/// Legacy conversions of real FO76 materials also land pre-v22 but keep their FO76 `_r`; their
/// source names no `_s`, so they stay out (and are never upgraded).
pub fn legacy_leftover_materials(source_root: Option<&Path>, mod_data: &Path) -> Vec<String> {
    let materials = mod_data.join("materials");
    let Some(source_root) = source_root.filter(|root| !root.as_os_str().is_empty()) else { return Vec::new() };
    if !source_vfs::is_dir(&materials) {
        return Vec::new();
    }
    let mut found = Vec::new();
    for entry in WalkDir::new(&materials).into_iter().filter_map(Result::ok) {
        let path = entry.path();
        if !entry.file_type().is_file() || !path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("bgsm")) {
            continue;
        }
        let Ok(header) = source_vfs::read(path).map(|bytes| bytes.into_iter().take(8).collect::<Vec<u8>>()) else { continue };
        if header.len() < 8 || u32::from_le_bytes([header[4], header[5], header[6], header[7]]) >= 20 {
            continue;
        }
        let Ok(relative) = path.strip_prefix(mod_data) else { continue };
        let key = relative.to_string_lossy().replace('\\', "/").to_lowercase();
        if source_names_smoothspec(source_root, &key) {
            found.push(key);
        }
    }
    found
}

fn source_names_smoothspec(source_root: &Path, key: &str) -> bool {
    source_vfs::read(source_root.join(key))
        .ok()
        .and_then(|bytes| materials_native::bgsm::parse(&bytes).ok())
        .is_some_and(|data| materials_native::bgsm::has_legacy_smoothspec(&data))
}

/// Outputs predating the manifest: the upgrade's own report lists what it wrote and the
/// native-overwrite marker is the exclude set. Leftovers upgraded in place lost their originals;
/// FO4's copy stands in where it has one, the rest stay as they are.
fn manifest_from_upgrade_report(
    mod_root: &Path,
    source_data_dir: Option<&Path>,
    target_extracted_dir: Option<&Path>,
    target_data_dir: Option<&Path>,
) -> UnifiedResult<UpgradeManifest> {
    let report_path = mod_root.join("data").join(UPGRADE_REPORT);
    if !source_vfs::is_file(&report_path) {
        return Err(UnifiedError::Invalid(format!(
            "{} is missing; run a full regen with --upgrade-fo4-materials once",
            report_path.display()
        )));
    }
    let report: Value = serde_json::from_str(&crate::util::named_fs::source::read_to_string(&report_path)?).map_err(native)?;
    let written: Vec<String> = report["result"]["written"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|key| key.as_str().map(str::to_owned))
        .collect();
    let marker = mod_root.join("debug/fo4_overwrite_outputs.txt");
    let exclude_paths = if source_vfs::is_file(&marker) {
        crate::util::named_fs::source::read_to_string(&marker)?.split_whitespace().map(str::to_owned).collect()
    } else {
        Vec::new()
    };
    let store = fo4_asset_probe(target_extracted_dir, target_data_dir);
    let keep: Vec<&String> = written
        .iter()
        .filter(|key| {
            key.ends_with(".bgsm")
                && source_data_dir.is_some_and(|root| source_names_smoothspec(root, key))
                && !store(key)
        })
        .collect();
    let written = written.iter().filter(|key| !keep.contains(key)).cloned().collect();
    Ok(UpgradeManifest { written, leftovers: Vec::new(), exclude_paths })
}

/// Whether FO4 ships `key`: the extracted tree (or the run's archive mount there), else FO4's archives.
fn fo4_asset_probe(target_extracted_dir: Option<&Path>, target_data_dir: Option<&Path>) -> Box<dyn Fn(&str) -> bool> {
    if let Some(extracted) = target_extracted_dir.filter(|dir| source_vfs::is_dir(&dir)) {
        let extracted = extracted.to_path_buf();
        return Box::new(move |key| source_vfs::is_file(&extracted.join(key)));
    }
    let Some(data_dir) = target_data_dir else { return Box::new(|_| false) };
    match conversion_native::target_assets::TargetAssetStore::open_shared(
        data_dir,
        &conversion_native::target_assets::mount_root(None, data_dir),
    ) {
        Ok(store) => Box::new(move |key| store.has_asset(key)),
        Err(_) => Box::new(|_| false),
    }
}

struct UpgradeRun<'a> {
    mod_root: &'a Path,
    target_data_dir: &'a Path,
    source_data_dir: Option<&'a Path>,
    exclude_paths: &'a [String],
    workers: usize,
    runner: &'a Runner<'a>,
}

fn run_upgrade(run: &UpgradeRun) -> UnifiedResult<usize> {
    let mod_data = run.mod_root.join("data");
    crate::util::named_fs::create_dir_all(&mod_data)?;
    let leftovers = legacy_leftover_materials(run.source_data_dir, &mod_data);
    // Leftovers are upgraded in place; keep the converted originals so the upgrade can run again.
    for key in &leftovers {
        let original = run.mod_root.join(UPGRADE_ORIGINALS).join(key);
        if let Some(parent) = original.parent() {
            crate::util::named_fs::create_dir_all(parent)?;
        }
        crate::util::named_fs::source::copy(mod_data.join(key), original)?;
    }
    // The converted mod overlays FO4's data: its own materials win and are never upgraded,
    // whatever their version (pre-v22 FO76 conversions lost their real _r here).
    let options = UpgradeOptions {
        sources: vec![run.target_data_dir.to_path_buf()],
        overlay_sources: vec![mod_data.clone()],
        overlay_upgrade_paths: leftovers.clone(),
        output: mod_data,
        // FO4 meshes carry inline texture sets and envmap shader types that override the upgraded BGSM.
        include_nifs: true,
        exclude_paths: run.exclude_paths.to_vec(),
        workers: run.workers,
        ..UpgradeOptions::default()
    };
    let mut phase = PhaseProgress {
        phase: 0,
        phase_name: UPGRADE_LABEL.into(),
        status: PhaseStatus::Running,
        ..PhaseProgress::default()
    };
    let (mut logged_stage, mut logged_step) = (String::new(), -1i64);
    let mut progress = |done: usize, total: usize, stage: &str| -> bool {
        let step = (done * 20 / total.max(1)) as i64;
        if stage != logged_stage || step != logged_step {
            logged_stage = stage.to_owned();
            logged_step = step;
            run.runner.emit_log(LogLevel::Info, &format!("FO4 material upgrade: {stage} {done}/{total}"));
        }
        phase.total_items = total as u64;
        phase.completed_items = done as u64;
        phase.current_item = stage.to_owned();
        run.runner.emit_item_progress(&phase);
        !is_cancelled(run.runner)
    };
    run.runner.emit_log(LogLevel::Info, "FO4 material upgrade: planning (scans every FO4 material and mesh)");
    let text = material_upgrade_native::run_upgrade(&options, &mut progress).map_err(native)?;
    let report: Value = serde_json::from_str(&text).map_err(native)?;
    let written = report["result"]["written"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|key| key.as_str().map(str::to_owned))
        .collect();
    let manifest = UpgradeManifest { written, leftovers, exclude_paths: run.exclude_paths.to_vec() };
    let manifest_path = run.mod_root.join(UPGRADE_MANIFEST);
    if let Some(parent) = manifest_path.parent() {
        crate::util::named_fs::create_dir_all(parent)?;
    }
    crate::util::named_fs::write(&manifest_path, manifest_text(&manifest))?;
    let upgraded = report["summary"]["upgrade"].as_u64().unwrap_or(0) as usize;
    let skipped = report["summary"]["skipped"].as_u64().unwrap_or(0);
    let errors = report["result"]["errors"].as_array().map_or(0, Vec::len);
    run.runner.emit_log(
        if errors > 0 { LogLevel::Warn } else { LogLevel::Info },
        &format!("Upgraded {upgraded} FO4 materials to BGSM v22+ ({skipped} skipped, {errors} errors)"),
    );
    Ok(upgraded)
}

pub fn upgrade_fo4_materials(env: &PostEnv) -> UnifiedResult<usize> {
    let request = env.request;
    if !request.options.upgrade_fo4_materials
        || request.source_game != Game::Fo76
        || request.target_game != Game::Fo4
    {
        return Ok(0);
    }
    let target_data = env.ctx.target_data_dir.as_deref().or(request.target_data_dir.as_deref());
    let Some(target_data) = target_data else {
        env.runner.emit_log(LogLevel::Warn, "FO4 material upgrade skipped: Fallout 4's data directory is not set");
        return Ok(0);
    };
    run_upgrade(&UpgradeRun {
        mod_root: &env.ctx.mod_path,
        target_data_dir: target_data,
        source_data_dir: env.ctx.source_data_dir.as_deref(),
        exclude_paths: env.native_overwrite_paths,
        workers: env.ctx.conversion_workers.filter(|&w| w > 0).unwrap_or(4),
        runner: env.runner,
    })
}

/// Drops the last run's outputs, restores the leftover originals, then upgrades with the recorded exclude set. The
/// caller runs [`repair_face_heads`] separately.
pub fn rerun_fo4_material_upgrade(
    mod_root: &Path,
    target_data_dir: &Path,
    source_data_dir: Option<&Path>,
    workers: usize,
    runner: &Runner,
    target_extracted_dir: Option<&Path>,
) -> UnifiedResult<()> {
    let manifest_path = mod_root.join(UPGRADE_MANIFEST);
    let manifest = if source_vfs::is_file(&manifest_path) {
        serde_json::from_str(&crate::util::named_fs::source::read_to_string(&manifest_path)?).map_err(native)?
    } else {
        manifest_from_upgrade_report(mod_root, source_data_dir, target_extracted_dir, Some(target_data_dir))?
    };
    let mod_data = mod_root.join("data");
    for key in &manifest.written {
        if !manifest.leftovers.contains(&key.to_lowercase()) {
            let _ = fs::remove_file(mod_data.join(key));
        }
    }
    for key in &manifest.leftovers {
        crate::util::named_fs::source::copy(mod_root.join(UPGRADE_ORIGINALS).join(key), mod_data.join(key))?;
    }
    run_upgrade(&UpgradeRun {
        mod_root,
        target_data_dir,
        source_data_dir,
        exclude_paths: &manifest.exclude_paths,
        workers,
        runner,
    })
    .map(drop)
}

/// Fallout 4 reads every material as version 2, whatever its header says. Without Fusion Shaders it crashes on a newer one.
fn is_shader_material(head: &[u8]) -> bool {
    matches!(head, [b'B', b'G', b'S' | b'E', b'M', version @ ..] if version.first_chunk().is_some_and(|v| u32::from_le_bytes(*v) > 2))
}

fn is_material(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.ends_with(".bgsm") || name.ends_with(".bgem")
}

fn loose_materials(mod_data: &Path) -> impl Iterator<Item = PathBuf> + use<> {
    let files = WalkDir::new(mod_data.join("materials")).into_iter().filter_map(Result::ok).filter(|entry| entry.file_type().is_file());
    files.filter(|entry| is_material(&entry.file_name().to_string_lossy())).map(walkdir::DirEntry::into_path)
}

/// Deletes what an earlier run wrote for Fusion Shaders and a run without it does not write over: the upgrade's copies of
/// FO4's own files, and every material newer than version 2. Only for a run that converts the mod's materials again.
pub fn remove_shader_materials(mod_root: &Path) -> UnifiedResult<usize> {
    let mod_data = mod_root.join("data");
    let manifest = mod_root.join(UPGRADE_MANIFEST);
    let report = mod_data.join(UPGRADE_REPORT);
    let written = if source_vfs::is_file(&manifest) {
        serde_json::from_str::<UpgradeManifest>(&crate::util::named_fs::source::read_to_string(&manifest)?).map_err(native)?.written
    } else if source_vfs::is_file(&report) {
        manifest_from_upgrade_report(mod_root, None, None, None)?.written
    } else {
        Vec::new()
    };
    let mut removed = written.iter().filter(|key| fs::remove_file(mod_data.join(key)).is_ok()).count();
    for path in loose_materials(&mod_data) {
        if is_shader_material(&crate::util::named_fs::source::read(&path)?) {
            crate::util::named_fs::remove_file(&path)?;
            removed += 1;
        }
    }
    for list in [manifest, report].into_iter().filter(|list| source_vfs::is_file(list)) {
        crate::util::named_fs::remove_file(list)?;
    }
    Ok(removed)
}

/// Whether the converted mod holds materials only Fusion Shaders can read: in its loose files, or without any in the BA2s
/// built from them. An upgrade also keeps the `installed` BA2s it does not rebuild.
pub fn has_shader_materials(mod_root: &Path, built: &[PathBuf], installed: &[PathBuf]) -> bool {
    let mut loose = loose_materials(&mod_root.join("data")).peekable();
    let built = if loose.peek().is_none() { built } else { &[] };
    loose.any(|path| source_vfs::read(path).is_ok_and(|bytes| is_shader_material(&bytes)))
        || built.iter().chain(installed).filter_map(|path| ArchiveReader::open(path).ok()).any(|archive| {
            let mut materials = archive.list_files().into_iter().filter(|name| is_material(name));
            materials.any(|name| archive.read_head(&name, 8).is_ok_and(|head| is_shader_material(&head)))
        })
}

/// Asset waves re-copy FO76's BC1 base heads and Customization/ head BGSMs, so repair them after every wave.
pub fn repair_face_heads(mod_data: &Path, source_extracted_dir: &Path) -> UnifiedResult<()> {
    let repair = conversion_native::api::tools::repair_face_head_files(mod_data, source_extracted_dir).map_err(native)?;
    for warning in &repair.warnings {
        log::warn!("face heads: {warning}");
    }
    log::info!(
        "face heads: {} head materials repointed, {} base head textures re-encoded",
        repair.head_materials_repointed,
        repair.base_head_textures_reencoded
    );
    Ok(())
}

pub fn repair_face_heads_for(env: &PostEnv) -> UnifiedResult<()> {
    let Some(source_root) = env.ctx.source_data_dir.as_deref().filter(|dir| !dir.as_os_str().is_empty()) else {
        log::warn!("face heads: no FO76 source directory on the run; head repair skipped");
        return Ok(());
    };
    repair_face_heads(&env.ctx.mod_path.join("data"), source_root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_text_matches_python_indent_one() {
        let manifest = UpgradeManifest {
            written: vec!["a/\u{e9}.bgsm".into()],
            leftovers: vec![],
            exclude_paths: vec!["x".into(), "y".into()],
        };
        let expected = "{\n \"written\": [\n  \"a/\\u00e9.bgsm\"\n ],\n \"leftovers\": [],\n \"exclude_paths\": [\n  \"x\",\n  \"y\"\n ]\n}";
        assert_eq!(manifest_text(&manifest), expected.replace('\n', "\r\n"));
    }

    #[test]
    fn a_run_without_fusion_shaders_removes_only_what_an_earlier_one_wrote_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let put = |key: &str, bytes: &[u8]| {
            let path = root.join("data").join(key);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        };
        let version = |magic: &str, version: u32| [magic.as_bytes(), &version.to_le_bytes(), b"rest"].concat();
        let kept = ["materials/a.bgsm", "materials/a.bgem", "materials/text.bgsm", "meshes/mod.nif"];
        put(kept[0], &version("BGSM", 2));
        put(kept[1], &version("BGEM", 2));
        put(kept[2], b"{ \"json\": 1 }");
        put(kept[3], b"nif");
        assert!(!has_shader_materials(root, &[], &[]));
        assert_eq!(remove_shader_materials(root).unwrap(), 0);

        // In a folder an assets-only run leaves alone, and under a name only a run for Fusion Shaders writes.
        let gone = ["materials/lod/b.BGSM", "materials/fo76/template/c.bgem", "meshes/fo4.nif", "textures/fo4_r.dds"];
        put(gone[0], &version("BGSM", 22));
        put(gone[1], &version("BGEM", 22));
        assert!(has_shader_materials(root, &[], &[]));
        put(gone[2], b"nif");
        put(gone[3], b"dds");
        let manifest = UpgradeManifest { written: vec![gone[2].into(), gone[3].into()], ..UpgradeManifest::default() };
        fs::create_dir_all(root.join("debug")).unwrap();
        fs::write(root.join(UPGRADE_MANIFEST), manifest_text(&manifest)).unwrap();
        assert_eq!(remove_shader_materials(root).unwrap(), 4);
        assert!(gone.iter().all(|key| !root.join("data").join(key).exists()));
        assert!(kept.iter().all(|key| root.join("data").join(key).exists()));
        assert!(!root.join(UPGRADE_MANIFEST).exists() && !has_shader_materials(root, &[], &[]));
    }

    #[test]
    fn manifest_from_report_drops_nothing_when_fo4_ships_the_key() {
        let dir = tempfile::tempdir().unwrap();
        let report = dir.path().join("data/materialupgrade");
        fs::create_dir_all(&report).unwrap();
        fs::write(report.join("upgrade_report.json"), r#"{"result": {"written": ["materials/a.bgsm"]}}"#).unwrap();
        fs::create_dir_all(dir.path().join("debug")).unwrap();
        fs::write(dir.path().join("debug/fo4_overwrite_outputs.txt"), "textures/x.dds\ntextures/y.dds\n").unwrap();
        let manifest = manifest_from_upgrade_report(dir.path(), None, None, None).unwrap();
        assert_eq!(manifest.written, ["materials/a.bgsm"]);
        assert_eq!(manifest.exclude_paths, ["textures/x.dds", "textures/y.dds"]);
        assert!(manifest.leftovers.is_empty());
    }
}
