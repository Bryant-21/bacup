use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::UNIX_EPOCH;

use regex::Regex;
use serde_json::{Map, Value, json};

const EXTRACT_BYTES_PER_WORKER: u64 = 512 * 1024 * 1024;
const MANIFEST_NAME: &str = ".ba2_manifest.json";

fn update_archive_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)(?:^|[\s_-])(\d{2,})update").unwrap())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveExtractionTask {
    pub archive: PathBuf,
    pub file_workers: usize,
    pub file_count: usize,
}

/// `--install-dir`, then the caller-supplied `{GAME}_DIR`, then the machine-wide detector.
pub fn resolve_install_dir(game_id: &str, explicit_dir: Option<&str>, game_dir: &str) -> Option<PathBuf> {
    if let Some(dir) = explicit_dir.filter(|d| !d.is_empty()) {
        let p = PathBuf::from(dir);
        return source_vfs::is_dir(&p).then_some(p);
    }
    if !game_dir.is_empty() {
        let p = PathBuf::from(game_dir);
        if source_vfs::is_dir(&p) {
            return Some(p);
        }
    }
    mk_core::path_detector::detect_game_path(game_id)
        .map(PathBuf::from)
        .filter(|p| source_vfs::is_dir(&p))
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Number(u128),
    Text(String),
}

/// Python's `re.split(r"(\d+)", name.casefold())` with digit runs compared as integers.
fn natural_key(path: &Path) -> Vec<Part> {
    let name = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    let mut parts = Vec::new();
    let mut rest = name.as_str();
    while !rest.is_empty() {
        let digit_run = rest.starts_with(|c: char| c.is_ascii_digit());
        let end = rest
            .find(|c: char| c.is_ascii_digit() != digit_run)
            .unwrap_or(rest.len());
        let (chunk, tail) = rest.split_at(end);
        parts.push(if digit_run {
            Part::Number(chunk.parse().unwrap_or(u128::MAX))
        } else {
            Part::Text(chunk.to_string())
        });
        rest = tail;
    }
    parts
}

fn update_archive_phase(path: &Path) -> u64 {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    update_archive_regex()
        .captures(&stem)
        .and_then(|c| c[1].parse::<u64>().ok())
        .map_or(0, |n| n + 1)
}

/// Numbered update archives extract after base archives; each group may run in parallel.
pub fn group_archives_by_update_phase(archives: &[PathBuf]) -> Vec<Vec<PathBuf>> {
    let mut groups: BTreeMap<u64, Vec<PathBuf>> = BTreeMap::new();
    for a in archives {
        groups.entry(update_archive_phase(a)).or_default().push(a.clone());
    }
    groups.into_values().collect()
}

#[cfg(feature = "archive-io")]
pub fn archive_entry_count(archive: &Path) -> usize {
    bsarchive_native::archive_entry_count(archive).unwrap_or(0)
}

#[cfg(not(feature = "archive-io"))]
pub fn archive_entry_count(_archive: &Path) -> usize {
    0
}

fn archive_size_bytes(archive: &Path) -> u64 {
    fs::metadata(archive).map_or(0, |m| m.len())
}

fn suggest_file_workers(file_count: usize, size_bytes: u64, total_workers: usize) -> usize {
    let by_count = file_count.div_ceil(10_000);
    let by_size = size_bytes.div_ceil(EXTRACT_BYTES_PER_WORKER) as usize;
    by_count.max(by_size).min(total_workers).max(1)
}

pub fn plan_archive_extraction_batches(archives: &[PathBuf], total_workers: usize) -> Vec<Vec<ArchiveExtractionTask>> {
    plan_with(archives, total_workers, archive_entry_count, archive_size_bytes)
}

