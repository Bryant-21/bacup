use conv_core::error::ConversionError;
// Phase: copy_sounds. Params: { "sound_paths": [ { "source_path": "...", "resolved_path": "/abs/..." } ] }
// A sound the target game already ships counts as records_dropped. A missing source is a rate-limited warning (full
// list in <mod>/debug/sounds/missing_audio.txt), not items_failed. Of several entries naming one output, the first in plan order writes it.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rayon::prelude::*;
use regen_core::{AssetJob, DataPath, ItemFailure, JobCx, JobKey, JobKind, Jobs};
use serde_json::Value as JsonValue;

use crate::phase::progress::ProgressReporter;
use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};

const MISSING_EXAMPLE_LIMIT: usize = 25;
const MISSING_AUDIO_RECEIPT: &str = "debug/sounds/missing_audio.txt";

/// Game-profile ids that count as asset-prefix path components (mirrors
/// `bacup_lib.paths._KNOWN_ASSET_PREFIXES`).
const KNOWN_ASSET_PREFIXES: [&str; 7] = [
    "fnv",
    "fo3",
    "fo4",
    "fo76",
    "oblivion",
    "skyrimse",
    "starfield",
];

const KNOWN_ROOTS: [&str; 4] = ["Meshes", "Textures", "Materials", "Sound"];

struct SoundEntry {
    source_path: String,
    resolved_path: String,
}

enum Plan {
    /// The target game already ships it (records_dropped).
    BaseGame,
    Missing(String),
    Failed(String),
    /// An earlier entry in the plan writes the same output (silent skip).
    Duplicate,
    Job(SoundJob),
}

struct SoundJob {
    source_path: String,
    /// (source file, output) pairs; one for a file source, every file for a folder source.
    files: Vec<(PathBuf, DataPath)>,
    /// The output is already on disk (a resumed run): adopt it instead of copying.
    existing: bool,
    /// The largest source file (the copy holds one whole file at a time).
    input_bytes: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SoundOutcome {
    Copied,
    Existing,
}

impl AssetJob for SoundJob {
    const KIND: JobKind = JobKind::Sound;
    type Out = SoundOutcome;

    fn key(&self) -> JobKey {
        let mut params = self.source_path.clone();
        let mut inputs = Vec::with_capacity(self.files.len());
        for (source, at) in &self.files {
            params.push('\n');
            params.push_str(at.as_str());
            inputs.push(regen_core::jobs::input_fingerprint(source));
        }
        JobKey::new(Self::KIND, params.as_bytes(), &inputs)
    }

    fn estimate(&self) -> u64 {
        Self::KIND.estimate(self.input_bytes)
    }

    fn run(&self, cx: &JobCx<'_>) -> Result<SoundOutcome, ItemFailure> {
        let failed = |error: regen_core::SinkError| {
            ItemFailure::Failed(format!("Audio failed: {}: {error}", self.source_path))
        };
        for (source, at) in &self.files {
            if self.existing {
                cx.sink().adopt(at, cx.by()).map_err(failed)?;
            } else {
                cx.sink().put_file(at, source, cx.by()).map_err(failed)?;
            }
        }
        Ok(if self.existing { SoundOutcome::Existing } else { SoundOutcome::Copied })
    }

    /// The key covers every (source, output) pair; an adopted existing output is not this job's product.
    fn cacheable(&self, out: &SoundOutcome) -> bool {
        *out == SoundOutcome::Copied
    }

    fn cached(&self, _outputs: &[regen_core::Receipt]) -> Option<SoundOutcome> {
        Some(SoundOutcome::Copied)
    }
}

/// The regen's one sink and budget; a run without an output sink (tests) gets a core of its own.
pub(crate) fn asset_jobs_core(ctx: &PhaseCtx<'_>) -> Arc<crate::run::AssetJobCore> {
    ctx.run.asset_jobs.clone().unwrap_or_else(|| {
        let archive = ctx.run.output_sink.clone().map(|sink| sink as Arc<dyn regen_core::ArchiveSink>);
        Arc::new(crate::run::AssetJobCore::new(ctx.mod_path, archive, ctx.run.config.asset_cache))
    })
}

pub struct CopySoundsPhase;

impl Phase for CopySoundsPhase {
    fn name(&self) -> &'static str {
        "copy_sounds"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        let entries = parse_sound_entries(ctx.params)?;
        let total = entries.len() as u32;
        let asset_root = conv_core::legacy_assets::legacy_asset_root(ctx.run.source.as_str());
        emit_sound_output_collision_warnings(ctx, &entries, asset_root);

