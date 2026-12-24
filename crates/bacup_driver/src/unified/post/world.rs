//! Bake World: F4FS world bakes (skyvis, fog, solid, porous, refs) for every exterior worldspace of a converted
//! plugin, into the mod's loose `F4SE/Plugins/F4FS/WorldBake/` (deployed with the F4SE tree, never packed). Runs as its
//! own BACUP action (`RunMode::BakeWorld`, resumable per worldspace) or, with `--bake-world`, after a regen.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use previs_native::plugin::{Plugin, read_u32};

use transport_bake::{bake, core::bake_space_tag, f4wb, worldbake};

use crate::api::{LogLevel, PhaseProgress, PhaseStatus};
use crate::unified::error::{UnifiedError, UnifiedResult};
use crate::unified::events::Runner;
use crate::unified::post::lighting::{file_names, is_newer, remove_deployed_except};
use crate::unified::post::table::PostEnv;

/// Where F4FS loads shipped world bakes from.
pub const WORLD_BAKE_DIR: &str = "F4SE/Plugins/F4FS/WorldBake";
const PRODUCTS: [&str; 5] = ["skyvis", "fog", "solid", "porous", "refs"];

pub struct WorldBakeTarget<'a> {
    pub mod_path: &'a Path,
    pub plugin_name: &'a str,
    pub target_data_dir: &'a Path,
    /// Folders holding the plugin's converted masters, after the game's Data.
    pub master_dirs: Vec<PathBuf>,
    /// The run's worker setting.
    pub threads: usize,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct WorldBakeSummary {
    pub baked: usize,
    pub kept: usize,
    pub skipped: usize,
    pub failed: usize,
}

pub fn product_paths(out: &Path, tag: &str) -> Vec<PathBuf> {
    PRODUCTS.iter().map(|product| out.join(f4wb::file_name(tag, product))).collect()
}

/// A worldspace is kept when all five products exist and are newer than the plugin.
pub fn is_fresh(out: &Path, tag: &str, plugin: &Path) -> bool {
    product_paths(out, tag).iter().all(|path| is_newer(path, plugin))
}

/// Worldspaces already fresh are skipped (resume). A failed worldspace is a warning; a cancel stops before the next one.
pub fn bake_worlds(target: &WorldBakeTarget, runner: &Runner) -> UnifiedResult<WorldBakeSummary> {
    let plugin = target.mod_path.join(target.plugin_name);
    let out = target.mod_path.join(WORLD_BAKE_DIR);
    let native = |error: &dyn std::fmt::Display| UnifiedError::Native(format!("Bake World: {error:#}"));
    let worlds = bake::plugin_worldspaces(&plugin).map_err(|e| native(&e))?;
    let reachable = {
        let opened = Plugin::open(&plugin).map_err(|e| native(&e))?;
        let mut reachable = HashMap::new();
        for (raw, reason) in reachable_worldspaces(&opened).map_err(|e| native(&e))? {
            reachable.insert(raw & 0x00FF_FFFF, reason);
        }
        reachable
    };
    let mut masters_dirs = vec![target.target_data_dir.to_path_buf()];
    masters_dirs.extend(target.master_dirs.iter().cloned());
    masters_dirs.dedup();
    let mut archive_dirs = masters_dirs.clone();
    archive_dirs.push(target.mod_path.to_path_buf());
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(target.threads.max(1))
        .build()
        .map_err(|error| UnifiedError::Native(format!("Bake World: {error}")))?;
    let mut phase = PhaseProgress {
        phase: 0,
        phase_name: regen_core::StageId::BakeWorld.label().into(),
        status: PhaseStatus::Running,
        total_items: worlds.len() as u64,
        ..PhaseProgress::default()
    };
    let mut summary = WorldBakeSummary::default();
    for (index, world) in worlds.iter().enumerate() {
        if runner.is_cancelled() {
            break;
        }
        let tag = bake_space_tag(false, &world.plugin, world.object_id);
        phase.completed_items = index as u64;
        phase.current_item = world.editor_id.clone();
        runner.emit_item_progress(&phase);
        let Some(why) = reachable.get(&world.object_id) else {
            summary.skipped += 1;
            runner.emit_log(
                LogLevel::Info,
                &format!("Bake World: {} skipped: test space (no map marker, no door path from a mapped space, not the parent of one)", world.editor_id),
            );
            continue;
        };
        if is_fresh(&out, &tag, &plugin) {
            summary.kept += 1;
            runner.emit_log(LogLevel::Info, &format!("Bake World: {} ({tag}) is current; kept", world.editor_id));
            continue;
        }
        runner.emit_log(LogLevel::Info, &format!("Bake World: {}/{} {} ({tag}; {why})", index + 1, worlds.len(), world.editor_id));
        let options = worldbake::WorldOptions {
            plugin: plugin.clone(),
            masters_dirs: masters_dirs.clone(),
            loose: bake::default_loose(&plugin, target.target_data_dir, Vec::new()),
            archive_dirs: archive_dirs.clone(),
            world: (world.plugin.clone(), world.object_id),
            out: out.clone(),
            block_cells: 8,
            bounds: None,
            gpu: true,
            products: worldbake::Products::ALL,
        };
        let (level, line) = tally(&mut summary, &world.editor_id, pool.install(|| worldbake::run(&options)));
        runner.emit_log(level, &line);
    }
    phase.completed_items = (summary.baked + summary.kept + summary.skipped + summary.failed) as u64;
    runner.emit_item_progress(&phase);
    runner.emit_log(
        LogLevel::Info,
        &format!(
            "Bake World: {} baked, {} kept from an earlier run, {} skipped (test spaces or nothing placed), {} failed",
            summary.baked, summary.kept, summary.skipped, summary.failed
        ),
    );
    Ok(summary)
}

