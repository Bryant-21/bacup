//! Asset-stage receipts: what each asset or post stage wrote under the mod path, as `path \t size \t blake3 \t stage \t job`
//! rows, plus the stage's inputs, so a stage can be re-run on a corpus and compared (`regen-ab ab-assets`).
//!
//! On when taps are on and `MK_REGEN_TAP_ASSETS` is set: `1` taps every `asset:*` and `post:*` stage, any other value is a
//! comma-separated stage pattern list. Off, a stage boundary costs one mutex push/pop (the active-stage list the RSS
//! sampler reads).
//!
//! Under the tap dir: `assets/manifest.jsonl` (one row per stage), `assets/<seq>-<stage>/inputs.json` and `receipts.tsv`,
//! `assets/archives.jsonl` (archives a pack step wrote; `regen-ab ba2-members` turns them into member manifests).
//!
//! Receipts come from a metadata snapshot of the mod tree before and after the stage: a file is the stage's when it is new
//! or its size or mtime changed. Asset plan stages are serialized while tapping so the attribution is exact.

use std::collections::HashMap;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Instant, SystemTime};

use rayon::prelude::*;
use regen_core::{JobKey, JobKind};
use serde_json::{Value, json};

use crate::{ENV_ASSETS, glob_match};

pub const DIR: &str = "assets";
pub const RECEIPTS: &str = "receipts.tsv";
pub const INPUTS: &str = "inputs.json";
pub const ARCHIVES: &str = "archives.jsonl";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
    /// Relative to the mod path, `/`-separated, case as on disk.
    pub path: String,
    pub size: u64,
    pub blake3: String,
    pub stage: String,
    pub job: String,
}

impl Receipt {
    pub fn row(&self) -> String {
        format!("{}\t{}\t{}\t{}\t{}", self.path, self.size, self.blake3, self.stage, self.job)
    }
}

/// Reads receipts, an `assets.tsv` or a parity `output_tree.tsv` (the last two have no stage/job).
pub fn read_receipts(path: &Path) -> std::io::Result<Vec<Receipt>> {
    let text = source_vfs::read_to_string(path)?;
    let mut rows = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty() && !l.starts_with('#')) {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 3 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, format!("{}: bad row {line:?}", path.display())));
        }
        rows.push(Receipt {
            path: cols[0].to_string(),
            size: cols[1].parse().unwrap_or(0),
            blake3: cols[2].to_string(),
            stage: cols.get(3).unwrap_or(&"").to_string(),
            job: cols.get(4).unwrap_or(&"").to_string(),
        });
    }
    Ok(rows)
}

pub fn write_receipts(path: &Path, receipts: &[Receipt]) -> std::io::Result<()> {
    let mut text = String::with_capacity(receipts.len() * 128);
    for receipt in receipts {
        text.push_str(&receipt.row());
        text.push('\n');
    }
    fs::write(path, text)
}

pub fn hash_file(path: &Path) -> std::io::Result<(u64, String)> {
    let mut hasher = blake3::Hasher::new();
    let size = std::io::copy(&mut source_vfs::open(path)?, &mut hasher)?;
    Ok((size, hasher.finalize().to_hex().to_string()))
}

/// No stage; sorted by path.
pub fn receipts_for_tree(root: &Path) -> std::io::Result<Vec<Receipt>> {
    let snapshot = walk(root, None)?;
    let paths: Vec<&String> = snapshot.keys().collect();
    Ok(hash_paths(root, &paths, "", "", &HashMap::new()))
}


static ACTIVE: Mutex<Vec<(u64, String)>> = Mutex::new(Vec::new());
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static SEQ: AtomicU32 = AtomicU32::new(0);
static SERIAL: Mutex<()> = Mutex::new(());

/// Stage labels running now, oldest first (for the RSS sampler).
pub fn active_stages() -> Vec<String> {
    ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(_, label)| label.clone()).collect()
}

fn asset_patterns() -> Option<&'static [String]> {
    static PATTERNS: OnceLock<Option<Vec<String>>> = OnceLock::new();
    PATTERNS
        .get_or_init(|| {
            let taps = crate::active()?;
            let value = std::env::var(ENV_ASSETS).unwrap_or_default();
            let value = value.trim();
            if !taps.config().hash_assets && value.is_empty() {
                return None;
            }
            if value.is_empty() || value == "1" || value.eq_ignore_ascii_case("true") {
                return Some(vec!["asset:*".into(), "post:*".into()]);
            }
            Some(value.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect())
        })
        .as_deref()
}

pub fn wants(label: &str) -> bool {
    asset_patterns().is_some_and(|patterns| patterns.iter().any(|p| glob_match(p, label)))
}

/// A running stage. Dropping it ends the stage; call [`Stage::finish`] to record success.
pub struct Stage {
    id: u64,
    label: String,
    open: Option<Open>,
    ok: bool,
}

struct Open {
    tap_root: PathBuf,
    dir_name: String,
    mod_path: PathBuf,
    skip: Option<PathBuf>,
    before: Snapshot,
    job: String,
    started: Instant,
    walk_ms: u64,
    _serial: Option<MutexGuard<'static, ()>>,
}

