use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use ck_native::automation::{AnimDataOptions, CkJob, ProcessRunner, generate_anim_data};
use conversion_native::api::anim_text::{GenerateAnimTextDataParams, generate_anim_text_data};
use conversion_native::hkx_post::declare::TreeSnapshot;
use regen_core::{JobKey, JobKind, JobRef};

use crate::api::{LogLevel, PhaseProgress, PhaseStatus};
use crate::system::target_masters::{MasterSearch, resolve_target_master_paths};
use crate::unified::context::UnifiedCtx;
use crate::unified::error::{UnifiedError, UnifiedResult};
use crate::unified::events::Runner;

const PROGRESS_HEARTBEAT: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(100);
const LABEL: &str = "Generate AnimTextData";

fn fail<T>(message: impl Into<String>) -> UnifiedResult<T> {
    Err(UnifiedError::Invalid(message.into()))
}

fn native_error(error: impl std::fmt::Display) -> UnifiedError {
    UnifiedError::Native(error.to_string())
}

fn emit_progress(runner: &Runner, label: &str, message: &str) {
    runner.emit_log(LogLevel::Info, &format!("animtext: {message}"));
    runner.emit_item_progress(&PhaseProgress {
        phase: 0,
        phase_name: label.to_string(),
        status: PhaseStatus::Running,
        current_item: message.to_string(),
        ..Default::default()
    });
}

/// Matches `<Meshes>/<AnimTextData>` under `<mod>/data` in any case.
pub fn remove_existing_anim_text_data(mod_dir: &Path) -> UnifiedResult<usize> {
    let Ok(entries) = fs::read_dir(mod_dir.join("data")) else { return Ok(0) };
    let is_dir_named = |path: &Path, name: &str| {
        source_vfs::is_dir(&path) && path.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase() == name)
    };
    let mut removed = 0;
    for meshes in entries.flatten().map(|e| e.path()).filter(|p| is_dir_named(p, "meshes")) {
        for candidate in crate::util::named_fs::read_dir(&meshes)?.flatten().map(|e| e.path()).filter(|p| is_dir_named(p, "animtextdata")) {
            crate::util::named_fs::remove_dir_all(candidate)?;
            removed += 1;
        }
    }
    Ok(removed)
}

fn log_stale_removal(runner: &Runner, removed: usize) {
    if removed > 0 {
        runner.emit_log(LogLevel::Info, &format!("animtext: removed {removed} stale AnimTextData tree(s)"));
    }
}

/// CK when installed (unless `force_native` or an FO76 source), otherwise the CK-free native generator.
pub fn run_anim_text_data_generation(
    ctx: &UnifiedCtx,
    runner: &Runner,
    force_native: bool,
    archive: Option<Arc<dyn regen_core::ArchiveSink>>,
) -> UnifiedResult<()> {
    let conversion = &ctx.conversion;
    let force_native = force_native || conversion.source_game == "fo76";
    if conversion.target_game != "fo4" {
        return fail(format!(
            "AnimTextData generation is only supported for FO4 targets; got '{}'",
            conversion.target_game
        ));
    }
    let plugin_name = conversion.output_plugin_name.as_str();
    if plugin_name.is_empty() {
        return fail("AnimTextData generation requires output_plugin_name");
    }
    let plugin_path = ctx.mod_path.join(plugin_name);
    if !source_vfs::is_file(&plugin_path) {
        return fail(format!("{} not found. Build the mod first.", plugin_path.display()));
    }
    declared(ctx, LABEL, archive, || {
        log_stale_removal(runner, remove_existing_anim_text_data(&ctx.mod_path)?);

        let game_data_dir = conversion.target_data_dir.as_deref().filter(|d| !d.as_os_str().is_empty());
        let ck_exe =
            game_data_dir.and_then(Path::parent).map(|dir| dir.join("CreationKit.exe")).filter(|exe| source_vfs::is_file(&exe));
        match (game_data_dir, ck_exe) {
            (Some(data_dir), Some(_)) if !force_native => run_via_ck(ctx, runner, plugin_name, data_dir),
            (_, ck_exe) => {
                if force_native && ck_exe.is_some() {
                    runner.emit_log(
                        LogLevel::Info,
                        "animtext: CreationKit.exe present but native generation required; using the CK-free native generator",
                    );
                }
                run_native(ctx, runner, &plugin_path)
            }
        }
    })
}