        let reporter = ProgressReporter::new("copy_sounds", total, ctx.run.event_tx.clone());
        let jobs_core = asset_jobs_core(ctx);
        // With the fingerprint cache an existing output is reused only when its source is unchanged; without it, any is adopted.
        let adopt_existing = jobs_core.sink.cache().is_none_or(|cache| cache.mode() == regen_core::CacheMode::Off);
        let plans = plan_sounds(
            entries,
            ctx.mod_path,
            ctx.target_extracted_dir,
            ctx.run.target_assets.as_deref(),
            adopt_existing,
            asset_root,
        );
        let mut skipped = 0u32;
        let mut missing = Vec::new();
        let mut error_messages = Vec::new();
        let mut jobs = Vec::new();
        for plan in plans {
            match plan {
                Plan::BaseGame => skipped += 1,
                Plan::Missing(source_path) => missing.push(source_path),
                Plan::Failed(message) => error_messages.push(message),
                Plan::Duplicate => {}
                Plan::Job(job) => {
                    jobs.push(job);
                    continue;
                }
            }
            reporter.inc(1);
        }

        let sink = &jobs_core.sink;
        let runner = Jobs {
            workers: ctx.run.config.conversion_workers,
            budget: &jobs_core.budget,
            sink,
            gpu: None,
            cancel: ctx.cancel,
        };
        let results = runner.run_with(&jobs, || reporter.inc(1));
        reporter.finish();

        let mut copied = 0u32;
        let mut failed = error_messages.len() as u32;
        let mut cancelled = false;
        for result in results {
            match result {
                Ok(SoundOutcome::Copied) => copied += 1,
                Ok(SoundOutcome::Existing) => {}
                Err(ItemFailure::Cancelled) => cancelled = true,
                Err(ItemFailure::Failed(message)) => {
                    failed += 1;
                    error_messages.push(message);
                }
            }
        }
        if let Err(error) = regen_core::sink::store_receipts(ctx.mod_path, &sink.receipts()) {
            error_messages.push(format!("copy_sounds: receipt store: {error}"));
        }

        // The source game's records name sounds its own data never shipped; that is not a conversion failure.
        if !missing.is_empty() {
            let receipt = ctx.mod_path.join(MISSING_AUDIO_RECEIPT);
            let written = receipt.parent().map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(&receipt, missing.join("\n") + "\n"));
            if let Err(error) = written {
                error_messages.push(format!("copy_sounds: {}: {error}", receipt.display()));
            }
            for source_path in missing.iter().take(MISSING_EXAMPLE_LIMIT) {
                let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                    phase: "copy_sounds",
                    level: LogLevel::Warn,
                    message: format!("Audio not found: {source_path}"),
                });
            }
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                phase: "copy_sounds",
                level: LogLevel::Warn,
                message: format!("{} audio files absent from the source data; list in {MISSING_AUDIO_RECEIPT}", missing.len()),
            });
        }
        for message in error_messages {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                phase: "copy_sounds",
                level: LogLevel::Error,
                message,
            });
        }
        if cancelled {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                phase: "copy_sounds",
                level: LogLevel::Warn,
                message: "copy_sounds: cancelled".to_string(),
            });
        }
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: "copy_sounds",
            level: LogLevel::Info,
            message: format!("copy_sounds: copied={copied}, base_game_skipped={skipped}, missing={}, failed={failed}", missing.len()),
        });

        let _ = ctx.run.event_tx.try_send(PhaseEvent::Progress {
            phase: "copy_sounds",
            current: total,
            total,
            item: None,
        });

        Ok(PhaseReport {
            assets_written: copied,
            records_dropped: skipped,
            warnings: failed + missing.len() as u32,
            items_failed: failed,
            ..Default::default()
        })
    }
}

