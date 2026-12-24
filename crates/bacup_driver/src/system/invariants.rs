//! Post-run output invariants: plugin set, no assets under the source prefix, valid BGSMs that
//! cast shadows.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use walkdir::WalkDir;

const PLUGIN_EXTENSIONS: [&str; 3] = ["esm", "esp", "esl"];
const ASSET_KINDS: [&str; 4] = ["Meshes", "Materials", "Textures", "Sound"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunInvariantResult {
    pub ok: bool,
    pub failures: Vec<String>,
}

/// Reads a `.bgsm` and reports its `CastShadows` flag. The BGSM codec lives in the materials
/// crate; the caller supplies it.
pub trait BgsmCastShadows: Sync {
    fn cast_shadows(&self, bgsm_bytes: &[u8]) -> Result<bool, String>;
}

pub fn check_run_invariants(
    out_dir: &Path,
    expected_plugins: &[String],
    source_prefix: &str,
    allowed_asset_prefixes: &[String],
    max_workers: usize,
    bgsm: &dyn BgsmCastShadows,
) -> RunInvariantResult {
    let asset_root = if source_vfs::is_dir(&out_dir.join("data")) { out_dir.join("data") } else { out_dir.to_path_buf() };
    let mut failures = Vec::new();

    let mut actual_plugins: Vec<String> = std::fs::read_dir(out_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| source_vfs::is_file(&entry.path()))
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let ext = Path::new(&name).extension()?.to_string_lossy().to_lowercase();
            (PLUGIN_EXTENSIONS.contains(&ext.as_str()) && !name.starts_with('.')).then_some(name)
        })
        .collect();
    actual_plugins.sort();
    let mut expected: Vec<String> = expected_plugins.to_vec();
    expected.sort();
    if actual_plugins != expected {
        failures.push(format!("plugin set mismatch: {} vs {}", python_list(&actual_plugins), python_list(&expected)));
    }

    let max_workers = max_workers.max(1);
    let started = Instant::now();
    let allowed: HashSet<&str> = allowed_asset_prefixes.iter().map(String::as_str).collect();
    let kind_roots: Vec<PathBuf> = ASSET_KINDS.iter().map(|kind| asset_root.join(kind)).filter(|p| source_vfs::is_dir(&p)).collect();
    let results = ordered_par_map(&kind_roots, max_workers.min(kind_roots.len().max(1)), |root| {
        scan_asset_prefix(root, source_prefix, &allowed)
    });
    let asset_files: usize = results.iter().map(|(count, _)| count).sum();
    for (_, asset_failures) in results {
        failures.extend(asset_failures);
    }
    log::info!(
        "invariant loose_asset_scan: root={} files={asset_files} workers={max_workers} elapsed={:.3}s",
        asset_root.display(),
        started.elapsed().as_secs_f64()
    );

    let materials_root = asset_root.join("Materials");
    if source_vfs::is_dir(&materials_root) {
        let started = Instant::now();
        let bgsm_paths: Vec<PathBuf> = WalkDir::new(&materials_root)
            .sort_by_file_name()
            .into_iter()
            .flatten()
            .filter(|e| e.file_type().is_file() && e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("bgsm")))
            .map(|e| e.into_path())
            .collect();
        let checked = ordered_par_map(&bgsm_paths, max_workers, |path| check_bgsm(path, bgsm));
        failures.extend(checked.into_iter().flatten());
        log::info!(
            "invariant bgsm_scan: root={} files={} workers={max_workers} elapsed={:.3}s",
            materials_root.display(),
            bgsm_paths.len(),
            started.elapsed().as_secs_f64()
        );
    }

    RunInvariantResult { ok: failures.is_empty(), failures }
}

/// Bracketed, single-quoted list form (`['a', 'b']`) used in messages.
fn python_list(items: &[String]) -> String {
    format!("[{}]", items.iter().map(|i| format!("'{i}'")).collect::<Vec<_>>().join(", "))
}