/// AnimTextData replaces its tree and rewrites the clip graphs it aligns in place; the net effect under `Meshes/`
/// goes to the receipt store as declared rewrites (precombined meshes are never touched). With the run's `archive`
/// the new files also go to the spill, so the pack step does not read them back.
fn declared<T>(
    ctx: &UnifiedCtx,
    stage: &str,
    archive: Option<Arc<dyn regen_core::ArchiveSink>>,
    body: impl FnOnce() -> UnifiedResult<T>,
) -> UnifiedResult<T> {
    let data_root = ctx.mod_path.join("data");
    let before = TreeSnapshot::take(&data_root, &["Meshes"], &["meshes/precombined"]);
    let result = body()?;
    let sink = regen_core::Sink::new(data_root, archive);
    let by = JobRef { kind: JobKind::Stage, key: JobKey::new(JobKind::Stage, stage.as_bytes(), &[]) };
    let declared = before.declare(&sink, by).map_err(native_error)?;
    regen_core::sink::remove_stored_receipts(&ctx.mod_path, &declared.removed)
        .and_then(|()| regen_core::sink::store_receipts(&ctx.mod_path, &sink.receipts()))
        .map_err(native_error)?;
    Ok(result)
}

fn run_via_ck(ctx: &UnifiedCtx, runner: &Runner, plugin_name: &str, game_data_dir: &Path) -> UnifiedResult<()> {
    runner.emit_log(
        LogLevel::Info,
        &format!("animtext: staging {plugin_name} in {} and running CK -GenerateAnimInfo", game_data_dir.display()),
    );
    let plugin = Path::new(plugin_name);
    let stem = plugin.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = plugin.extension().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let game_dir = game_data_dir.parent().unwrap_or(game_data_dir);
    let job = CkJob {
        mod_name: &stem,
        game: &ctx.conversion.target_game,
        game_dir,
        game_data_dir,
        mod_dir: &ctx.mod_path,
        plugin_ext: &ext,
    };
    let options = AnimDataOptions { plugin_name: Some(plugin_name), deploy_loose_data: true, loose_data_roots: Some(&["Meshes"]) };
    let result = generate_anim_data(&job, &options, &mut ProcessRunner, &mut |message| {
        emit_progress(runner, LABEL, message);
    })
    .map_err(native_error)?;
    if result.is_none() {
        runner.emit_log(LogLevel::Warn, "animtext: CK did not generate AnimTextData");
    }
    Ok(())
}
fn run_native(ctx: &UnifiedCtx, runner: &Runner, plugin_path: &Path) -> UnifiedResult<()> {
    let conversion = &ctx.conversion;
    let mod_dir = plugin_path.parent().unwrap_or(&ctx.mod_path);
    let mut meshes_root = mod_dir.join("data").join("Meshes");
    if !source_vfs::is_dir(&meshes_root) {
        let alt = mod_dir.join("data").join("meshes");
        if source_vfs::is_dir(&alt) {
            meshes_root = alt;
        }
    }
    if !source_vfs::is_dir(&meshes_root) {
        runner.emit_log(
            LogLevel::Warn,
            &format!("animtext: no loose Meshes at {}; skipping CK-free generation", meshes_root.display()),
        );
        return Ok(());
    }

    let mut base_meshes_root = None;
    match &conversion.target_extracted_dir {
        Some(dir) => {
            let candidate = dir.join("Meshes");
            if source_vfs::is_dir(&candidate) {
                base_meshes_root = Some(candidate);
            } else {
                runner.emit_log(
                    LogLevel::Warn,
                    &format!(
                        "animtext: base meshes {} missing; weapon/character subgraphs will be skipped (3rd-person/NPC anims may not cache)",
                        candidate.display()
                    ),
                );
            }
        }
        None => runner.emit_log(
            LogLevel::Warn,
            "animtext: no target_extracted_dir; weapon/character subgraphs will be skipped (3rd-person/NPC anims may not cache)",
        ),
    }

    let base_race_path = ctx.anim_text_data_base_race_path.clone().or_else(|| {
        let search = MasterSearch {
            target_data_dir: conversion.target_data_dir.as_deref(),
            target_extracted_dir: conversion.target_extracted_dir.as_deref(),
            ..Default::default()
        };
        resolve_target_master_paths(&conversion.target_game, &search)
            .into_iter()
            .find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase() == "fallout4.esm"))
    });
    let base_race_paths: Vec<String> = base_race_path.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    runner.emit_log(
        LogLevel::Info,
        &format!(
            "animtext: CK-free generation from {} RACE subgraphs",
            plugin_path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()
        ),
    );

    let params = GenerateAnimTextDataParams {
        target_plugin_path: plugin_path.to_string_lossy().into_owned(),
        game: conversion.target_game.clone(),
        base_race_plugin_paths: base_race_paths,
        src_meshes_root: meshes_root.clone(),
        out_meshes_root: meshes_root,
        base_meshes_root,
        mod_prefix: None,
        workers: conversion.conversion_workers,
    };

    let count = generate_with_progress(runner, &params)?;
    runner.emit_log(LogLevel::Info, &format!("animtext: wrote {count} AnimTextData bucket file(s)"));
    if drop_offsets_aggregate_shadowing_masters(&params.out_meshes_root, &ctx.target_master_plugin_paths) {
        runner.emit_log(LogLevel::Info, "animtext: dropped the offsets aggregate; a converted master's archive already ships one");
    }
    Ok(())
}

