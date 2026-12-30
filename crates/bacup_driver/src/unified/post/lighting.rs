//! Bake Lighting: F4FS TransportBake sectors for the interior cells (and the chosen worldspaces' exterior blocks) of
//! a converted plugin, into the mod's loose `F4SE/Plugins/F4FS/TransportBake/` (deployed with the F4SE tree, never
//! packed). Runs as its own BACUP action (`RunMode::BakeLighting`, resumable) or, with `--bake-lighting`, after a regen.

use std::path::{Path, PathBuf};

use transport_bake::bake;

use crate::api::{LogLevel, PhaseProgress, PhaseStatus};
use crate::unified::error::{UnifiedError, UnifiedResult};
use crate::unified::events::Runner;
use crate::unified::post::table::PostEnv;
use crate::unified::post::world::WORLD_BAKE_DIR;

/// Where F4FS loads shipped bakes from.
pub const BAKE_DIR: &str = "F4SE/Plugins/F4FS/TransportBake";
/// Beside the plugin, outside every deployed tree; its age against the plugin's decides resume or rebake.
pub const SUMMARY_NAME: &str = "transport_bake_summary.json";

pub struct BakeTarget<'a> {
    pub mod_path: &'a Path,
    pub plugin_name: &'a str,
    pub target_data_dir: &'a Path,
    /// Folders holding the plugin's converted masters (FNV.esm for FO3, a user mod's base), after the game's Data.
    pub master_dirs: Vec<PathBuf>,
    /// Exterior worldspaces to bake, by EditorID; interiors are always baked.
    pub exteriors: &'a [String],
}

/// A fresh bake clears the old one first; otherwise targets whose sector files exist are skipped (resume).
pub fn bake_mod(target: &BakeTarget, runner: &Runner, fresh: bool) -> UnifiedResult<serde_json::Value> {
    fn native(error: impl std::fmt::Display) -> UnifiedError {
        UnifiedError::Native(format!("Bake Lighting: {error:#}"))
    }
    let plugin = target.mod_path.join(target.plugin_name);
    let out = target.mod_path.join(BAKE_DIR);
    let summary = target.mod_path.join(SUMMARY_NAME);
    // A new plugin outdates every sector: F4FS loads whatever files it finds, and cells may have moved or gone.
    if fresh || !is_newer(&summary, &plugin) {
        if out.exists() {
            crate::util::named_fs::remove_dir_all(&out)?;
        }
        runner.emit_log(LogLevel::Info, "Bake Lighting: starting a fresh bake");
    } else {
        runner.emit_log(LogLevel::Info, "Bake Lighting: resuming; cells already baked are kept");
    }
    let worlds = bake::plugin_worldspaces(&plugin).map_err(native)?;
    let mut exteriors = Vec::new();
    for wanted in target.exteriors {
        match worlds.iter().find(|w| w.editor_id.eq_ignore_ascii_case(wanted)) {
            Some(world) => exteriors.push((world.plugin.clone(), world.object_id)),
            None => runner.emit_log(LogLevel::Warn, &format!("Bake Lighting: {} defines no worldspace {wanted}", target.plugin_name)),
        }
    }
    let mut masters_dirs = vec![target.target_data_dir.to_path_buf()];
    masters_dirs.extend(target.master_dirs.iter().cloned());
    masters_dirs.dedup();
    let mut archive_dirs = masters_dirs.clone();
    archive_dirs.push(target.mod_path.to_path_buf());
    let options = bake::AllOptions {
        settings: bake::Settings {
            loose: bake::default_loose(&plugin, target.target_data_dir, Vec::new()),
            plugin,
            masters_dirs,
            archive_dirs,
            tan_h: bake::tan_h_for_coverage(bake::IN_GAME_COVERAGE),
            near: bake::DEFAULT_NEAR,
            render_fallback: true,
            precombined_physics: true,
            batch: 8,
        },
        out,
        summary,
        interiors: true,
        exteriors,
        bounds: None,
        limit: None,
        stride: 1,
    };
    let mut phase = PhaseProgress {
        phase: 0,
        phase_name: regen_core::StageId::BakeLighting.label().into(),
        status: PhaseStatus::Running,
        ..PhaseProgress::default()
    };
    let mut progress = |done: usize, total: usize, current: &str| -> bool {
        phase.total_items = total as u64;
        phase.completed_items = done as u64;
        phase.current_item = current.to_owned();
        runner.emit_item_progress(&phase);
        if done % 50 == 0 || done == total {
            runner.emit_log(LogLevel::Info, &format!("Bake Lighting: {done}/{total} {current}"));
        }
        !runner.is_cancelled()
    };
    runner.emit_log(LogLevel::Info, "Bake Lighting: loading the plugin and archives");
    let summary = bake::run_all(&options, &mut progress).map_err(native)?;
    runner.emit_log(
        LogLevel::Info,
        &format!(
            "Bake Lighting: {} baked, {} kept from an earlier run, {} without geometry, {} failed (summary {})",
            summary["baked"],
            summary["skipped_existing"],
            summary["no_geometry"],
            summary["failed"],
            options.summary.display()
        ),
    );
    Ok(summary)
}