/// Classifies every entry in plan order (file checks run in parallel). The first of several entries naming one output
/// writes it, so the result never depends on timing. A legacy run (`asset_root`) never falls back to the target's own file.
fn plan_sounds(
    entries: Vec<SoundEntry>,
    mod_path: &Path,
    target_extracted_dir: Option<&Path>,
    target_assets: Option<&crate::target_assets::TargetAssetStore>,
    adopt_existing: bool,
    asset_root: Option<&str>,
) -> Vec<Plan> {
    let data_root = mod_path.join("data");
    let mut plans: Vec<Plan> = entries
        .into_par_iter()
        .map(|entry| {
            let target_has = asset_root.is_none() && audio_extension_variants(&sound_dedup_subpath(&entry.source_path)).iter().any(|dedup| {
                match target_assets {
                    Some(store) => store.has_asset(dedup),
                    None => target_extracted_dir.is_some_and(|root| source_vfs::exists(&root.join(Path::new(dedup)))),
                }
            });
            if target_has {
                return Plan::BaseGame;
            }
            let source = Path::new(&entry.resolved_path);
            if entry.resolved_path.is_empty() || !source_vfs::exists(&source) {
                return Plan::Missing(entry.source_path);
            }
            let subpath = apply_resolved_extension(rooted_sound_output_subpath(&entry.source_path, asset_root), &entry.resolved_path);
            let output = data_root.join(Path::new(&subpath));
            let existing = adopt_existing && source_vfs::exists(&output);
            let files = if existing {
                sound_files(&output, &output, &subpath)
            } else {
                sound_files(source, source, &subpath)
            };
            match files {
                Ok(files) => {
                    let input_bytes = files.iter().filter_map(|(file, _)| source_vfs::len(file).ok()).max().unwrap_or(0);
                    Plan::Job(SoundJob { source_path: entry.source_path, files, existing, input_bytes })
                }
                Err(error) => Plan::Failed(format!("Audio failed: {}: {error}", entry.source_path)),
            }
        })
        .collect();
    let mut claimed = HashSet::new();
    for plan in &mut plans {
        if let Plan::Job(job) = plan {
            if job.files.iter().any(|(_, at)| claimed.contains(&at.key())) {
                *plan = Plan::Duplicate;
            } else {
                claimed.extend(job.files.iter().map(|(_, at)| at.key()));
            }
        }
    }
    plans
}

/// (file, output) pairs under `root`, sorted so a folder copies in a fixed order.
fn sound_files(root: &Path, path: &Path, subpath: &str) -> Result<Vec<(PathBuf, DataPath)>, ConversionError> {
    if !source_vfs::is_dir(&path) {
        let rel = path.strip_prefix(root).map_err(ConversionError::external)?;
        let at = if rel.as_os_str().is_empty() {
            subpath.to_string()
        } else {
            format!("{subpath}/{}", rel.to_string_lossy().replace('\\', "/"))
        };
        return Ok(vec![(path.to_path_buf(), DataPath::new(&at).map_err(|e| e.to_string())?)]);
    }
    let mut children = source_vfs::read_dir(path).map_err(|e| ConversionError::context(format!("{}: {e}", path.display()), e))?;
    children.sort();
    let mut files = Vec::new();
    for child in children {
        files.extend(sound_files(root, &child, subpath)?);
    }
    Ok(files)
}