/// `inputs` is called only when the stage is tapped.
pub fn stage(kind: &str, name: &str, mod_path: &Path, inputs: impl FnOnce() -> Value) -> Stage {
    let label = format!("{kind}:{name}");
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).push((id, label.clone()));
    let open = if wants(&label) && source_vfs::is_dir(&mod_path) {
        match open_stage(&label, kind, mod_path, inputs) {
            Ok(open) => Some(open),
            Err(error) => {
                eprintln!("[regen_taps] {label} assets: {error}");
                None
            }
        }
    } else {
        None
    };
    Stage { id, label, open, ok: false }
}

pub fn archives_written(stage: &str, archives: &[PathBuf]) {
    let Some(taps) = crate::active().filter(|_| asset_patterns().is_some()) else { return };
    let dir = taps.config().dir.join(DIR);
    let result = fs::create_dir_all(&dir).and_then(|()| {
        let mut file = fs::OpenOptions::new().create(true).append(true).open(dir.join(ARCHIVES))?;
        for archive in archives {
            let bytes = fs::metadata(archive).map(|m| m.len()).unwrap_or(0);
            writeln!(file, "{}", json!({"stage": stage, "path": archive.to_string_lossy(), "bytes": bytes}))?;
        }
        Ok(())
    });
    if let Err(error) = result {
        eprintln!("[regen_taps] {stage} archives: {error}");
    }
}

impl Stage {
    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn finish(mut self, ok: bool) {
        self.ok = ok;
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if let Some(open) = self.open.take()
            && let Err(error) = close_stage(&self.label, self.ok, open)
        {
            eprintln!("[regen_taps] {} assets: {error}", self.label);
        }
        ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).retain(|(id, _)| *id != self.id);
        // `MK_REGEN_TAP_STOP_AFTER=stage:<label>` ends a capture after a driver stage, as plugin taps do.
        if self.ok && crate::active().and_then(|taps| taps.config().stop_after.as_deref()) == Some(self.label.as_str()) {
            eprintln!("[regen_taps] stopping after {} ({})", self.label, crate::ENV_STOP_AFTER);
            let _ = std::io::stdout().flush();
            std::process::exit(0);
        }
    }
}

fn open_stage(label: &str, kind: &str, mod_path: &Path, inputs: impl FnOnce() -> Value) -> std::io::Result<Open> {
    let serial = (kind == "asset").then(|| SERIAL.lock().unwrap_or_else(|e| e.into_inner()));
    let taps = crate::active().expect("asset patterns imply taps");
    let tap_root = taps.config().dir.join(DIR);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    let dir_name = format!("{seq:04}-{}", crate::sanitize(label));
    fs::create_dir_all(tap_root.join(&dir_name))?;
    let inputs = inputs();
    let inputs_text = serde_json::to_string_pretty(&inputs).unwrap_or_default();
    fs::write(tap_root.join(&dir_name).join(INPUTS), &inputs_text)?;
    let job = short_key(JobKey::new(JobKind::Stage, format!("{label}\n{inputs_text}").as_bytes(), &[]));
    let skip = fs::canonicalize(&taps.config().dir).ok();
    let started = Instant::now();
    let before = walk(mod_path, skip.as_deref())?;
    Ok(Open {
        tap_root,
        dir_name,
        mod_path: mod_path.to_path_buf(),
        skip,
        before,
        job,
        started,
        walk_ms: started.elapsed().as_millis() as u64,
        _serial: serial,
    })
}

fn close_stage(label: &str, ok: bool, open: Open) -> std::io::Result<()> {
    let walk_started = Instant::now();
    let after = walk(&open.mod_path, open.skip.as_deref())?;
    let walk_ms = open.walk_ms + walk_started.elapsed().as_millis() as u64;
    let changed: Vec<&String> = after.iter().filter(|(path, meta)| open.before.get(*path) != Some(meta)).map(|(p, _)| p).collect();
    let mut deleted: Vec<&String> = open.before.keys().filter(|path| !after.contains_key(*path)).collect();
    deleted.sort();
    let hash_started = Instant::now();
    let jobs = sink_jobs(&open.mod_path);
    let receipts = hash_paths(&open.mod_path, &changed, label, &open.job, &jobs);
    let hash_ms = hash_started.elapsed().as_millis() as u64;
    let dir = open.tap_root.join(&open.dir_name);
    write_receipts(&dir.join(RECEIPTS), &receipts)?;
    if !deleted.is_empty() {
        fs::write(dir.join("deleted.txt"), deleted.iter().map(|p| format!("{p}\n")).collect::<String>())?;
    }
    let row = json!({
        "seq": open.dir_name[..4].parse::<u32>().unwrap_or(0),
        "stage": label,
        "ok": ok,
        "dir": open.dir_name,
        "job": open.job,
        "files": receipts.len(),
        "bytes": receipts.iter().map(|r| r.size).sum::<u64>(),
        "deleted": deleted.len(),
        "mod_path": open.mod_path.to_string_lossy(),
        "elapsed_ms": open.started.elapsed().as_millis() as u64,
        "walk_ms": walk_ms,
        "hash_ms": hash_ms,
    });
    let mut file = fs::OpenOptions::new().create(true).append(true).open(open.tap_root.join(crate::MANIFEST))?;
    writeln!(file, "{row}")
}