pub(crate) fn is_newer(path: &Path, than: &Path) -> bool {
    let modified = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    matches!((modified(path), modified(than)), (Some(a), Some(b)) if a > b)
}

/// Removes `plugin_name`'s deployed lighting and world bake files that the mod no longer ships; other plugins' files
/// are left alone. A deploy runs it before copying the F4SE tree, so the deployed bakes are always the mod's own.
pub fn prune_deployed_bake(mod_path: &Path, deploy_data_dir: &Path, plugin_name: &str) -> std::io::Result<()> {
    for dir in [BAKE_DIR, WORLD_BAKE_DIR] {
        let shipped = file_names(&mod_path.join(dir)).iter().map(|n| n.to_ascii_lowercase()).collect();
        remove_deployed_except(deploy_data_dir, dir, plugin_name, &shipped)?;
    }
    Ok(())
}

pub(crate) fn remove_deployed_except(
    deploy_data_dir: &Path,
    dir: &str,
    plugin_name: &str,
    shipped: &std::collections::HashSet<String>,
) -> std::io::Result<()> {
    let destination = deploy_data_dir.join(dir);
    let plugin = plugin_name.to_ascii_lowercase();
    let ours = |name: &str| {
        ["int-", "ext-"].iter().any(|kind| {
            name.strip_prefix(kind).and_then(|rest| rest.strip_prefix(plugin.as_str())).is_some_and(|rest| rest.starts_with('-'))
        })
    };
    for name in file_names(&destination) {
        let lower = name.to_ascii_lowercase();
        if ours(&lower) && !shipped.contains(&lower) {
            crate::util::named_fs::remove_file(destination.join(name))?;
        }
    }
    Ok(())
}

/// A regen that rewrote the plugin after the last bake leaves that bake describing the old plugin. When so, removes
/// `plugin_name`'s sector files a deploy just copied and returns true; the caller warns.
pub fn drop_stale_deployed_bake(mod_path: &Path, deploy_data_dir: &Path, plugin_name: &str) -> std::io::Result<bool> {
    let shipped = mod_path.join(BAKE_DIR);
    if file_names(&shipped).is_empty() || is_newer(&mod_path.join(SUMMARY_NAME), &mod_path.join(plugin_name)) {
        return Ok(false);
    }
    remove_deployed_except(deploy_data_dir, BAKE_DIR, plugin_name, &Default::default())?;
    Ok(true)
}

/// The deployed copy of `plugin_name`'s bake in `dir` (`BAKE_DIR` or `WORLD_BAKE_DIR`) becomes the mod's: stale files
/// pruned, the mod's copied over.
pub fn sync_deployed_bake(mod_path: &Path, deploy_data_dir: &Path, plugin_name: &str, dir: &str) -> std::io::Result<usize> {
    prune_deployed_bake(mod_path, deploy_data_dir, plugin_name)?;
    let (source, destination) = (mod_path.join(dir), deploy_data_dir.join(dir));
    let files = file_names(&source);
    if !files.is_empty() {
        crate::util::named_fs::create_dir_all(&destination)?;
    }
    for name in &files {
        crate::util::named_fs::copy(source.join(name), destination.join(name))?;
    }
    Ok(files.len())
}

pub(crate) fn file_names(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| e.file_name().to_str().map(str::to_owned)).collect()
}