fn parse_sound_entries(p: &JsonValue) -> Result<Vec<SoundEntry>, PhaseError> {
    let list = p
        .get("sound_paths")
        .and_then(|v| v.as_array())
        .ok_or_else(|| PhaseError::BadParams("missing sound_paths".into()))?;
    let mut out = Vec::with_capacity(list.len());
    for item in list {
        let source_path = item
            .get("source_path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| PhaseError::BadParams("sound entry missing source_path".into()))?
            .to_string();
        let resolved_path = item
            .get("resolved_path")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        out.push(SoundEntry {
            source_path,
            resolved_path,
        });
    }
    Ok(out)
}

fn emit_sound_output_collision_warnings(ctx: &mut PhaseCtx<'_>, entries: &[SoundEntry], asset_root: Option<&str>) {
    let mut by_output: HashMap<String, (String, Vec<String>)> = HashMap::new();
    for entry in entries {
        let output = rooted_sound_output_subpath(&entry.source_path, asset_root);
        let key = output.to_ascii_lowercase();
        let (_, sources) = by_output.entry(key).or_insert_with(|| (output, Vec::new()));
        if !sources
            .iter()
            .any(|source| source.eq_ignore_ascii_case(&entry.source_path))
        {
            sources.push(entry.source_path.clone());
        }
    }

    let mut collision_count = 0usize;
    for (_key, (output, sources)) in by_output {
        if sources.len() <= 1 {
            continue;
        }
        collision_count += 1;
        if collision_count <= 25 {
            let preview = sources
                .iter()
                .take(8)
                .cloned()
                .collect::<Vec<_>>()
                .join("; ");
            let suffix = if sources.len() > 8 { "; ..." } else { "" };
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                phase: "copy_sounds",
                level: LogLevel::Warn,
                message: format!(
                    "copy_sounds: duplicate output path {output} from {} sources: {preview}{suffix}",
                    sources.len()
                ),
            });
        }
    }
    if collision_count > 25 {
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: "copy_sounds",
            level: LogLevel::Warn,
            message: format!(
                "copy_sounds: {} additional duplicate output paths",
                collision_count - 25
            ),
        });
    }
}

/// Dedup key, as `_sound_data_subpath`: normalize backslashes, keep music under a "Music/" root, otherwise ensure a
/// "sound/" root (lowercase compare). No prefix is stripped.
fn sound_dedup_subpath(source_path: &str) -> String {
    let path = source_path
        .replace('\\', "/")
        // A folder FNAM (the engine picks a file inside) ends in a separator.
        .trim_matches('/')
        .to_string();
    let lower = path.to_ascii_lowercase();
    if lower.starts_with("data/music/") {
        return format!("Music/{}", &path[11..]);
    }
    if lower.starts_with("music/") {
        return format!("Music/{}", &path[6..]);
    }
    if path.to_ascii_lowercase().starts_with("sound/") {
        path
    } else {
        format!("sound/{path}")
    }
}

fn sound_output_subpath(source_path: &str) -> String {
    apply_asset_prefix(&sound_dedup_subpath(source_path))
}

/// Under a legacy run's per-game root; voice and `B21Legacy` slots are already per plugin / game and stay.
fn rooted_sound_output_subpath(source_path: &str, asset_root: Option<&str>) -> String {
    let subpath = sound_output_subpath(source_path);
    match asset_root {
        Some(root) => conv_core::legacy_assets::rooted_data_path(&subpath, root).into_owned(),
        None => subpath,
    }
}

const AUDIO_EXTS: [&str; 3] = ["wav", "xwm", "fuz"];

fn is_audio_ext(ext: &str) -> bool {
    AUDIO_EXTS
        .iter()
        .any(|known| known.eq_ignore_ascii_case(ext))
}

/// `path` first, then its other audio extensions: the engine plays a record's `.wav` from the `.xwm`/`.fuz` the game ships.
fn audio_extension_variants(path: &str) -> Vec<String> {
    let Some((stem, ext)) = path.rsplit_once('.').filter(|(_, ext)| is_audio_ext(ext)) else {
        return vec![path.to_string()];
    };
    std::iter::once(path.to_string())
        .chain(AUDIO_EXTS.iter().filter(|alt| !alt.eq_ignore_ascii_case(ext)).map(|alt| format!("{stem}.{alt}")))
        .collect()
}

