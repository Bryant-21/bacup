//! Background game extraction, with the `smart` manifest skip and the Papyrus mirror.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use mk_core::game_profiles::get_profile;

use crate::extraction::{
    build_manifest, extract_one, find_archives, group_archives_by_update_phase, load_manifest, manifest_matches,
    plan_archive_extraction_batches, resolve_papyrus_source_dir, save_manifest, sync_papyrus_sources,
};

/// Shared cancel flag, polled between work items.
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtractJob {
    pub game: String,
    pub root: PathBuf,
    pub out_dir: PathBuf,
    pub smart: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtractResult {
    pub game: String,
    pub ok: bool,
    pub out_dir: PathBuf,
    pub message: String,
}

#[derive(Debug, Default)]
struct ExtractState {
    progress: f32,
    status: String,
    done: bool,
    error: Option<String>,
    results: Vec<ExtractResult>,
}

/// Shared view of a background extraction; the worker updates it, the UI polls it.
#[derive(Clone, Debug, Default)]
pub struct ExtractHandle {
    state: Arc<Mutex<ExtractState>>,
    cancel: CancelToken,
}

impl ExtractHandle {
    fn with<T>(&self, access: impl FnOnce(&mut ExtractState) -> T) -> T {
        access(&mut self.state.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn progress(&self) -> f32 {
        self.with(|s| s.progress)
    }
    pub fn status(&self) -> String {
        self.with(|s| s.status.clone())
    }
    pub fn done(&self) -> bool {
        self.with(|s| s.done)
    }
    pub fn error(&self) -> Option<String> {
        self.with(|s| s.error.clone())
    }
    pub fn results(&self) -> Vec<ExtractResult> {
        self.with(|s| s.results.clone())
    }
    pub fn cancel(&self) {
        self.cancel.cancel();
    }
    pub fn cancel_token(&self) -> &CancelToken {
        &self.cancel
    }

    pub fn report(&self, progress: f32, status: impl Into<String>) {
        let status = status.into();
        self.with(|s| {
            s.progress = progress;
            s.status = status;
        });
    }
    pub fn finish(&self, error: Option<String>, results: Vec<ExtractResult>) {
        self.with(|s| {
            s.done = true;
            s.error = error;
            s.results = results;
        });
    }
}

const MAX_EXTRACT_WORKERS: usize = 8;

pub fn extract_games(jobs: &[ExtractJob]) -> Result<ExtractHandle, String> {
    extract_games_with_unreal(jobs, Vec::new())
}

pub fn extract_games_with_unreal(jobs: &[ExtractJob], sources: Vec<mk_core::unreal_source::UnrealSource>) -> Result<ExtractHandle, String> {
    for job in jobs {
        if get_profile(&job.game).is_some_and(|p| p.unreal_content_subpath.is_some()) {
            let source = sources.iter().find(|source| source.game_id == job.game)
                .ok_or_else(|| format!("{} requires a configured Unreal source and .usmap", job.game))?;
            if let Some((label, path)) = source.missing_inputs().first() {
                return Err(format!("Missing {label}: {}", path.display()));
            }
        }
    }
    let handle = ExtractHandle::default();
    let worker_handle = handle.clone();
    let jobs = jobs.to_vec();
    thread::Builder::new()
        .name("game-archive-extraction".into())
        .spawn(move || run(&worker_handle, &jobs, &sources))
        .map_err(|e| e.to_string())?;
    Ok(handle)
}

fn run(handle: &ExtractHandle, jobs: &[ExtractJob], sources: &[mk_core::unreal_source::UnrealSource]) {
    let mut results = Vec::new();
    let mut error = None;
    for (index, job) in jobs.iter().enumerate() {
        if handle.cancel_token().is_cancelled() {
            error = Some("Extraction cancelled.".to_owned());
            break;
        }
        let Some(profile) = get_profile(&job.game) else { continue };
        let total_games = jobs.len() as f32;
        handle.report(index as f32 / total_games, format!("Extracting {} ({}/{})...", profile.display_name, index + 1, jobs.len()));
        let outcome = extract_game(handle, job, profile.display_name, profile.archive_format, index as f32 / total_games, 1.0 / total_games)
            .and_then(|outcome| {
                if let Some(source) = sources.iter().find(|source| source.game_id == job.game) {
                    if !matches!(outcome, Outcome::Done) { return Err("No legacy archives found for the remastered source".into()); }
                    handle.report((index as f32 + 0.95) / total_games, "Indexing Unreal packages and source object bindings...");
                    source.write_inventory(&job.out_dir.join(".bacup"), &handle.cancel_token().0)?;
                }
                Ok(outcome)
            });
        match outcome {
            Ok(Outcome::Done) => results.push(ExtractResult {
                game: job.game.clone(),
                ok: true,
                out_dir: job.out_dir.clone(),
                message: format!("Extracted {}", profile.display_name),
            }),
            Ok(Outcome::Skipped) => {}
            Err(message) => {
                results.push(ExtractResult { game: job.game.clone(), ok: false, out_dir: job.out_dir.clone(), message: message.clone() });
                error = Some(message);
            }
        }
    }
    handle.report(1.0, "Extraction complete.");
    handle.finish(error, results);
}

enum Outcome {
    Done,
    /// No `Data` folder or no archives: the wizard moves on silently.
    Skipped,
}

fn extract_game(
    handle: &ExtractHandle,
    job: &ExtractJob,
    name: &str,
    archive_format: &str,
    game_base: f32,
    game_share: f32,
) -> Result<Outcome, String> {
    std::fs::create_dir_all(&job.out_dir).map_err(|e| create_error(name, &job.out_dir, &e))?;
    let data_dir = mk_core::game_profiles::data_dir(&job.game, &job.root);
    if !source_vfs::is_dir(&data_dir) {
        return Ok(Outcome::Skipped);
    }
    let archives = find_archives(&data_dir, archive_format);
    if archives.is_empty() {
        return Ok(Outcome::Skipped);
    }
    let papyrus_dir = resolve_papyrus_source_dir(&job.root, &job.game);
    if job.smart && manifest_matches(load_manifest(&job.out_dir).as_ref(), &data_dir, &archives, papyrus_dir.as_deref()) {
        handle.report(game_base + game_share, format!("Smart extract skipped; {} archive(s) unchanged.", archives.len()));
        return Ok(Outcome::Done);
    }

    let total = archives.len();
    let workers = thread::available_parallelism().map_or(1, usize::from).min(MAX_EXTRACT_WORKERS);
    handle.report(game_base, format!("Extracting {name}: {total} archive(s) with {workers} worker(s)"));
    let (mut completed, mut total_files) = (0, 0);
    let mut failed = Vec::new();
    for group in group_archives_by_update_phase(&archives) {
        for batch in plan_archive_extraction_batches(&group, workers) {
            if handle.cancel_token().is_cancelled() {
                return Err("Extraction cancelled.".into());
            }
            let outcomes: Vec<_> = thread::scope(|scope| {
                let spawned: Vec<_> = batch
                    .iter()
                    .map(|task| scope.spawn(|| extract_one(&task.archive, &job.out_dir, task.file_workers)))
                    .collect();
                batch
                    .iter()
                    .zip(spawned)
                    .map(|(task, join)| (task, join.join().unwrap_or_else(|_| Err("extraction thread panicked".into()))))
                    .collect()
            });
            for (task, outcome) in outcomes {
                completed += 1;
                match outcome {
                    Ok(count) => total_files += count,
                    Err(error) => {
                        log::error!("Error extracting {}: {error}", task.archive.display());
                        failed.push(task.archive.file_name().unwrap_or_default().to_string_lossy().into_owned());
                    }
                }
                handle.report(
                    game_base + (completed as f32 / total as f32) * game_share,
                    format!("Extracting {name}: {completed}/{total} archive(s), {total_files} file(s)"),
                );
            }
        }
    }
    if !failed.is_empty() {
        // Saving the manifest would mark a partial tree complete and later runs would reuse it.
        let more = if failed.len() > 3 { format!(" (+{} more)", failed.len() - 3) } else { String::new() };
        handle.report(game_base + game_share, format!("Extraction of {name} failed"));
        return Err(format!(
            "{name}: {} of {total} archive(s) failed to extract ({}{more}). The extracted data is incomplete and was not recorded; extract again.",
            failed.len(),
            failed.iter().take(3).cloned().collect::<Vec<_>>().join(", "),
        ));
    }
    handle.report(game_base + game_share, format!("Extracted {name} ({total} archives)"));
    mirror_papyrus(papyrus_dir.as_deref(), &job.out_dir);
    save_manifest(&job.out_dir, &build_manifest(&job.game, &data_dir, &archives, papyrus_dir.as_deref()))
        .map_err(|e| format!("Error extracting {name}: cannot save the manifest in {}: {e}", job.out_dir.display()))?;
    Ok(Outcome::Done)
}

fn create_error(name: &str, dir: &Path, error: &std::io::Error) -> String {
    // Windows Controlled folder access reports its block as os error 2 (file not found), so the error alone misleads.
    let hint = if matches!(error.raw_os_error(), Some(2 | 5)) {
        ". If Windows Controlled folder access is on, allow this app under Windows Security > Ransomware protection, \
         or pick a folder outside Desktop and Documents"
    } else {
        ""
    };
    format!("Error extracting {name}: cannot create {}: {error}{hint}", dir.display())
}

fn mirror_papyrus(source: Option<&Path>, out_dir: &Path) {
    if let Some(source) = source
        && let Err(error) = sync_papyrus_sources(source, out_dir)
    {
        log::warn!("Papyrus source mirror failed: {error}");
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtractStatus {
    pub text: String,
    pub up_to_date: bool,
}

/// Whether `extracted` is current against the archives under `root/Data`.
pub fn extraction_status(game: &str, root: &Path, extracted: &Path) -> ExtractStatus {
    let not_extracted = ExtractStatus { text: "No extracted data \u{2014} first run does a full extract.".into(), up_to_date: false };
    if extracted.as_os_str().is_empty() || !source_vfs::is_dir(&extracted) {
        return not_extracted;
    }
    let Some(manifest) = load_manifest(extracted) else { return not_extracted };
    let date: String = manifest.get("extracted_at").and_then(|v| v.as_str()).unwrap_or_default().chars().take(10).collect();
    let data_dir = mk_core::game_profiles::data_dir(game, root);
    if !root.as_os_str().is_empty()
        && source_vfs::is_dir(&data_dir)
        && let Some(profile) = get_profile(game)
    {
        let archives = find_archives(&data_dir, profile.archive_format);
        let papyrus_dir = resolve_papyrus_source_dir(root, game);
        if !manifest_matches(Some(&manifest), &data_dir, &archives, papyrus_dir.as_deref()) {
            return ExtractStatus { text: "Updates available".into(), up_to_date: false };
        }
        let text = if date.is_empty() { "Up to date".to_owned() } else { format!("Up to date ({date})") };
        return ExtractStatus { text, up_to_date: true };
    }
    ExtractStatus { text: if date.is_empty() { "Extracted".into() } else { format!("Extracted ({date})") }, up_to_date: false }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remaster_extraction_requires_unreal_inputs_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        let job = ExtractJob {
            game: "oblivionremastered".into(), root: dir.path().join("source"), out_dir: dir.path().join("output"), smart: true,
        };
        assert!(extract_games(std::slice::from_ref(&job)).is_err());
        assert!(!job.out_dir.exists());
    }

    #[test]
    fn status_follows_the_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let (root, extracted) = (dir.path().join("fo4"), dir.path().join("extracted"));
        let data = root.join("Data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&extracted).unwrap();
        let archive = data.join("Fallout4 - Main.ba2");
        std::fs::write(&archive, b"archive").unwrap();
        assert!(extraction_status("fo4", &root, &extracted).text.starts_with("No extracted"));

        let manifest = build_manifest("fo4", &data, std::slice::from_ref(&archive), None);
        save_manifest(&extracted, &manifest).unwrap();
        let status = extraction_status("fo4", &root, &extracted);
        assert!(status.up_to_date, "{status:?}");

        std::fs::write(&archive, b"archive updated by a patch").unwrap();
        assert_eq!(extraction_status("fo4", &root, &extracted).text, "Updates available");
        assert!(extraction_status("fo4", Path::new(""), &extracted).text.starts_with("Extracted ("));
    }

    #[test]
    fn blocked_folder_errors_point_at_controlled_folder_access() {
        let dir = Path::new(r"C:\Users\someone\Desktop\BACUP\extracted\fo76");
        for code in [2, 5] {
            let error = create_error("Fallout 76", dir, &std::io::Error::from_raw_os_error(code));
            assert!(error.contains(r"cannot create C:\Users\someone\Desktop\BACUP\extracted\fo76"), "{error}");
            assert!(error.contains("Controlled folder access is on, allow this app"), "{error}");
        }
        assert!(!create_error("Fallout 76", dir, &std::io::Error::from_raw_os_error(3)).contains("Controlled"));
    }
}