const OFFSETS_AGGREGATE: &str = "meshes/animtextdata/animationoffsets/persistantsubgraphinfoandoffsetdata.txt";
/// The generator's ownership manifest: only an archive this toolkit wrote has it.
const AUTHORITATIVE_MARKER: &str = "meshes/animtextdata/.modkit-authoritative-files.json";

/// The offsets aggregate is dead data at runtime: no code in the OG 1.10.163 or AE 1.11.240 executable reads
/// `GetPersistantSubgraphInfoAndOffsetDataFilename`, and the engine opens each subgraph's own
/// `AnimationOffsets/<id>.txt` directly (`QueueSubgraphAndOffsetData`). Those per-id files are distinct paths, so
/// user mods merge in any load order; the aggregate is one shared path, so a user mod that shipped one would shadow
/// the converted master's.
fn drop_offsets_aggregate_shadowing_masters(out_meshes_root: &Path, masters: &[std::path::PathBuf]) -> bool {
    let aggregate = out_meshes_root.join("AnimTextData").join("AnimationOffsets").join("PersistantSubgraphInfoAndOffsetData.txt");
    let toolkit_archive = |master: &std::path::PathBuf| {
        let stem = master.file_stem().unwrap_or_default().to_string_lossy();
        let archive = master.with_file_name(format!("{stem} - Main.ba2"));
        source_vfs::is_file(&archive) && bsarchive_native::archive_api::extract_one_impl(&archive, AUTHORITATIVE_MARKER).is_ok()
    };
    if !masters.iter().any(toolkit_archive) {
        return false;
    }
    // The ownership manifest is how a master's archive is recognised; a user mod's own archive must not carry one.
    let _ = fs::remove_file(out_meshes_root.join("AnimTextData").join(".modkit-authoritative-files.json"));
    fs::remove_file(aggregate).is_ok()
}