/// Keeps the real source format: records name a `.wav` that may exist on disk only as `.xwm`/`.fuz`, and a byte copy
/// would write that data into a `.wav`. Directory sources and non-audio resolves keep the record name.
fn apply_resolved_extension(subpath: String, resolved_path: &str) -> String {
    if resolved_path.is_empty() {
        return subpath;
    }
    let resolved = Path::new(resolved_path);
    if source_vfs::is_dir(&resolved) {
        return subpath;
    }
    let Some(resolved_ext) = resolved.extension().and_then(|e| e.to_str()) else {
        return subpath;
    };
    if !is_audio_ext(resolved_ext) {
        return subpath;
    }
    let current = Path::new(&subpath);
    let cur_ext = current.extension().and_then(|e| e.to_str()).unwrap_or("");
    if !is_audio_ext(cur_ext) || cur_ext.eq_ignore_ascii_case(resolved_ext) {
        return subpath;
    }
    current
        .with_extension(resolved_ext)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Port of `bacup_lib.paths.apply_asset_prefix`, enough for the "sound/"-rooted inputs this phase produces.
/// Unchanged when the leading component is not a known root.
fn apply_asset_prefix(path: &str) -> String {
    let normalized = strip_data_prefix_before_known_root(&mk_core::asset_path::to_forward_keep_case(path));
    if normalized.is_empty() {
        return path.to_string();
    }
    let mut parts: Vec<String> = normalized.split('/').map(|s| s.to_string()).collect();
    if parts.is_empty() {
        return path.to_string();
    }
    let Some(root) = KNOWN_ROOTS
        .iter()
        .find(|known| known.eq_ignore_ascii_case(&parts[0]))
    else {
        return path.to_string();
    };
    parts[0] = (*root).to_string();
    if parts.len() > 1
        && KNOWN_ASSET_PREFIXES
            .iter()
            .any(|pfx| pfx.eq_ignore_ascii_case(&parts[1]))
    {
        let mut collapsed = Vec::with_capacity(parts.len() - 1);
        collapsed.push(parts[0].clone());
        collapsed.extend_from_slice(&parts[2..]);
        parts = collapsed;
    }
    parts.join("/")
}

fn strip_data_prefix_before_known_root(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').collect();
    if parts.len() > 2
        && parts[0].eq_ignore_ascii_case("data")
        && KNOWN_ROOTS.iter().any(|r| r.eq_ignore_ascii_case(parts[1]))
    {
        parts[1..].join("/")
    } else {
        path.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_only_in_the_extracted_tree_is_not_base_game_when_the_store_is_open() {
        let root = tempfile::tempdir().unwrap();
        let extracted = root.path().join("extracted");
        std::fs::create_dir_all(extracted.join("sound/fx")).unwrap();
        std::fs::write(extracted.join("sound/fx/phantom.wav"), b"wav").unwrap();
        let source = root.path().join("phantom.wav");
        std::fs::write(&source, b"wav").unwrap();
        let store = crate::target_assets::tests::test_store(root.path(), Default::default());
        let entry = || SoundEntry { source_path: "fx/phantom.wav".into(), resolved_path: source.to_string_lossy().into_owned() };

        let with_store = plan_sounds(vec![entry()], root.path(), Some(&extracted), Some(&store), true, None);
        let without_store = plan_sounds(vec![entry()], root.path(), Some(&extracted), None, true, None);

        assert!(!matches!(with_store[0], Plan::BaseGame));
        assert!(matches!(without_store[0], Plan::BaseGame));
    }

    #[test]
    fn legacy_sounds_land_under_the_game_root_even_when_the_target_ships_them() {
        let root = tempfile::tempdir().unwrap();
        let extracted = root.path().join("extracted");
        std::fs::create_dir_all(extracted.join("sound/fx")).unwrap();
        std::fs::write(extracted.join("sound/fx/boom.wav"), b"wav").unwrap();
        let source = root.path().join("boom.wav");
        std::fs::write(&source, b"wav").unwrap();
        let entry = SoundEntry { source_path: "fx/boom.wav".into(), resolved_path: source.to_string_lossy().into_owned() };
        let plans = plan_sounds(vec![entry], root.path(), Some(&extracted), None, true, Some("fnv"));
        let Plan::Job(job) = &plans[0] else { panic!("a legacy sound is copied, not taken from the target") };
        assert_eq!(job.files[0].1.as_str(), "Sound/fnv/fx/boom.wav");
        assert_eq!(rooted_sound_output_subpath("Sound/fo3/fx/boom.wav", Some("fo3")), "Sound/fo3/fx/boom.wav");
        assert_eq!(rooted_sound_output_subpath(r"Sound\Voice\FO3.esm\x.fuz", Some("fo3")), "Sound/Voice/FO3.esm/x.fuz");
        assert_eq!(rooted_sound_output_subpath("Music/fnv/Explore/a.xwm", Some("fnv")), "Music/fnv/Explore/a.xwm");
        assert_eq!(rooted_sound_output_subpath("fx/boom.wav", None), "Sound/fx/boom.wav");
    }

    #[test]
    fn legacy_sound_files_land_where_the_translated_sndr_names_them() {
        use conv_rules_legacy::translate::sounds::canonical_fo4_sound_path;
        for root in ["fnv", "fo3"] {
            for fnam in [r"fx\amb\AMBWind01.wav", r"Sound\FX\NPC\Dog\bark.wav", r"Data\Sound\fx\ui\click.wav", "fx/fst/step.wav"] {
                // Mirrors the asset collector's source path: `/` separators, no leading `data/`.
                let collected = fnam.replace('\\', "/");
                let collected = collected.get(..5).filter(|head| head.eq_ignore_ascii_case("data/")).map_or(collected.as_str(), |_| &collected[5..]);
                let written = rooted_sound_output_subpath(collected, Some(root));
                let anam = canonical_fo4_sound_path(fnam, Some(root)).unwrap();
                let named = anam.strip_prefix("data\\").unwrap().replace('\\', "/");
                assert_eq!(written.to_ascii_lowercase(), named.to_ascii_lowercase(), "{root}: {fnam}");
                assert!(written.to_ascii_lowercase().starts_with(&format!("sound/{root}/")), "{written}");
            }
        }
    }

    #[test]
    fn copy_sounds_matches_python_semantics() {
        use crate::phase::{Phase, PhaseCtx, PhaseReport};
        use crate::run::{RunConfig, RunError, RunParams, create_run};
        use crate::game::Game;
        use std::sync::atomic::AtomicBool;

        let temp = tempfile::tempdir().unwrap();
        let src_root = temp.path().join("src");
        let target_extracted = temp.path().join("target");
        let mod_dir = temp.path().join("mod");
        std::fs::create_dir_all(&src_root).unwrap();

        let a_src = src_root.join("present.wav");
        std::fs::write(&a_src, b"AAAA").unwrap();
        let a_dedup = target_extracted.join("sound/fx/present.wav");
        std::fs::create_dir_all(a_dedup.parent().unwrap()).unwrap();
        std::fs::write(&a_dedup, b"base").unwrap();

        let b_target = target_extracted.join("music/mus_combat_low_02.xwm");
        std::fs::create_dir_all(b_target.parent().unwrap()).unwrap();
        std::fs::write(&b_target, b"base").unwrap();

        let c_src = src_root.join("boom.wav");
        std::fs::write(&c_src, b"BOOM").unwrap();

        let music_src = src_root.join("music.wav");
        std::fs::write(&music_src, b"MUSIC").unwrap();

        let d_src = src_root.join("explode.wav");
        std::fs::write(&d_src, b"DDDD").unwrap();

        let e_src = src_root.join("exists.wav");
        std::fs::write(&e_src, b"NEW").unwrap();
        let e_out = mod_dir.join("data/Sound/fx/exists.wav");
        std::fs::create_dir_all(e_out.parent().unwrap()).unwrap();
        std::fs::write(&e_out, b"OLD").unwrap();

        let f_src = src_root.join("radio.xwm");
        std::fs::write(&f_src, b"XWM").unwrap();

        let owned = create_run(RunParams {
            source: Game::Fo76,
            target: Game::Fo4,
            source_handle_id: 9999,
            target_handle_id: 9998,
            master_handle_ids: vec![],
            config: RunConfig {
                output_plugin_name: "Output.esp".into(),
                ..Default::default()
            },
        })
        .unwrap();

        let report = owned.with(|run| -> Result<PhaseReport, RunError> {
            let cancel = std::sync::Arc::new(AtomicBool::new(false));
            let params = serde_json::json!({
                "sound_paths": [
                    { "source_path": "fx/present.wav", "resolved_path": a_src.to_string_lossy() },
                    { "source_path": "fx/missing.wav", "resolved_path": "" },
                    { "source_path": "Music/MUS_Combat_Low_02.wav", "resolved_path": "" },
                    { "source_path": "fx/boom.wav", "resolved_path": c_src.to_string_lossy() },
                    { "source_path": "music/76/explore/music.wav", "resolved_path": music_src.to_string_lossy() },
                    { "source_path": "Sound/fo76/fx/explode.wav", "resolved_path": d_src.to_string_lossy() },
                    { "source_path": "fx/exists.wav", "resolved_path": e_src.to_string_lossy() },
                    { "source_path": "fx/radio.wav", "resolved_path": f_src.to_string_lossy() },
                ]
            });
            let mut ctx = PhaseCtx {
                run,
                mod_path: &mod_dir,
                source_extracted_dir: &src_root,
                target_extracted_dir: Some(&target_extracted),
                target_data_dir: None,
                params: &params,
                cancel: &cancel,
            };
            CopySoundsPhase
                .run(&mut ctx)
                .map_err(|e| RunError::InvalidConfig(e.to_string()))
        })
        .unwrap();

        assert_eq!(
            report.assets_written, 4,
            "boom + music + explode + radio copied"
        );
        assert_eq!(report.records_dropped, 2, "present + base-game .xwm music skipped");
        assert_eq!(report.warnings, 1, "missing warned");
        assert_eq!(report.items_failed, 0, "missing source audio is not a failure");
        assert_eq!(source_vfs::read_to_string(mod_dir.join(MISSING_AUDIO_RECEIPT)).unwrap(), "fx/missing.wav\n");

        let boom_out = mod_dir.join("data/Sound/fx/boom.wav");
        assert!(boom_out.exists());
        assert_eq!(source_vfs::read(&boom_out).unwrap(), b"BOOM");
        let music_out = mod_dir.join("data/Music/76/explore/music.wav");
        assert!(music_out.exists());
        assert_eq!(source_vfs::read(&music_out).unwrap(), b"MUSIC");
        let explode_out = mod_dir.join("data/Sound/fx/explode.wav");
        assert!(explode_out.exists());
        assert_eq!(source_vfs::read(&explode_out).unwrap(), b"DDDD");
        assert_eq!(source_vfs::read(&e_out).unwrap(), b"OLD");
        let radio_out = mod_dir.join("data/Sound/fx/radio.xwm");
        assert!(radio_out.exists());
        assert_eq!(source_vfs::read(&radio_out).unwrap(), b"XWM");
        assert!(!mod_dir.join("data/Sound/fx/radio.wav").exists());

        drop(owned);
    }

    fn run_copy_sounds(
        mod_dir: &Path,
        sink: Option<Arc<crate::sinks::SinkSet>>,
        params: serde_json::Value,
    ) -> PhaseReport {
        use crate::run::{RunConfig, RunError, RunParams, create_run};
        use crate::game::Game;
        let owned = create_run(RunParams {
            source: Game::Fo76,
            target: Game::Fo4,
            source_handle_id: 9999,
            target_handle_id: 9998,
            master_handle_ids: vec![],
            config: RunConfig {
                output_plugin_name: "Output.esp".into(),
                conversion_workers: Some(4),
                ..Default::default()
            },
        })
        .unwrap();
        let report = owned.with(|run| -> Result<PhaseReport, RunError> {
            run.output_sink = sink;
            let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let mut ctx = PhaseCtx {
                run,
                mod_path: mod_dir,
                source_extracted_dir: mod_dir,
                target_extracted_dir: None,
                target_data_dir: None,
                params: &params,
                cancel: &cancel,
            };
            CopySoundsPhase.run(&mut ctx).map_err(|e| RunError::InvalidConfig(e.to_string()))
        })
        .unwrap();
        drop(owned);
        report
    }

    #[test]
    fn entries_naming_one_output_write_the_first_in_plan_order_and_store_receipts() {
        let temp = tempfile::tempdir().unwrap();
        let src = temp.path().join("src");
        std::fs::create_dir_all(src.join("folder/sub")).unwrap();
        for (name, bytes) in [("plain.wav", "PLAIN"), ("prefixed.wav", "PREFIXED"), ("folder/b.xwm", "B"), ("folder/sub/a.xwm", "A")] {
            std::fs::write(src.join(name), bytes).unwrap();
        }
        let mod_dir = temp.path().join("mod");
        let entry = |source: &str, file: &str| serde_json::json!({"source_path": source, "resolved_path": src.join(file).to_string_lossy()});
        for _ in 0..8 {
            let _ = std::fs::remove_dir_all(&mod_dir);
            let report = run_copy_sounds(
                &mod_dir,
                None,
                serde_json::json!({"sound_paths": [
                    entry("Sound/fo76/fx/boom.wav", "prefixed.wav"),
                    entry("fx/boom.wav", "plain.wav"),
                    entry("fx/folder/", "folder"),
                ]}),
            );
            assert_eq!(report.assets_written, 2, "the duplicate is a silent skip");
            assert_eq!(source_vfs::read(mod_dir.join("data/Sound/fx/boom.wav")).unwrap(), b"PREFIXED");
            assert_eq!(source_vfs::read(mod_dir.join("data/Sound/fx/folder/sub/a.xwm")).unwrap(), b"A");
            let stored = regen_core::sink::load_receipts(&mod_dir).unwrap();
            let paths: Vec<&str> = stored.iter().map(|r| r.path.as_str()).collect();
            assert_eq!(paths, ["Sound/fx/boom.wav", "Sound/fx/folder/b.xwm", "Sound/fx/folder/sub/a.xwm"]);
            assert_eq!(stored[0].blake3, *blake3::hash(b"PREFIXED").as_bytes());
            assert!(stored.iter().all(|r| r.by.kind == JobKind::Sound));
        }
    }

    #[test]
    fn stream_mode_archives_sounds_without_a_loose_copy() {
        use bsarchive_native::extract_one_impl;
        let temp = tempfile::tempdir().unwrap();
        let mod_dir = temp.path().join("mod");
        let main = mod_dir.join("X - Main.ba2");
        let source = temp.path().join("boom.xwm");
        std::fs::write(&source, b"XWM").unwrap();
        std::fs::create_dir_all(mod_dir.join("data/Sound/fx")).unwrap();
        std::fs::write(mod_dir.join("data/Sound/fx/old.xwm"), b"OLD").unwrap();
        let sink = Arc::new(crate::sinks::SinkSet {
            ba2: Some(
                crate::sinks::Ba2ShardWriter::new_in_place(
                    main.clone(),
                    mod_dir.join("X - Textures.ba2"),
                    8,
                    vec!["sound/".into()],
                    vec![],
                    false,
                )
                .unwrap(),
            ),
            loose: crate::sinks::LooseSink { enabled: true, mod_root: mod_dir.clone() },
            terrain: crate::sinks::TerrainSidecarSink::default(),
        });
        let report = run_copy_sounds(
            &mod_dir,
            Some(Arc::clone(&sink)),
            serde_json::json!({"sound_paths": [
                {"source_path": "fx/boom.xwm", "resolved_path": source.to_string_lossy()},
                {"source_path": "fx/old.xwm", "resolved_path": source.to_string_lossy()},
            ]}),
        );
        assert_eq!(report.assets_written, 1);
        assert!(!mod_dir.join("data/Sound/fx/boom.xwm").exists());
        assert!(!mod_dir.join("data/Sound/fx/old.xwm").exists(), "the adopted output moved into the archive");
        sink.ba2.as_ref().unwrap().seal_streamed().unwrap();
        assert_eq!(extract_one_impl(&main, "Sound/fx/boom.xwm").unwrap(), b"XWM");
        assert_eq!(extract_one_impl(&main, "Sound/fx/old.xwm").unwrap(), b"OLD");
    }
}
