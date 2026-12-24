//! Write LODL (`--write-lodl`, off by default): the F4FS `.lodl` landscape file of a FO76 -> FO4 conversion's
//! worldspace, written loose to `FO4CSLOD/<ws>/<ws>.lodl` (F4FS reads it from the game folder, never from a BA2).

use std::path::{Path, PathBuf};

use lodl_native::fo76::{Fo76Inputs, Fo76Source};
use lodl_native::write::{LodlOptions, write};

use crate::api::LogLevel;
use crate::model::models::TerrainOptions;
use crate::pipeline::terrain::fo76_btd_work_items;
use crate::unified::error::UnifiedResult;
use crate::unified::post::lighting::is_newer;
use crate::unified::post::table::PostEnv;

pub const LODL_DIR: &str = "FO4CSLOD";

pub fn lodl_path(mod_path: &Path, worldspace: &str) -> PathBuf {
    mod_path.join(LODL_DIR).join(worldspace).join(format!("{worldspace}.lodl"))
}

/// FO76 keeps flowmaps under `textures/water/flowmaps/<plugin>/<worldspace>/`, both lower-cased.
pub fn flowmap_dir(extracted: &Path, source_plugin: &str, source_worldspace: &str) -> PathBuf {
    extracted
        .join("textures/water/flowmaps")
        .join(source_plugin.to_ascii_lowercase())
        .join(source_worldspace.to_ascii_lowercase())
}

/// A failed write is a warning: the regen's products stand, and F4FS falls back to its other terrain and water sources.
pub fn write_lodl(env: &PostEnv) -> UnifiedResult<()> {
    let (ctx, request, runner) = (env.ctx, env.request, env.runner);
    let warn = |message: String| runner.emit_log(LogLevel::Warn, &format!("Write LODL skipped: {message}"));
    // The request's terrain options leave the .btd to be found; the terrain step resolves it the same way.
    let items = match fo76_btd_work_items(ctx) {
        Ok(items) if !items.is_empty() => items,
        Ok(_) => return Ok(warn("the run has no FO76 .btd".into())),
        Err(error) => return Ok(warn(error.to_string())),
    };
    let Some(source_plugin) = request.source_plugins.first().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned())
    else {
        warn("the run has no source plugin".into());
        return Ok(());
    };
    let plugin = ctx.mod_path.join(&ctx.output_plugin_name);
    let data: Vec<PathBuf> =
        std::iter::once(ctx.mod_path.clone()).chain(ctx.target_data_dir.clone().or_else(|| request.target_data_dir.clone())).collect();
    for item in &items {
        write_one(env, &item.options, &source_plugin, &plugin, &data);
    }
    Ok(())
}

fn write_one(env: &PostEnv, terrain: &TerrainOptions, source_plugin: &str, plugin: &Path, data: &[PathBuf]) {
    let runner = env.runner;
    let warn = |message: String| runner.emit_log(LogLevel::Warn, &format!("Write LODL skipped: {message}"));
    let worldspace = &terrain.worldspace_editor_id;
    let out = lodl_path(&env.ctx.mod_path, worldspace);
    if is_newer(&out, plugin) {
        runner.emit_log(LogLevel::Info, &format!("Write LODL: {} is newer than the plugin; kept", out.display()));
        return;
    }
    let flowmaps = flowmap_dir(Path::new(&terrain.source_extracted_dir), source_plugin, &terrain.source_worldspace_editor_id);

    let started = std::time::Instant::now();
    let result = Fo76Source::open(&Fo76Inputs {
        plugin: &plugin.to_string_lossy(),
        btd: &terrain.btd_path,
        flowmaps: &flowmaps,
        data,
        worldspace,
    })
    .and_then(|source| {
        let options = LodlOptions { height_quantum: source.quantum(), block_edge: 128, ..LodlOptions::default() };
        let report = write(&source, &options, &out)?;
        Ok((source.notes.clone(), report))
    });
    match result {
        Ok((source_notes, report)) => {
            for note in source_notes.iter().chain(&report.notes) {
                runner.emit_log(LogLevel::Info, &format!("Write LODL: {note}"));
            }
            runner.emit_log(
                LogLevel::Info,
                &format!("Write LODL: {} (version {}) in {:.0} s", out.display(), report.version, started.elapsed().as_secs_f64()),
            );
        }
        Err(error) => warn(error),
    }
}