/// `executor.map`: results in input order, work spread over `workers` scoped threads.
fn ordered_par_map<T: Sync, R: Send>(items: &[T], workers: usize, work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    if workers <= 1 || items.len() <= 1 {
        return items.iter().map(&work).collect();
    }
    let next = AtomicUsize::new(0);
    let slots: Mutex<Vec<Option<R>>> = Mutex::new((0..items.len()).map(|_| None).collect());
    std::thread::scope(|scope| {
        for _ in 0..workers.min(items.len()) {
            scope.spawn(|| loop {
                let index = next.fetch_add(1, Ordering::SeqCst);
                let Some(item) = items.get(index) else { break };
                let result = work(item);
                slots.lock().unwrap()[index] = Some(result);
            });
        }
    });
    slots.into_inner().unwrap().into_iter().flatten().collect()
}

fn scan_asset_prefix(kind_root: &Path, source_prefix: &str, allowed: &HashSet<&str>) -> (usize, Vec<String>) {
    let mut failures = Vec::new();
    let mut count = 0;
    for entry in WalkDir::new(kind_root).sort_by_file_name().into_iter().flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        count += 1;
        let first = entry.path().strip_prefix(kind_root).ok().and_then(|rel| rel.components().next());
        if let Some(first) = first {
            let first = first.as_os_str().to_string_lossy();
            if !allowed.contains(first.as_ref()) && first.to_lowercase() == source_prefix.to_lowercase() {
                failures.push(format!("asset inside source prefix: {}", entry.path().display()));
            }
        }
    }
    (count, failures)
}

fn check_bgsm(path: &Path, bgsm: &dyn BgsmCastShadows) -> Option<String> {
    let verdict = source_vfs::read(path).map_err(|e| e.to_string()).and_then(|bytes| bgsm.cast_shadows(&bytes));
    match verdict {
        Err(err) => Some(format!("invalid BGSM: {}: {err}", path.display())),
        Ok(false) => Some(format!("BGSM with bCastShadows=False: {}", path.display())),
        Ok(true) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FlagByte;
    impl BgsmCastShadows for FlagByte {
        fn cast_shadows(&self, bytes: &[u8]) -> Result<bool, String> {
            match bytes.first() {
                Some(1) => Ok(true),
                Some(0) => Ok(false),
                _ => Err("truncated".into()),
            }
        }
    }

    fn touch(path: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn run(root: &Path, workers: usize) -> RunInvariantResult {
        check_run_invariants(root, &["SeventySix.esm".into()], "SeventySix", &["Allowed".into()], workers, &FlagByte)
    }

    #[test]
    fn clean_output_passes() {
        let dir = tempfile::tempdir().unwrap();
        touch(&dir.path().join("SeventySix.esm"), b"x");
        touch(&dir.path().join("data/Materials/ok/a.bgsm"), &[1]);
        touch(&dir.path().join("data/Meshes/Allowed/a.nif"), b"x");
        assert!(run(dir.path(), 4).ok);
    }

    #[test]
    fn reports_every_failure_kind_in_input_order() {
        let dir = tempfile::tempdir().unwrap();
        touch(&dir.path().join("Other.esp"), b"x");
        touch(&dir.path().join(".hidden.esm"), b"x");
        touch(&dir.path().join("data/Meshes/seventysix/a.nif"), b"x");
        touch(&dir.path().join("data/Materials/a_shadowless.bgsm"), &[0]);
        touch(&dir.path().join("data/Materials/b_broken.bgsm"), &[]);
        for workers in [1, 4] {
            let result = run(dir.path(), workers);
            assert!(!result.ok);
            assert_eq!(result.failures.len(), 4, "{:?}", result.failures);
            assert!(result.failures[0].starts_with("plugin set mismatch: ['Other.esp'] vs ['SeventySix.esm']"));
            assert!(result.failures[1].starts_with("asset inside source prefix:"));
            assert!(result.failures[2].starts_with("BGSM with bCastShadows=False"));
            assert!(result.failures[3].starts_with("invalid BGSM"));
        }
    }
}