fn plan_with(
    archives: &[PathBuf],
    total_workers: usize,
    entry_count: impl Fn(&Path) -> usize,
    size_bytes: impl Fn(&Path) -> u64,
) -> Vec<Vec<ArchiveExtractionTask>> {
    let budget = total_workers.max(1);
    let mut batches = Vec::new();
    let mut batch: Vec<ArchiveExtractionTask> = Vec::new();
    let mut used = 0;
    for archive in archives {
        let file_count = entry_count(archive);
        let file_workers = suggest_file_workers(file_count, size_bytes(archive), budget);
        if !batch.is_empty() && used + file_workers > budget {
            batches.push(std::mem::take(&mut batch));
            used = 0;
        }
        batch.push(ArchiveExtractionTask { archive: archive.clone(), file_workers, file_count });
        used += file_workers;
    }
    if !batch.is_empty() {
        batches.push(batch);
    }
    batches
}

/// A Starfield add-on ships its voice once per language (`X - Voices_en.ba2`, `X - Voices_ja.ba2`) under the same file
/// names, so reading them all leaves the last language.
/// shortcut: English where it ships, until the player can pick a voice language.
pub fn drop_other_voice_languages(archives: &mut Vec<PathBuf>) {
    let split = |path: &PathBuf| {
        let stem = path.file_stem()?.to_string_lossy().to_lowercase();
        stem.rsplit_once('_').filter(|(name, _)| name.ends_with("voices")).map(|(name, language)| (name.to_owned(), language == "en"))
    };
    let english: Vec<String> = archives.iter().filter_map(split).filter(|(_, english)| *english).map(|(name, _)| name).collect();
    archives.retain(|path| split(path).is_none_or(|(name, is_english)| is_english || !english.contains(&name)));
}

/// All archives of `archive_format` ("ba2" or "bsa") in `data_dir`, base archives first.
pub fn find_archives(data_dir: &Path, archive_format: &str) -> Vec<PathBuf> {
    let ext = match archive_format {
        "ba2" => "ba2",
        "bsa" => "bsa",
        _ => return Vec::new(),
    };
    let mut files: Vec<PathBuf> = fs::read_dir(data_dir)
        .map(|r| r.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    files.retain(|f| source_vfs::is_file(&f) && f.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext)));
    drop_other_voice_languages(&mut files);
    files.sort_by_key(|f| natural_key(f));
    group_archives_by_update_phase(&files).into_iter().flatten().collect()
}

/// The game's loose Papyrus source directory under `install_dir`, when its profile defines one.
pub fn resolve_papyrus_source_dir(install_dir: &Path, game_id: &str) -> Option<PathBuf> {
    let sub = mk_core::game_profiles::get_profile(game_id)?.papyrus_source_subpath?;
    let dir = install_dir.join(Path::new(sub).components().collect::<PathBuf>());
    source_vfs::is_dir(&dir).then_some(dir)
}

fn copy_tree(src: &Path, dest: &Path) -> std::io::Result<usize> {
    fs::create_dir_all(dest)?;
    let mut files = 0;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let to = dest.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            files += copy_tree(&entry.path(), &to)?;
        } else {
            source_vfs::copy(entry.path(), &to)?;
            files += 1;
        }
    }
    Ok(files)
}

/// Mirror loose Papyrus sources into `output_dir/Scripts/Source`; returns the file count.
pub fn sync_papyrus_sources(source_dir: &Path, output_dir: &Path) -> std::io::Result<usize> {
    let dest = output_dir.join("Scripts").join("Source");
    // Not source_vfs: a mounted archive can hold this folder with nothing on disk to delete.
    if dest.exists() {
        fs::remove_dir_all(&dest)?;
    }
    copy_tree(source_dir, &dest)
}

fn mtime_secs(meta: &fs::Metadata) -> f64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0.0, |d| d.as_secs_f64())
}

fn snapshot_walk(dir: &Path, count: &mut i64, latest: &mut f64, total: &mut u64) -> bool {
    let Ok(rd) = fs::read_dir(dir) else { return false };
    for entry in rd.flatten() {
        let path = entry.path();
        if source_vfs::is_dir(&path) {
            if !snapshot_walk(&path, count, latest, total) {
                return false;
            }
        } else if source_vfs::is_file(&path) {
            let Ok(meta) = fs::metadata(&path) else { return false };
            *count += 1;
            *total += meta.len();
            *latest = latest.max(mtime_secs(&meta));
        }
    }
    true
}

