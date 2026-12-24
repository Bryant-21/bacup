//! `.loose_manifest.json` I/O, source-root walking, claimed directories and the parallel copy pool shared by
//! loose deploy, undeploy and import.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use mk_core::py_json::dumps_indent2_sorted;
use serde_json::{Value, json};
use walkdir::WalkDir;

use crate::archive_plan::is_precombine_sidecar;
use crate::error::BuildError;
use crate::fsutil::copy2_fast;
use crate::layout::XSE_PLUGIN_DIRS;

pub const MANIFEST_NAME: &str = ".loose_manifest.json";

/// Mod sub-folders that contribute loose assets, with their destination prefix inside Data.
pub fn source_roots() -> Vec<(&'static str, &'static str)> {
    let mut roots = vec![
        ("data", ""),
        ("Meshes", "Meshes"),
        ("MCM", "MCM"),
        ("Terrain", "Terrain"),
        ("PrismaUI_F4", "PrismaUI_F4"),
    ];
    roots.extend(XSE_PLUGIN_DIRS.iter().map(|(_, dir)| (*dir, *dir)));
    roots
}

#[derive(Debug, Clone)]
pub struct LooseCopyJob {
    pub source: PathBuf,
    pub dest: PathBuf,
    pub rel: String,
    pub src_root: String,
    pub src_rel: String,
}

#[derive(Debug, Clone)]
pub struct SourceFile {
    pub src_root: &'static str,
    /// Path relative to the source root, `/`-separated.
    pub src_rel: String,
    pub abs_path: PathBuf,
    pub dest_rel: String,
}

pub fn manifest_path(mod_dir: &Path) -> PathBuf {
    mod_dir.join(MANIFEST_NAME)
}

/// `None` when the manifest is absent or unreadable (a warning is logged and the deploy carries on).
pub fn read_manifest(mod_dir: &Path) -> Option<Value> {
    let path = manifest_path(mod_dir);
    if !source_vfs::is_file(&path) {
        return None;
    }
    let text = source_vfs::read_to_string(&path).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn write_manifest(mod_dir: &Path, data: &Value) -> Result<(), BuildError> {
    let path = manifest_path(mod_dir);
    let text = dumps_indent2_sorted(data);
    // The manifest is CRLF on Windows.
    let text = if cfg!(windows) { text.replace('\n', "\r\n") } else { text };
    fs::write(&path, text).map_err(|source| BuildError::Io { path, source })
}

/// `(mtime seconds, size)` as `os.stat` reports them.
pub fn file_stat(path: &Path) -> Result<(f64, u64), BuildError> {
    let io_err = |source| BuildError::Io { path: path.to_path_buf(), source };
    let meta = fs::metadata(path).map_err(io_err)?;
    let mtime = meta
        .modified()
        .map_err(io_err)?
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs() as f64 + f64::from(d.subsec_nanos()) * 1e-9);
    Ok((mtime, meta.len()))
}

pub fn manifest_entry(rel: &str, src_root: &str, src_rel: &str, dest: &Path) -> Result<Value, BuildError> {
    let (mtime, size) = file_stat(dest)?;
    Ok(json!({"rel": rel, "src_root": src_root, "src_rel": src_rel, "mtime": mtime, "size": size}))
}

/// `datetime.now().isoformat(timespec="seconds")`, but UTC: the dependency set has no local-time source.
pub fn now_isoformat() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

pub fn has_files(directory: &Path) -> bool {
    WalkDir::new(directory)
        .into_iter()
        .filter_map(Result::ok)
        .any(|e| e.file_type().is_file())
}

pub fn resolve_copy_workers(workers: usize, file_count: usize) -> usize {
    if file_count == 0 {
        return 0;
    }
    let requested = if workers == 0 {
        (std::thread::available_parallelism().map_or(2, |n| n.get()) / 2).max(1)
    } else {
        workers
    };
    file_count.min(requested)
}

fn copy_job(job: &LooseCopyJob) -> Result<Value, BuildError> {
    let io_err = |source| BuildError::Io { path: job.dest.clone(), source };
    if let Some(parent) = job.dest.parent() {
        fs::create_dir_all(parent).map_err(io_err)?;
    }
    copy2_fast(&job.source, &job.dest).map_err(io_err)?;
    manifest_entry(&job.rel, &job.src_root, &job.src_rel, &job.dest)
}

/// Copies every job and returns the manifest entries in job order.
pub fn copy_loose_jobs(jobs: &[LooseCopyJob], workers: usize) -> Result<Vec<Value>, BuildError> {
    let worker_count = resolve_copy_workers(workers, jobs.len());
    if worker_count <= 1 {
        return jobs.iter().map(copy_job).collect();
    }
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<(usize, Result<Value, BuildError>)>> = Mutex::new(Vec::with_capacity(jobs.len()));
    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(job) = jobs.get(index) else { break };
                    let outcome = copy_job(job);
                    results.lock().expect("copy results lock").push((index, outcome));
                }
            });
        }
    });
    let mut results = results.into_inner().expect("copy results lock");
    results.sort_by_key(|(index, _)| *index);
    results.into_iter().map(|(_, outcome)| outcome).collect()
}