pub fn read_manifest(tap_dir: &Path) -> std::io::Result<Vec<Value>> {
    let text = source_vfs::read_to_string(tap_dir.join(DIR).join(crate::MANIFEST))?;
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e)))
        .collect()
}


type Snapshot = HashMap<String, (u64, Option<SystemTime>)>;

/// Size and mtime of every file under `root`, keyed by `/`-separated relative path. Skips `skip` (the tap
/// dir), `<root>/logs` (the run's own logs and RSS samples change during every stage) and `<root>/.regen`
/// (the sink's receipt store).
fn walk(root: &Path, skip: Option<&Path>) -> std::io::Result<Snapshot> {
    fn visit(dir: &Path, root: &Path, skip: Option<&Path>) -> std::io::Result<Vec<(String, (u64, Option<SystemTime>))>> {
        let mut files = Vec::new();
        let mut dirs = Vec::new();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                if dir == root && (entry.file_name().eq_ignore_ascii_case("logs") || entry.file_name() == ".regen") {
                    continue;
                }
                if skip.is_some() && fs::canonicalize(&path).ok().as_deref() == skip {
                    continue;
                }
                dirs.push(path);
            } else if kind.is_file() {
                let meta = entry.metadata()?;
                let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
                files.push((rel, (meta.len(), meta.modified().ok())));
            }
        }
        let nested: Vec<_> = dirs.par_iter().map(|d| visit(d, root, skip)).collect::<std::io::Result<_>>()?;
        files.extend(nested.into_iter().flatten());
        Ok(files)
    }
    Ok(visit(root, root, skip)?.into_iter().collect())
}

fn short_key(key: JobKey) -> String {
    key.to_hex()[..16].to_string()
}

/// The sink's receipt store: (blake3, job key) per mod-relative lowercased path. A stage that writes
/// through `regen_core::Sink` keys each file by the job that wrote it; any other file gets the stage key.
fn sink_jobs(mod_path: &Path) -> HashMap<String, (String, String)> {
    regen_core::sink::load_receipts(mod_path)
        .unwrap_or_default()
        .into_iter()
        .map(|r| (format!("data/{}", r.path.key()), (r.blake3_hex(), short_key(r.by.key))))
        .collect()
}

fn hash_paths(root: &Path, paths: &[&String], stage: &str, job: &str, jobs: &HashMap<String, (String, String)>) -> Vec<Receipt> {
    let mut receipts: Vec<Receipt> = paths
        .par_iter()
        .filter_map(|rel| {
            // A file removed again before the hash is not an output of the stage.
            let (size, blake3) = hash_file(&root.join(rel.as_str())).ok()?;
            let job = match jobs.get(&rel.to_ascii_lowercase()) {
                Some((hash, key)) if *hash == blake3 => key.clone(),
                _ => job.to_string(),
            };
            Some(Receipt { path: (*rel).clone(), size, blake3, stage: stage.to_string(), job })
        })
        .collect();
    receipts.sort_by(|a, b| a.path.cmp(&b.path));
    receipts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_diff_finds_new_and_changed_files_and_skips_logs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("data/Textures")).unwrap();
        fs::create_dir_all(root.join("logs")).unwrap();
        fs::write(root.join("data/Textures/a.dds"), b"aaaa").unwrap();
        fs::write(root.join("data/Textures/b.dds"), b"bb").unwrap();
        let before = walk(root, None).unwrap();
        assert_eq!(before.len(), 2);
        fs::write(root.join("data/Textures/b.dds"), b"bbb").unwrap();
        fs::write(root.join("data/Textures/c.dds"), b"c").unwrap();
        fs::write(root.join("logs/x.log"), b"x").unwrap();
        let after = walk(root, None).unwrap();
        let mut changed: Vec<&String> = after.iter().filter(|(p, m)| before.get(*p) != Some(m)).map(|(p, _)| p).collect();
        changed.sort();
        assert_eq!(changed, ["data/Textures/b.dds", "data/Textures/c.dds"]);
        let receipts = hash_paths(root, &changed, "asset:t", "j", &HashMap::new());
        assert_eq!(receipts[0].size, 3);
        assert_eq!(receipts[1].blake3, blake3::hash(b"c").to_hex().to_string());

        let tsv = root.join("r.tsv");
        write_receipts(&tsv, &receipts).unwrap();
        assert_eq!(read_receipts(&tsv).unwrap(), receipts);
        let tree = receipts_for_tree(&root.join("data")).unwrap();
        assert_eq!(tree.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(), ["Textures/a.dds", "Textures/b.dds", "Textures/c.dds"]);
    }
}