/// `--bake-lighting`: a fresh interior bake after the regen. A failed bake is a warning; the regen's products stand without it.
pub fn bake_lighting(env: &PostEnv) -> UnifiedResult<()> {
    let (ctx, request, runner) = (env.ctx, env.request, env.runner);
    let Some(target_data) = ctx.target_data_dir.clone().or_else(|| request.target_data_dir.clone()) else {
        runner.emit_log(LogLevel::Warn, "Bake Lighting skipped: Fallout 4's data directory is not set");
        return Ok(());
    };
    let master_dirs = request
        .target_master_paths
        .iter()
        .filter_map(|path| if path.is_dir() { Some(path.clone()) } else { path.parent().map(PathBuf::from) })
        .collect();
    let target = BakeTarget {
        mod_path: &ctx.mod_path,
        plugin_name: &ctx.output_plugin_name,
        target_data_dir: &target_data,
        master_dirs,
        exteriors: &[],
    };
    if let Err(error) = bake_mod(&target, runner, true) {
        runner.emit_log(LogLevel::Warn, &format!("Bake Lighting failed: {}", error.message()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deployed_sync_replaces_only_this_plugins_sectors() {
        let dir = tempfile::tempdir().unwrap();
        let (mod_path, data) = (dir.path().join("mod"), dir.path().join("Data"));
        let (shipped, deployed) = (mod_path.join(BAKE_DIR), data.join(BAKE_DIR));
        std::fs::create_dir_all(&shipped).unwrap();
        std::fs::create_dir_all(&deployed).unwrap();
        std::fs::write(shipped.join("int-fnv.esm-000001@sector_+0000_+0000.tbk"), b"new").unwrap();
        for stale in ["int-fnv.esm-000002@sector_+0000_+0000.tbk", "INT-FNV.ESM-000003@sector_+0000_+0000.tbk"] {
            std::fs::write(deployed.join(stale), b"old").unwrap();
        }
        let other = deployed.join("int-fnv.esm2-000002@sector_+0000_+0000.tbk");
        std::fs::write(&other, b"other").unwrap();
        assert_eq!(sync_deployed_bake(&mod_path, &data, "FNV.esm", BAKE_DIR).unwrap(), 1);
        let mut left: Vec<String> =
            std::fs::read_dir(&deployed).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, ["int-fnv.esm-000001@sector_+0000_+0000.tbk", "int-fnv.esm2-000002@sector_+0000_+0000.tbk"]);
    }

    #[test]
    fn deploy_drops_a_bake_older_than_its_plugin() {
        let dir = tempfile::tempdir().unwrap();
        let (mod_path, data) = (dir.path().join("mod"), dir.path().join("Data"));
        std::fs::create_dir_all(mod_path.join(BAKE_DIR)).unwrap();
        std::fs::write(mod_path.join(BAKE_DIR).join("int-fnv.esm-000001@sector_+0000_+0000.tbk"), b"bake").unwrap();
        let other = data.join(BAKE_DIR).join("int-fnv.esm2-000002@sector_+0000_+0000.tbk");
        let deployed = || {
            std::fs::create_dir_all(data.join(BAKE_DIR)).unwrap();
            std::fs::write(&other, b"other").unwrap();
            sync_deployed_bake(&mod_path, &data, "FNV.esm", BAKE_DIR).unwrap();
            drop_stale_deployed_bake(&mod_path, &data, "FNV.esm").unwrap()
        };
        let ours = data.join(BAKE_DIR).join("int-fnv.esm-000001@sector_+0000_+0000.tbk");
        let touch = |path: &Path, secs: u64| {
            std::fs::write(path, b"x").unwrap();
            let time = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(secs);
            std::fs::File::options().write(true).open(path).unwrap().set_modified(time).unwrap();
        };
        touch(&mod_path.join("FNV.esm"), 1_000);
        assert!(deployed(), "no summary: stale");
        assert!(!ours.exists() && other.exists());
        touch(&mod_path.join(SUMMARY_NAME), 2_000);
        assert!(!deployed(), "summary newer than the plugin: fresh");
        assert!(ours.exists());
        touch(&mod_path.join("FNV.esm"), 3_000);
        assert!(deployed(), "plugin rewritten after the bake: stale");
        assert!(!ours.exists() && other.exists());
    }
}