pub fn validate_unique_copy_destinations(jobs: &[LooseCopyJob]) -> Result<(), BuildError> {
    let mut seen: HashMap<String, &LooseCopyJob> = HashMap::new();
    for job in jobs {
        let key = job.rel.replace('\\', "/").to_lowercase();
        if let Some(previous) = seen.get(&key) {
            return Err(BuildError::Message(format!(
                "duplicate loose deployment path {}: {}/{} and {}/{}",
                job.rel, previous.src_root, previous.src_rel, job.src_root, job.src_rel
            )));
        }
        seen.insert(key, job);
    }
    Ok(())
}

fn files_under(root: &Path) -> Vec<PathBuf> {
    WalkDir::new(root)
        .sort_by_file_name()
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .map(|e| e.into_path())
        .collect()
}

fn posix_rel(path: &Path, root: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// Every loose asset in the mod with its destination under Data. Behavior XML, precombine sidecars and
/// `data/Textures` are left out: the first is packed to HKX, the others are deployed separately.
pub fn iter_source_files(mod_dir: &Path) -> Vec<SourceFile> {
    let mut files = Vec::new();
    for (src_root, dest_prefix) in source_roots() {
        let root = mod_dir.join(src_root);
        if !source_vfs::is_dir(&root) {
            continue;
        }
        for abs_path in files_under(&root) {
            let is_xml = abs_path.extension().is_some_and(|e| e.eq_ignore_ascii_case("xml"));
            if src_root == "Meshes" && is_xml {
                continue;
            }
            if src_root == "data" && is_precombine_sidecar(&abs_path) {
                continue;
            }
            let src_rel = posix_rel(&abs_path, &root);
            let top_is_textures = src_rel.split('/').next().is_some_and(|p| p.eq_ignore_ascii_case("textures"));
            if src_root == "data" && top_is_textures {
                continue;
            }
            let dest_rel = if dest_prefix.is_empty() { src_rel.clone() } else { format!("{dest_prefix}/{src_rel}") };
            files.push(SourceFile { src_root, src_rel, abs_path, dest_rel });
        }
    }
    files
}

/// Data-relative directories exclusively owned by the mod: the first path prefix (at least two segments deep)
/// whose last segment contains the mod name.
pub fn collect_claimed_dirs(deployed_rel_paths: &[String], mod_name: &str) -> Vec<String> {
    let mut claimed = BTreeSet::new();
    for rel in deployed_rel_paths {
        let rel = rel.replace('\\', "/");
        let parts: Vec<&str> = rel.split('/').collect();
        for end in 2..parts.len() {
            if parts[end - 1].contains(mod_name) {
                claimed.insert(parts[..end].join("/"));
                break;
            }
        }
    }
    claimed.into_iter().collect()
}

pub fn map_entry_to_source(mod_dir: &Path, entry: &Value) -> PathBuf {
    let text = |key: &str| entry.get(key).and_then(Value::as_str).filter(|s| !s.is_empty());
    let src_rel = text("src_rel").or_else(|| text("rel")).unwrap_or_default();
    match text("src_root") {
        Some(root) => mod_dir.join(root).join(src_rel),
        None => mod_dir.join(src_rel),
    }
}

/// Which source folder a file the CK created in Data goes back to: `Meshes/` when the mod has one, else `data/`.
pub fn infer_source_for_new(mod_dir: &Path, rel: &str) -> (String, String) {
    let rel = rel.replace('\\', "/");
    let mut parts = rel.splitn(2, '/');
    let first = parts.next().unwrap_or_default();
    if first.eq_ignore_ascii_case("meshes") && source_vfs::is_dir(&mod_dir.join("Meshes")) {
        return ("Meshes".to_string(), parts.next().unwrap_or_default().to_string());
    }
    ("data".to_string(), rel)
}

pub fn copy_tree_to_game(
    source_root: &Path,
    dest_root: &Path,
    src_root_name: &str,
    src_rel_prefix: &str,
    workers: usize,
) -> Result<Vec<Value>, BuildError> {
    if !source_vfs::is_dir(&source_root) {
        return Ok(Vec::new());
    }
    let jobs: Vec<LooseCopyJob> = files_under(source_root)
        .into_iter()
        .map(|abs_path| {
            let rel = posix_rel(&abs_path, source_root);
            let src_rel = if src_rel_prefix.is_empty() { rel.clone() } else { format!("{src_rel_prefix}/{rel}") };
            LooseCopyJob {
                dest: dest_root.join(&rel),
                source: abs_path,
                rel: src_rel.clone(),
                src_root: src_root_name.to_string(),
                src_rel,
            }
        })
        .collect();
    copy_loose_jobs(&jobs, workers)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claimed_dirs_stop_at_first_segment_with_the_mod_name() {
        let rels = [
            "Textures/B21_Mod/a/b.dds",
            "Textures/B21_Mod/c.dds",
            "B21_Mod/x.dds",
            "B21_Mod.esp",
            "Meshes/Shared/B21_Mod_extra/n.nif",
            "Sound/FX/other/s.xwm",
        ]
        .map(String::from);
        assert_eq!(
            collect_claimed_dirs(&rels, "B21_Mod"),
            ["Meshes/Shared/B21_Mod_extra", "Textures/B21_Mod"]
        );
    }

    #[test]
    fn infer_source_prefers_meshes_only_when_the_mod_has_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(infer_source_for_new(dir.path(), "Meshes/x/a.nif"), ("data".into(), "Meshes/x/a.nif".into()));
        fs::create_dir(dir.path().join("Meshes")).unwrap();
        assert_eq!(infer_source_for_new(dir.path(), "meshes\\x\\a.nif"), ("Meshes".into(), "x/a.nif".into()));
    }

    #[test]
    fn manifest_mtimes_survive_a_write_read_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let mtimes: Vec<f64> = (0..20_000u64)
            .map(|i| (1_750_000_000_000_000_000 + i * 1_234_567_891 % 90_000_000_000_000_000) as f64 / 1e9)
            .collect();
        write_manifest(dir.path(), &json!({"files": mtimes})).unwrap();
        let read = read_manifest(dir.path()).unwrap();
        let back: Vec<f64> = read["files"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
        assert!(back == mtimes, "mtime floats changed across the manifest round trip");
    }

    #[test]
    fn duplicate_destinations_fold_case_and_name_both_sources() {
        let job = |rel: &str, root: &str, src_rel: &str| LooseCopyJob {
            source: PathBuf::new(),
            dest: PathBuf::new(),
            rel: rel.into(),
            src_root: root.into(),
            src_rel: src_rel.into(),
        };
        let err = validate_unique_copy_destinations(&[
            job("Meshes/A.nif", "data", "Meshes/A.nif"),
            job("meshes/a.NIF", "Meshes", "a.NIF"),
        ])
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "duplicate loose deployment path meshes/a.NIF: data/Meshes/A.nif and Meshes/a.NIF"
        );
    }

    #[test]
    fn manifest_round_trips_with_sorted_keys_and_no_trailing_newline() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_manifest(dir.path()).is_none());
        write_manifest(dir.path(), &json!({"b": 1, "a": [], "c": {"z": 1, "y": "\u{e9}"}})).unwrap();
        let raw = source_vfs::read_to_string(manifest_path(dir.path())).unwrap().replace("\r\n", "\n");
        assert_eq!(raw, "{\n  \"a\": [],\n  \"b\": 1,\n  \"c\": {\n    \"y\": \"\\u00e9\",\n    \"z\": 1\n  }\n}");
        assert_eq!(read_manifest(dir.path()).unwrap()["b"], 1);
        fs::write(manifest_path(dir.path()), "{not json").unwrap();
        assert!(read_manifest(dir.path()).is_none());
    }

    #[test]
    fn source_files_skip_xml_sidecars_and_data_textures() {
        let dir = tempfile::tempdir().unwrap();
        let mod_dir = dir.path();
        for rel in [
            "data/Interface/a.swf",
            "data/Textures/t.dds",
            "data/M.cdx",
            "Meshes/B/m.nif",
            "Meshes/B/behavior.XML",
            "F4SE/Plugins/p.dll",
        ] {
            let path = mod_dir.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"x").unwrap();
        }
        let got: Vec<(String, String, String)> = iter_source_files(mod_dir)
            .into_iter()
            .map(|f| (f.src_root.into(), f.src_rel, f.dest_rel))
            .collect();
        assert_eq!(
            got,
            [
                ("data", "Interface/a.swf", "Interface/a.swf"),
                ("Meshes", "B/m.nif", "Meshes/B/m.nif"),
                ("F4SE", "Plugins/p.dll", "F4SE/Plugins/p.dll"),
            ]
            .map(|(a, b, c)| (a.into(), b.into(), c.into()))
        );
    }

    #[test]
    fn parallel_copy_keeps_job_order_and_reports_size() {
        let dir = tempfile::tempdir().unwrap();
        let jobs: Vec<LooseCopyJob> = (0..20)
            .map(|i| {
                let source = dir.path().join(format!("src{i}.bin"));
                fs::write(&source, vec![0u8; i + 1]).unwrap();
                LooseCopyJob {
                    dest: dir.path().join("out").join(format!("f{i}.bin")),
                    source,
                    rel: format!("f{i}.bin"),
                    src_root: "data".into(),
                    src_rel: format!("f{i}.bin"),
                }
            })
            .collect();
        let entries = copy_loose_jobs(&jobs, 4).unwrap();
        for (i, entry) in entries.iter().enumerate() {
            assert_eq!(entry["rel"], format!("f{i}.bin"));
            assert_eq!(entry["size"], i + 1);
        }
    }
}