fn generate_with_progress(runner: &Runner, params: &GenerateAnimTextDataParams) -> UnifiedResult<u32> {
    let (sender, receiver) = channel::<String>();
    let started = Instant::now();
    let mut last_update = started;
    std::thread::scope(|scope| {
        let worker = scope.spawn(move || {
            generate_anim_text_data(params, move |message| {
                let _ = sender.send(message.to_string());
            })
        });
        loop {
            let due_in = PROGRESS_HEARTBEAT.saturating_sub(last_update.elapsed());
            match receiver.recv_timeout(POLL.min(due_in)) {
                Ok(message) => {
                    emit_progress(runner, LABEL, &message);
                    last_update = Instant::now();
                }
                Err(RecvTimeoutError::Timeout) if last_update.elapsed() >= PROGRESS_HEARTBEAT => {
                    let elapsed = started.elapsed().as_secs_f64();
                    emit_progress(
                        runner,
                        LABEL,
                        &format!("still working: native AnimTextData generation is active ({elapsed:.0}s elapsed)"),
                    );
                    last_update = Instant::now();
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        worker.join().map_err(|_| native_error("AnimTextData worker panicked"))?.map_err(native_error)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_user_mod_ships_no_offsets_aggregate_over_its_converted_masters() {
        let tmp = tempfile::tempdir().unwrap();
        let meshes = tmp.path().join("mod/data/Meshes");
        let aggregate = meshes.join("AnimTextData/AnimationOffsets/PersistantSubgraphInfoAndOffsetData.txt");
        let id_file = aggregate.with_file_name("30.txt");
        fs::create_dir_all(aggregate.parent().unwrap()).unwrap();
        fs::write(&aggregate, "30.txt
").unwrap();
        fs::write(&id_file, "offsets").unwrap();
        let manifest = aggregate.parent().unwrap().parent().unwrap().join(".modkit-authoritative-files.json");
        fs::write(&manifest, "{}").unwrap();
        let base = tmp.path().join("base");
        let loose = base.join("data");
        for (path, body) in [(OFFSETS_AGGREGATE, "5.txt
"), (AUTHORITATIVE_MARKER, "{}")] {
            fs::create_dir_all(loose.join(path).parent().unwrap()).unwrap();
            fs::write(loose.join(path), body).unwrap();
        }
        bsarchive_native::archive_api::pack_archive_impl(&loose, &base.join("FNV - Main.ba2"), "fo4", false, 1, false, None, None, vec![], vec![]).unwrap();
        let vanilla_only = [tmp.path().join("Fallout4.esm")];
        assert!(!drop_offsets_aggregate_shadowing_masters(&meshes, &vanilla_only));
        assert!(aggregate.is_file() && manifest.is_file());
        assert!(drop_offsets_aggregate_shadowing_masters(&meshes, &[tmp.path().join("Fallout4.esm"), base.join("FNV.esm")]));
        assert!(!aggregate.exists() && !manifest.exists() && id_file.is_file());
    }
    use crate::model::models::ConversionContext;
    use conversion_native::api::sinks::{SinkConfig, create_sink, drop_sink, sink_spill_archive, sink_stale_files};

    #[test]
    fn declared_files_go_to_the_runs_archive() {
        let tmp = tempfile::tempdir().unwrap();
        let mod_path = tmp.path().to_path_buf();
        let ctx = UnifiedCtx::new(ConversionContext { mod_path: mod_path.clone(), ..Default::default() }, std::path::PathBuf::new());
        let sink = create_sink(SinkConfig {
            mod_root: mod_path.clone(),
            emit_loose: true,
            enable_ba2: true,
            spill_dir: Some(mod_path.join("_sink_spills")),
            stream_archives: None,
            lz4_frames: false,
            asset_cache: regen_core::CacheMode::Off,
        })
        .unwrap();
        let relative = "Meshes/AnimTextData/AnimationFileData/a.txt";
        let file = mod_path.join("data").join(relative);
        declared(&ctx, "stage", sink_spill_archive(sink).unwrap(), || {
            fs::create_dir_all(file.parent().unwrap())?;
            Ok(fs::write(&file, b"clip data")?)
        })
        .unwrap();
        let stale = sink_stale_files(sink, &[(file.to_string_lossy().into_owned(), relative.to_owned())], None).unwrap();
        drop_sink(sink).unwrap();
        assert!(stale.is_empty(), "the pack step would read the file back: {stale:?}");
    }
}