fn snapshot_dir(path: Option<&Path>) -> Value {
    let Some(path) = path.filter(|p| source_vfs::is_dir(&p)) else {
        return json!({ "exists": false });
    };
    let (mut count, mut latest, mut total) = (0i64, 0.0f64, 0u64);
    if !snapshot_walk(path, &mut count, &mut latest, &mut total) {
        return json!({
            "exists": true, "path": path.to_string_lossy(),
            "file_count": -1, "latest_mtime": -1.0, "total_size": -1
        });
    }
    json!({
        "exists": true, "path": path.to_string_lossy(),
        "file_count": count, "latest_mtime": latest, "total_size": total
    })
}

/// `.ba2_manifest.json` of `output_dir`, or `None` when missing or corrupt.
pub fn load_manifest(output_dir: &Path) -> Option<Value> {
    let text = source_vfs::read_to_string(output_dir.join(MANIFEST_NAME)).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn build_manifest(game: &str, source_dir: &Path, archives: &[PathBuf], papyrus_source_dir: Option<&Path>) -> Value {
    let mut entries = Map::new();
    for a in archives {
        let name = a.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let entry = match fs::metadata(a) {
            Ok(m) => json!({ "size": m.len(), "mtime": mtime_secs(&m) }),
            Err(_) => json!({ "size": -1, "mtime": -1.0 }),
        };
        entries.insert(name, entry);
    }
    json!({
        "game": game,
        "source_dir": source_dir.to_string_lossy(),
        "extracted_at": chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string(),
        "archives": entries,
        "papyrus_source": snapshot_dir(papyrus_source_dir),
    })
}

/// True when every archive recorded in `manifest` is unchanged; archives not in the manifest are ignored.
pub fn manifest_matches(
    manifest: Option<&Value>,
    source_dir: &Path,
    archives: &[PathBuf],
    papyrus_source_dir: Option<&Path>,
) -> bool {
    let Some(m) = manifest else { return false };
    if m.get("source_dir").and_then(Value::as_str) != Some(&source_dir.to_string_lossy()) {
        return false;
    }
    let Some(stored) = m.get("archives").and_then(Value::as_object).filter(|s| !s.is_empty()) else {
        return false;
    };
    for (name, entry) in stored {
        let Some(a) = archives.iter().find(|a| a.file_name().is_some_and(|n| n.to_string_lossy() == *name)) else {
            return false;
        };
        let Ok(meta) = fs::metadata(a) else { return false };
        let size_ok = entry.get("size").and_then(Value::as_i64) == i64::try_from(meta.len()).ok();
        let mtime_ok = entry.get("mtime").and_then(Value::as_f64) == Some(mtime_secs(&meta));
        if !size_ok || !mtime_ok {
            return false;
        }
    }
    m.get("papyrus_source") == Some(&snapshot_dir(papyrus_source_dir))
}

/// Written in place, with no temp file to lose: a torn manifest fails `load_manifest`, so the next run extracts again.
pub fn save_manifest(output_dir: &Path, manifest: &Value) -> std::io::Result<()> {
    fs::write(output_dir.join(MANIFEST_NAME), serde_json::to_string_pretty(manifest)?)
}

#[cfg(feature = "archive-io")]
/// Extract one archive; `Err` carries the message (the archive is never certified as extracted).
pub fn extract_one(archive: &Path, output_dir: &Path, file_workers: usize) -> Result<usize, String> {
    fs::create_dir_all(output_dir).map_err(|e| e.to_string())?;
    bsarchive_native::extract_archive_impl(archive, output_dir, file_workers, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_voice_language_is_read_and_english_where_it_ships() {
        let mut archives: Vec<PathBuf> = [
            "SFBGS003 - Main.ba2", "SFBGS003 - Voices_de.ba2", "SFBGS003 - Voices_en.ba2", "SFBGS003 - Voices_ja.ba2",
            "German - Voices_de.ba2", "Starfield - Voices01.ba2", "Starfield - VoicesPatch.ba2",
        ].map(PathBuf::from).into();
        drop_other_voice_languages(&mut archives);
        let names: Vec<_> = archives.iter().map(|path| path.to_string_lossy()).collect();
        assert_eq!(names, ["SFBGS003 - Main.ba2", "SFBGS003 - Voices_en.ba2", "German - Voices_de.ba2", "Starfield - Voices01.ba2", "Starfield - VoicesPatch.ba2"]);
    }

    fn touch(dir: &Path, names: &[&str]) {
        fs::create_dir_all(dir).unwrap();
        for n in names {
            fs::write(dir.join(n), b"archive").unwrap();
        }
    }

    fn names(paths: &[PathBuf]) -> Vec<String> {
        paths.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn numbered_update_archives_sort_after_base_and_form_ordered_phases() {
        let tmp = tempfile::tempdir().unwrap();
        let sort_dir = tmp.path().join("sort");
        touch(&sort_dir, &[
            "SeventySix - 13UpdateMain.ba2", "SeventySix - 03UpdateVoices.ba2", "SeventySix - Textures10.ba2",
            "SeventySix - Textures01.ba2", "SeventySix - 02UpdateTextures.ba2", "SeventySix - 01UpdateMain.ba2",
            "SeventySix - 00UpdateTextures.ba2", "SeventySix - 14UpdateMaterials.ba2", "SeventySix - Materials.ba2",
        ]);
        assert_eq!(names(&find_archives(&sort_dir, "ba2")), [
            "SeventySix - Materials.ba2", "SeventySix - Textures01.ba2", "SeventySix - Textures10.ba2",
            "SeventySix - 00UpdateTextures.ba2", "SeventySix - 01UpdateMain.ba2", "SeventySix - 02UpdateTextures.ba2",
            "SeventySix - 03UpdateVoices.ba2", "SeventySix - 13UpdateMain.ba2", "SeventySix - 14UpdateMaterials.ba2",
        ]);

        let phase_dir = tmp.path().join("phases");
        touch(&phase_dir, &[
            "SeventySix - 02UpdateTextures.ba2", "SeventySix - Textures02.ba2", "SeventySix - 01UpdateMain.ba2",
            "SeventySix - 00UpdateMain.ba2", "SeventySix - Textures01.ba2", "SeventySix - 13UpdateVoices.ba2",
        ]);
        let groups = group_archives_by_update_phase(&find_archives(&phase_dir, "ba2"));
        let grouped: Vec<Vec<String>> = groups.iter().map(|g| names(g)).collect();
        assert_eq!(grouped, [
            vec!["SeventySix - Textures01.ba2", "SeventySix - Textures02.ba2"],
            vec!["SeventySix - 00UpdateMain.ba2"],
            vec!["SeventySix - 01UpdateMain.ba2"],
            vec!["SeventySix - 02UpdateTextures.ba2"],
            vec!["SeventySix - 13UpdateVoices.ba2"],
        ]);
    }

    #[test]
    fn batches_respect_worker_budget_and_large_archives_get_full_budget() {
        let sorted: Vec<PathBuf> = ["HugeMeshes.ba2", "LargeTextures.ba2", "SmallA.ba2", "SmallB.ba2"]
            .iter()
            .map(PathBuf::from)
            .collect();
        let counts = |p: &Path| match p.to_str().unwrap() {
            "HugeMeshes.ba2" => 60_539,
            "LargeTextures.ba2" => 22_000,
            _ => 100,
        };
        let batches = plan_with(&sorted, 8, counts, |_| 7);
        let planned: Vec<Vec<(String, usize)>> = batches
            .iter()
            .map(|b| b.iter().map(|t| (t.archive.to_string_lossy().into_owned(), t.file_workers)).collect())
            .collect();
        assert_eq!(planned, [
            vec![("HugeMeshes.ba2".to_string(), 7)],
            vec![("LargeTextures.ba2".to_string(), 3), ("SmallA.ba2".to_string(), 1), ("SmallB.ba2".to_string(), 1)],
        ]);

        let two = [PathBuf::from("Textures01.ba2"), PathBuf::from("Textures02.ba2")];
        let batches = plan_with(&two, 8, |_| 8_000, |_| 4 * 1024 * 1024 * 1024);
        let workers: Vec<Vec<usize>> = batches.iter().map(|b| b.iter().map(|t| t.file_workers).collect()).collect();
        assert_eq!(workers, [vec![8], vec![8]]);
    }

    #[test]
    fn manifest_load_save_and_drift_detection() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(load_manifest(tmp.path()).is_none());
        fs::write(tmp.path().join(MANIFEST_NAME), "not json").unwrap();
        assert!(load_manifest(tmp.path()).is_none());

        let a = tmp.path().join("Fallout4.ba2");
        fs::write(&a, vec![b'x'; 100]).unwrap();
        let m = build_manifest("fo4", tmp.path(), &[a.clone()], None);
        assert_eq!(m["archives"]["Fallout4.ba2"]["size"], 100);
        assert!(manifest_matches(Some(&m), tmp.path(), &[a.clone()], None));

        save_manifest(tmp.path(), &json!({"old": true})).unwrap();
        save_manifest(tmp.path(), &m).unwrap();
        let loaded = load_manifest(tmp.path()).unwrap();
        assert_eq!(loaded["game"], "fo4");
        assert!(loaded.get("old").is_none());

        let mut tampered = m.clone();
        tampered["archives"]["Fallout4.ba2"]["mtime"] = json!(0.0);
        assert!(!manifest_matches(Some(&tampered), tmp.path(), &[a.clone()], None));
        assert!(!manifest_matches(None, tmp.path(), &[a.clone()], None));

        let b = tmp.path().join("Fallout4 - Textures1.ba2");
        fs::write(&b, b"y").unwrap();
        assert!(manifest_matches(Some(&m), tmp.path(), &[a.clone(), b.clone()], None));
        assert!(!manifest_matches(Some(&m), &tmp.path().join("other"), &[a.clone()], None));
        let both = build_manifest("fo4", tmp.path(), &[a.clone(), b], None);
        assert!(!manifest_matches(Some(&both), tmp.path(), &[a.clone()], None));

        fs::write(&a, vec![b'x'; 200]).unwrap();
        assert!(!manifest_matches(Some(&m), tmp.path(), &[a], None));
    }

    #[test]
    fn manifest_save_needs_no_temp_file() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir(tmp.path().join(format!("{MANIFEST_NAME}.tmp"))).unwrap();
        save_manifest(tmp.path(), &json!({"game": "fo76"})).unwrap();
        assert_eq!(load_manifest(tmp.path()).unwrap()["game"], "fo76");
    }

    #[test]
    fn papyrus_sources_mirror_and_changes_invalidate_manifest() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("game").join("Data");
        let src = data.join("Scripts").join("Source");
        fs::create_dir_all(src.join("Subdir")).unwrap();
        fs::write(src.join("BaseScript.psc"), "Scriptname BaseScript\n").unwrap();
        fs::write(src.join("Subdir").join("NestedScript.psc"), "Scriptname NestedScript\n").unwrap();

        let out = tmp.path().join("extracted").join("fo4");
        assert_eq!(sync_papyrus_sources(&src, &out).unwrap(), 2);
        assert!(out.join("Scripts/Source/Subdir/NestedScript.psc").is_file());

        let archive = data.join("Fallout4 - Main.ba2");
        fs::write(&archive, b"ba2").unwrap();
        let m = build_manifest("fo4", &data, &[archive.clone()], Some(&src));
        assert!(manifest_matches(Some(&m), &data, &[archive.clone()], Some(&src)));
        fs::write(src.join("BaseScript.psc"), "Scriptname BaseScript\nFunction Foo()\nEndFunction\n").unwrap();
        assert!(!manifest_matches(Some(&m), &data, &[archive], Some(&src)));
    }
}