/// Counts one worldspace's bake result and returns its log line. A worldspace with nothing placed is a skip.
fn tally<E: std::fmt::Display>(
    summary: &mut WorldBakeSummary,
    editor_id: &str,
    result: Result<serde_json::Value, E>,
) -> (LogLevel, String) {
    match result {
        Ok(report) if report.get("skipped").is_some() => {
            summary.skipped += 1;
            (LogLevel::Info, format!("Bake World: {editor_id} skipped: {}", report["skipped"]))
        }
        Ok(report) => {
            summary.baked += 1;
            (LogLevel::Info, format!("Bake World: {editor_id} baked in {} s", report["seconds"]))
        }
        Err(error) => {
            summary.failed += 1;
            (LogLevel::Warn, format!("Bake World: {editor_id} failed: {error:#}"))
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Space {
    World(u32),
    Interior(u32),
}

/// The worldspaces a player can get to, by raw FormID, each with why. Test and dev spaces fail every test, in any
/// converted game: a real space has a map marker, or a door path from one that has, or is the parent (WNAM) of a real
/// one.
pub fn reachable_worldspaces(plugin: &Plugin) -> previs_native::error::Result<BTreeMap<u32, String>> {
    let mut ref_space = HashMap::new();
    let (mut doors, mut marked) = (Vec::new(), HashSet::new());
    for (&cell, topology) in &plugin.cells {
        let space = topology.world.map_or(Space::Interior(cell), Space::World);
        for r in topology.temporary.iter().chain(&topology.persistent) {
            ref_space.insert(r.form_id, space);
            if &r.signature != b"REFR" {
                continue;
            }
            let subrecords = plugin.subrecords_at(r)?;
            if let Some(target) = subrecords.first(b"XTEL").and_then(|d| read_u32(d, 0)) {
                doors.push((space, target));
            }
            if let (Space::World(world), Some(_)) = (space, subrecords.first(b"XMRK")) {
                marked.insert(world);
            }
        }
    }
    let edges: Vec<(Space, Space)> =
        doors.into_iter().filter_map(|(from, target)| ref_space.get(&target).map(|&to| (from, to))).collect();
    let parents = plugin
        .records_of(b"WRLD")
        .filter_map(|r| Some((r.form_id, plugin.subrecords_at(&r).ok()?.first(b"WNAM").and_then(|d| read_u32(d, 0))?)))
        .collect();
    Ok(reachable(&marked, &edges, &parents))
}

fn reachable(marked: &HashSet<u32>, doors: &[(Space, Space)], parents: &HashMap<u32, u32>) -> BTreeMap<u32, String> {
    let mut links: HashMap<Space, Vec<Space>> = HashMap::new();
    for &(a, b) in doors.iter().filter(|(a, b)| a != b) {
        // Doors come in pairs; either half proves the link.
        links.entry(a).or_default().push(b);
        links.entry(b).or_default().push(a);
    }
    let mut kept: BTreeMap<u32, String> = marked.iter().map(|&w| (w, "map markers".to_owned())).collect();
    let mut seen: HashSet<Space> = marked.iter().map(|&w| Space::World(w)).collect();
    let mut queue: VecDeque<(Space, u32)> = marked.iter().map(|&w| (Space::World(w), w)).collect();
    while let Some((space, origin)) = queue.pop_front() {
        for &next in links.get(&space).into_iter().flatten() {
            if seen.insert(next) {
                if let Space::World(world) = next {
                    kept.insert(world, format!("door path from {origin:08X}"));
                }
                queue.push_back((next, origin));
            }
        }
    }
    let mut children: Vec<u32> = kept.keys().copied().collect();
    while let Some(child) = children.pop() {
        if let Some(&parent) = parents.get(&child)
            && !kept.contains_key(&parent)
        {
            kept.insert(parent, format!("parent of {child:08X}"));
            children.push(parent);
        }
    }
    kept
}

/// A deploy copies the whole WorldBake folder; this removes `plugin_name`'s deployed files whose shipped copy is older
/// than the plugin (a regen rewrote it after the bake). Returns how many shipped files were stale; the caller warns.
pub fn drop_stale_deployed_world_bake(mod_path: &Path, deploy_data_dir: &Path, plugin_name: &str) -> std::io::Result<usize> {
    let (plugin, shipped) = (mod_path.join(plugin_name), mod_path.join(WORLD_BAKE_DIR));
    let names = file_names(&shipped);
    let fresh: std::collections::HashSet<String> =
        names.iter().filter(|name| is_newer(&shipped.join(name), &plugin)).map(|name| name.to_ascii_lowercase()).collect();
    if fresh.len() == names.len() {
        return Ok(0);
    }
    remove_deployed_except(deploy_data_dir, WORLD_BAKE_DIR, plugin_name, &fresh)?;
    Ok(names.len() - fresh.len())
}

/// `--bake-world`: the world bake right after the regen. A failed bake is a warning; the regen's products stand without it.
pub fn bake_world(env: &PostEnv) -> UnifiedResult<()> {
    let (ctx, request, runner) = (env.ctx, env.request, env.runner);
    let Some(target_data) = ctx.target_data_dir.clone().or_else(|| request.target_data_dir.clone()) else {
        runner.emit_log(LogLevel::Warn, "Bake World skipped: Fallout 4's data directory is not set");
        return Ok(());
    };
    let master_dirs = request
        .target_master_paths
        .iter()
        .filter_map(|path| if path.is_dir() { Some(path.clone()) } else { path.parent().map(PathBuf::from) })
        .collect();
    let target = WorldBakeTarget {
        mod_path: &ctx.mod_path,
        plugin_name: &ctx.output_plugin_name,
        target_data_dir: &target_data,
        master_dirs,
        threads: request.options.conversion_workers.unwrap_or_else(|| crate::regen::options::effective_conversion_workers(None)),
    };
    if let Err(error) = bake_worlds(&target, runner) {
        runner.emit_log(LogLevel::Warn, &format!("Bake World failed: {}", error.message()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(path: &Path, secs: u64) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
        let time = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(secs);
        std::fs::File::options().write(true).open(path).unwrap().set_modified(time).unwrap();
    }

    #[test]
    fn deploy_drops_world_bake_files_older_than_their_plugin() {
        let dir = tempfile::tempdir().unwrap();
        let (mod_path, data) = (dir.path().join("mod"), dir.path().join("Data"));
        let (shipped, deployed) = (mod_path.join(WORLD_BAKE_DIR), data.join(WORLD_BAKE_DIR));
        touch(&mod_path.join("SeventySix.esm"), 2_000);
        let (old, new) = ("ext-seventysix.esm-000001@skyvis.f4wb", "ext-seventysix.esm-000002@skyvis.f4wb");
        touch(&shipped.join(old), 1_000);
        touch(&shipped.join(new), 3_000);
        let other = deployed.join("ext-fallout4.esm-00003c@skyvis.f4wb");
        touch(&other, 1_000);
        assert_eq!(crate::unified::post::lighting::sync_deployed_bake(&mod_path, &data, "SeventySix.esm", WORLD_BAKE_DIR).unwrap(), 2);
        assert_eq!(drop_stale_deployed_world_bake(&mod_path, &data, "SeventySix.esm").unwrap(), 1);
        assert!(!deployed.join(old).exists() && deployed.join(new).exists() && other.exists());
        std::fs::remove_file(shipped.join(old)).unwrap();
        assert_eq!(drop_stale_deployed_world_bake(&mod_path, &data, "SeventySix.esm").unwrap(), 0);
    }

    #[test]
    fn test_spaces_are_unreachable_and_real_ones_are_kept_with_a_reason() {
        let (main, dlc, child, parentless_test, linked_test) = (0x0A, 0x0B, 0x0C, 0x0D, 0x0E);
        let marked = HashSet::from([main]);
        let doors = [
            (Space::World(main), Space::Interior(0x100)),
            (Space::Interior(0x100), Space::World(dlc)),
            (Space::Interior(0x200), Space::World(linked_test)),
            (Space::World(parentless_test), Space::World(parentless_test)),
        ];
        let parents = HashMap::from([(child, 0x0F), (main, 0x0F)]);
        let kept = reachable(&marked, &doors, &parents);
        assert_eq!(kept.keys().copied().collect::<Vec<_>>(), [main, dlc, 0x0F]);
        assert_eq!(kept[&main], "map markers");
        assert_eq!(kept[&dlc], "door path from 0000000A");
        assert_eq!(kept[&0x0F], "parent of 0000000A");
        assert!(!kept.contains_key(&child), "a child space is not real because its parent is");
    }

    #[test]
    fn a_worldspace_is_kept_only_when_all_five_products_are_newer_than_the_plugin() {
        let dir = tempfile::tempdir().unwrap();
        let (plugin, out) = (dir.path().join("SeventySix.esm"), dir.path().join(WORLD_BAKE_DIR));
        let tag = "ext-seventysix.esm-25da15";
        touch(&plugin, 1_000);
        let files = product_paths(&out, tag);
        for file in &files[..4] {
            touch(file, 2_000);
        }
        assert!(!is_fresh(&out, tag, &plugin), "refs missing: interrupted mid-worldspace");
        touch(&files[4], 2_000);
        assert!(is_fresh(&out, tag, &plugin));
        touch(&plugin, 3_000);
        assert!(!is_fresh(&out, tag, &plugin), "plugin rewritten after the bake");
    }
}
