//! Neither phase rewrites the ESM. Each stage reads the finalized plugin file (mapped), queues its CELL stamps as an
//! `EsmPatch` (`UnifiedCtx::esm_patches`), and Write ESM applies them with one native open and writes the plugin
//! once. Previs reads precombine's stamps from a stamped copy on disk, so no stage holds a plugin image in memory.
//! Their NIFs and UVDs go through the run's sink (receipts, archive spills).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use conversion_native::game::Game;
use conversion_native::phase::final_plugin::EsmPatch;
use conversion_native::run::AssetJobCore;
use previs_native::jobs::StageJobs;
use previs_native::metadata::{CellStamps, graft_patch, placed_geometry_changes};
use previs_native::plugin::Plugin;
use previs_native::precombine_stage::{IndexResources, geometry_file_name, index_file_name};
use regen_core::JobKind;

use crate::api::LogLevel;
use crate::assets::precombine_generation::{PrecombineRequest, generate_precombines};
use crate::assets::previs_generation::{PrevisRequest, generate_previs as generate_previs_native};
use crate::unified::error::{UnifiedError, UnifiedResult};
use crate::unified::events::Runner;
use crate::unified::post::plugin_finalize::{FinalizeEnv, emit_item_progress};

/// Handed from the precombine phase to the previs phase.
#[derive(Default)]
pub struct PrecombineState {
    pub reused: bool,
    pub index_resources: Option<IndexResources>,
    /// Deleted when previs is done with it (or with the state).
    pub stamped: Option<StampedCopy>,
}

/// A stage's stamped copy of the plugin (`previs_native::precombine_generation::stamped_copy`).
pub struct StampedCopy(pub PathBuf);

impl Drop for StampedCopy {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

struct GeneratorInputs {
    plugin_path: PathBuf,
    master_dirs: Vec<PathBuf>,
    loose_roots: Vec<PathBuf>,
    archives: Vec<PathBuf>,
    work_dir: PathBuf,
}

fn non_empty(path: Option<&PathBuf>) -> Option<PathBuf> {
    path.filter(|p| !p.as_os_str().is_empty()).cloned()
}

fn generator_inputs(env: &FinalizeEnv, mod_root: &Path, plugin_path: PathBuf, work_leaf: &str) -> GeneratorInputs {
    let ctx = &env.ctx.conversion;
    let target_data = non_empty(ctx.target_data_dir.as_ref()).or_else(|| non_empty(env.request.target_data_dir.as_ref()));
    let target_extracted =
        non_empty(ctx.target_extracted_dir.as_ref()).or_else(|| non_empty(env.request.target_extracted_dir.as_ref()));
    let mut archives: Vec<PathBuf> = target_data
        .as_deref()
        .and_then(|dir| std::fs::read_dir(dir).ok())
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
            name.ends_with(".ba2") && (name.contains(" - meshes") || name.contains(" - materials"))
        })
        .collect();
    archives.sort_by_key(|path| path.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    let data = mod_root.join("data");
    GeneratorInputs {
        plugin_path,
        // Explicit masters (FO3.esm's converted FNV.esm, a user mod's base) live outside the game Data dir.
        master_dirs: std::iter::once(mod_root.to_path_buf())
            .chain(target_data)
            .chain(env.request.target_master_paths.iter().filter_map(|path| path.parent().map(Path::to_path_buf)))
            .collect(),
        loose_roots: std::iter::once(data).chain(target_extracted).collect(),
        archives,
        work_dir: non_empty(ctx.diagnostics_root.as_ref()).unwrap_or_else(|| mod_root.to_path_buf()).join(work_leaf),
    }
}

fn not_found(message: String) -> UnifiedError {
    UnifiedError::Io(std::io::Error::new(std::io::ErrorKind::NotFound, message))
}

fn native(error: impl std::fmt::Display) -> UnifiedError {
    UnifiedError::Native(error.to_string())
}

fn built_plugin(env: &FinalizeEnv, mod_root: &Path, what: &str) -> UnifiedResult<PathBuf> {
    let output = env.output_path(mod_root);
    if !source_vfs::is_file(&output) {
        return Err(not_found(format!("{what} requires the built plugin: {}", output.display())));
    }
    Ok(output)
}

fn queue_stamps(env: &FinalizeEnv, stamps: &CellStamps, source: &Plugin) -> UnifiedResult<()> {
    let patch = EsmPatch {
        records: stamps.records(source).map_err(native)?,
        dated_cells: stamps.cells.keys().copied().collect(),
        date: stamps.date,
    };
    env.ctx.esm_patches.lock().unwrap_or_else(|e| e.into_inner()).push(patch);
    Ok(())
}

/// The mapped plugin and its index stay resident for the whole stage, so the jobs share the rest.
fn plugin_bytes(plugin: &Path) -> u64 {
    std::fs::metadata(plugin).map_or(0, |meta| meta.len())
}

/// The run's sink job core, or a loose one under `<mod>/data` (no run sink).
fn job_core(env: &FinalizeEnv, mod_root: &Path) -> UnifiedResult<Arc<AssetJobCore>> {
    match env.sink_id {
        Some(sink_id) => conversion_native::api::sinks::sink_job_core(sink_id).map_err(native),
        None => Ok(Arc::new(AssetJobCore::new(mod_root, None, env.run_config.asset_cache))),
    }
}

fn store_stage_receipts(core: &AssetJobCore, mod_root: &Path, kind: JobKind) -> UnifiedResult<()> {
    let receipts: Vec<_> = core.sink.receipts().into_iter().filter(|receipt| receipt.by.kind == kind).collect();
    regen_core::sink::store_receipts(mod_root, &receipts)?;
    Ok(())
}

/// Precombined meshes (`*_OC.NIF`, geometry CSG/CDX, CELL PCMB/XCRI). Runs before previs, which reads the combined groups.
pub fn build_precombines(env: &FinalizeEnv, runner: &Runner, mod_root: &Path) -> UnifiedResult<PrecombineState> {
    match stage_cells(env, runner, mod_root, env.request.options.build_precombines, "precombine")? {
        Some(cells) => build_precombines_with(env, runner, mod_root, cells),
        None => Ok(PrecombineState::default()),
    }
}

/// The cells a stage builds: `Some(None)` is every cell. A user mod builds the cells of the worldspaces it
/// defines with LAND, and none (`None`) without one; a base world it only edits keeps the converted base's
/// precombines and previs.
fn stage_cells(env: &FinalizeEnv, runner: &Runner, mod_root: &Path, enabled: bool, stage: &str) -> UnifiedResult<Option<Option<Vec<u32>>>> {
    if !env.request.user_mod || !enabled || !env.is_fo4_build() {
        return Ok(Some(None));
    }
    let cells = user_mod_land_world_cells(&built_plugin(env, mod_root, stage)?)?;
    if cells.is_empty() {
        runner.emit_log(LogLevel::Info, &format!("{stage}: the mod defines no worldspace with land; skipped"));
        return Ok(None);
    }
    runner.emit_log(LogLevel::Info, &format!("{stage}: {} cell(s) of the mod's own worldspaces with land", cells.len()));
    Ok(Some(Some(cells)))
}

pub fn user_mod_land_world_cells(plugin: &Path) -> std::io::Result<Vec<u32>> {
    const WORLD_CHILDREN: i32 = 1;
    let plugin = conv_core::plugin::Plugin::open(plugin)?;
    let world_of =
        |id: u32| plugin.group_path(id).iter().find(|group| group.kind == WORLD_CHILDREN).map(|group| u32::from_le_bytes(group.label));
    let own = plugin.own_index();
    let worlds: std::collections::HashSet<u32> =
        plugin.form_ids(b"LAND").iter().filter_map(|id| world_of(*id)).filter(|world| world >> 24 == own).collect();
    Ok(plugin.form_ids(b"CELL").iter().copied().filter(|id| world_of(*id).is_some_and(|world| worlds.contains(&world))).collect())
}

/// [`build_precombines`] for `cells` only (raw FormIDs; `None`: every CELL).
pub fn build_precombines_with(
    env: &FinalizeEnv,
    runner: &Runner,
    mod_root: &Path,
    cells: Option<Vec<u32>>,
) -> UnifiedResult<PrecombineState> {
    let options = &env.request.options;
    if !env.is_fo4_build() || !options.build_precombines {
        return Ok(PrecombineState::default());
    }
    let plugin_path = built_plugin(env, mod_root, "precombine generation")?;
    if let Some(previous) = &options.reuse_precombines_from
        && !previous.as_os_str().is_empty()
        && let Some((stamps, target)) =
            reuse_previous_precombines_via(env, runner, mod_root, &plugin_path, previous, || Plugin::open(&plugin_path))?
    {
        queue_stamps(env, &stamps, &target)?;
        return Ok(PrecombineState { reused: true, ..PrecombineState::default() });
    }
    if options.precombine_reuse_only {
        runner.emit_log(LogLevel::Warn, "precombine: no reusable precombines or previs; this plugin carries none (a full regen rebuilds them)");
        return Ok(PrecombineState::default());
    }
    let inputs = generator_inputs(env, mod_root, plugin_path, "precombine");
    let core = job_core(env, mod_root)?;
    let _plugin = core.budget.hold_resident(plugin_bytes(&inputs.plugin_path));
    let cancel = AtomicBool::new(false);
    let jobs = StageJobs { sink: &core.sink, budget: &core.budget, cancel: &cancel };
    let label = env.progress_label;
    let result = generate_precombines(
        &PrecombineRequest {
            plugin_path: inputs.plugin_path,
            mod_data_dir: mod_root.join("data"),
            master_dirs: inputs.master_dirs,
            loose_roots: inputs.loose_roots,
            archives: inputs.archives,
            work_dir: inputs.work_dir,
            workers: options.conversion_workers,
            interior_cdx_only: options.interior_cdx_only,
            single_cdx: single_cdx(env),
            cells,
            skip_own_cells: space_cells(env, runner),
            fixed_conversion_date: true,
        },
        jobs,
        &|level, message| runner.emit_log(level, message),
        Some(&|done, total, item| emit_item_progress(runner, label, total as u64, done as u64, item)),
    )
    .map_err(UnifiedError::Native)?;
    let stamped = result.stamped.map(StampedCopy);
    store_stage_receipts(&core, mod_root, JobKind::PrecombineCell)?;
    if !result.stamps.cells.is_empty() {
        let source = result.source.as_ref().ok_or_else(|| native("precombine returned no source plugin"))?;
        queue_stamps(env, &result.stamps, source)?;
    }
    Ok(PrecombineState {
        reused: false,
        index_resources: options.generate_previs.then_some(result.index_resources).flatten(),
        stamped,
    })
}

/// The previous build's precombine/previs stamps for the rebuilt ESM (its files are kept). Any missing piece or
/// mismatch returns `None` and the caller regenerates. `target` reads the rebuilt plugin; it runs only once every file
/// is there.
pub fn reuse_previous_precombines_via(
    env: &FinalizeEnv,
    runner: &Runner,
    mod_root: &Path,
    plugin_path: &Path,
    previous: &Path,
    target: impl FnOnce() -> previs_native::error::Result<Plugin>,
) -> UnifiedResult<Option<(CellStamps, Plugin)>> {
    let data = mod_root.join("data");
    let outcome = if env.request.options.precombine_reuse_only { "not reusing" } else { "regenerating" };
    let plugin_name = plugin_path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let csg = geometry_file_name(&plugin_name);
    let cdx = index_file_name(&plugin_name);
    let beside = |name: &str| source_vfs::is_file(&mod_root.join(name)) || source_vfs::is_file(&data.join(name));
    let checks = [
        ("precombined meshes".to_string(), plugin_dir_exists(&data, &["meshes", "precombined"], &plugin_name)),
        (
            "Vis UVDs".to_string(),
            plugin_dir_exists(&data, &["vis"], &plugin_name) || !env.request.options.generate_previs,
        ),
        (csg.clone(), beside(&csg)),
        (cdx.clone(), beside(&cdx)),
        ("previous ESM".to_string(), source_vfs::is_file(&previous)),
    ];
    let missing: Vec<&str> = checks.iter().filter(|(_, present)| !present).map(|(label, _)| label.as_str()).collect();
    if !missing.is_empty() {
        runner.emit_log(LogLevel::Info, &format!("precombine: {outcome}; nothing to reuse for {}", missing.join(", ")));
        return Ok(None);
    }
    let reuse_only = env.request.options.precombine_reuse_only;
    let grafting = (|| {
        let previous = Plugin::open(previous)?;
        let target = target()?;
        let stamps = graft_patch(&previous, &target)?;
        let changes = if reuse_only { placed_geometry_changes(&previous, &target, &stamps)? } else { Vec::new() };
        Ok::<_, previs_native::error::PrevisError>((stamps, target, changes))
    })();
    let (stamps, target, changes) = match grafting {
        Ok(grafted) => grafted,
        Err(error) if reuse_only || matches!(error, previs_native::error::PrevisError::Unsupported(_) | previs_native::error::PrevisError::Invalid(_)) => {
            runner.emit_log(
                LogLevel::Warn,
                &format!("precombine: {outcome}; previous stamps do not fit the new ESM ({error})"),
            );
            return Ok(None);
        }
        Err(error) => return Err(native(error)),
    };
    if !changes.is_empty() {
        const SHOWN: usize = 25;
        let shown = changes.iter().take(SHOWN).map(String::as_str).collect::<Vec<_>>().join("; ");
        runner.emit_log(
            LogLevel::Warn,
            &format!("precombine: not reusing the previous stamps; placed geometry changed in {} place(s): {shown}", changes.len()),
        );
        return Ok(None);
    }
    runner.emit_log(
        LogLevel::Info,
        &format!("precombine: reused the previous precombines and previs on {} CELL(s)", stamps.cells.len()),
    );
    Ok(Some((stamps, target)))
}

fn child_dir_named(parent: &Path, name: &str) -> Vec<PathBuf> {
    std::fs::read_dir(parent)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| source_vfs::is_dir(&path) && path.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase() == name))
        .collect()
}

fn plugin_dir_exists(data: &Path, parts: &[&str], plugin_name: &str) -> bool {
    let mut level = vec![data.to_path_buf()];
    for part in parts.iter().copied().chain([plugin_name.to_lowercase().as_str()]) {
        level = level.iter().flat_map(|parent| child_dir_named(parent, part)).collect();
    }
    !level.is_empty()
}

/// Umbra previs (`Vis/*.uvd`, CELL VISI/RVIS/XPRI) on the finalized plugin (its stamps queued for Write ESM).
pub fn generate_previs(env: &FinalizeEnv, runner: &Runner, mod_root: &Path, state: PrecombineState) -> UnifiedResult<()> {
    match stage_cells(env, runner, mod_root, env.request.options.generate_previs, "previs")? {
        Some(cells) => generate_previs_with(env, runner, mod_root, state, cells),
        None => Ok(()),
    }
}

/// FO4 loads every `<stem>.cdx` into one index of about 7.4M rows (retail 2.3M). Appalachia's exteriors
/// (4.7M) overflow it alone, and Starfield's (1.5M) would with the other conversions (FNV, FO3, Skyrim,
/// Oblivion, user mods: about 3M together), so only those two keep `<stem> - Exterior.cdx`.
fn single_cdx(env: &FinalizeEnv) -> bool {
    !matches!(env.request.source_game, Game::Fo76 | Game::Starfield)
}

/// Byte offset of Starfield's `XCLL` interior type: 2 is a space cell, 3 a pack-in template cell.
const XCLL_INTERIOR_TYPE: usize = 104;
const UNVISITED_INTERIOR_TYPES: [u8; 2] = [2, 3];

/// Object IDs of the source master's space cells and pack-in template cells, which get no precombines or previs. A space
/// cell's ships, stations and planets sit hundreds of thousands of units apart with no navmesh to bound the camera: one
/// (scGenRocky01) took 84 GB to voxelize and its tome still failed. Pack-in cells only stage content placed elsewhere
/// and are never entered.
fn space_cells(env: &FinalizeEnv, runner: &Runner) -> Vec<u32> {
    if env.request.source_game != Game::Starfield {
        return Vec::new();
    }
    // shortcut: reads the source master only; space cells of a later source plugin keep previs until
    // the converter maps their IDs here.
    let Some(source) = env.request.source_plugins.first() else { return Vec::new() };
    let plugin = match Plugin::open(source) {
        Ok(plugin) => plugin,
        Err(error) => {
            runner.emit_log(LogLevel::Warn, &format!("precombine/previs: cannot read {} for its space cells: {error}", source.display()));
            return Vec::new();
        }
    };
    let self_index = plugin.self_index();
    let cells: Vec<u32> = plugin
        .records_of(b"CELL")
        .filter(|cell| cell.form_id >> 24 == self_index)
        .filter(|cell| {
            plugin.subrecords_at(cell).is_ok_and(|subrecords| {
                subrecords.first(b"XCLL").and_then(|xcll| xcll.get(XCLL_INTERIOR_TYPE)).is_some_and(|kind| UNVISITED_INTERIOR_TYPES.contains(kind))
            })
        })
        .map(|cell| cell.form_id & 0x00FF_FFFF)
        .collect();
    runner.emit_log(LogLevel::Info, &format!("precombine/previs: skipping {} Starfield space and pack-in cell(s)", cells.len()));
    cells
}

/// [`generate_previs`] for the clusters of `cells` only (raw FormIDs; `None`: every cluster).
pub fn generate_previs_with(
    env: &FinalizeEnv,
    runner: &Runner,
    mod_root: &Path,
    state: PrecombineState,
    cells: Option<Vec<u32>>,
) -> UnifiedResult<()> {
    let options = &env.request.options;
    if state.reused || !env.is_fo4_build() || !options.generate_previs || options.precombine_reuse_only {
        return Ok(());
    }
    let plugin_path = built_plugin(env, mod_root, "previs generation")?;
    let inputs = generator_inputs(env, mod_root, plugin_path, "previs");
    let core = job_core(env, mod_root)?;
    let _plugin = core.budget.hold_resident(plugin_bytes(&inputs.plugin_path));
    let cancel = AtomicBool::new(false);
    let jobs = StageJobs { sink: &core.sink, budget: &core.budget, cancel: &cancel };
    let label = env.progress_label;
    let mut request = PrevisRequest::new(inputs.plugin_path, mod_root.join("data"), inputs.work_dir);
    request.master_dirs = inputs.master_dirs;
    request.loose_roots = inputs.loose_roots;
    request.archives = inputs.archives;
    request.workers = options.conversion_workers;
    request.interior_cdx_only = options.interior_cdx_only;
    request.single_cdx = single_cdx(env);
    request.index_resources = state.index_resources;
    request.read_from = state.stamped.as_ref().map(|copy| copy.0.clone());
    request.cells = cells;
    request.skip_own_cells = space_cells(env, runner);
    request.gpu_occupancy = options.previs_gpu;
    request.fixed_conversion_date = true;
    let result = generate_previs_native(
        &mut request,
        jobs,
        &|level, message| runner.emit_log(level, message),
        Some(&|done, total, item| emit_item_progress(runner, label, total as u64, done as u64, item)),
    )
    .map_err(UnifiedError::Native)?;
    store_stage_receipts(&core, mod_root, JobKind::PrevisCluster)?;
    if !result.stamps.cells.is_empty() {
        let source = result.source.as_ref().ok_or_else(|| native("previs returned no source plugin"))?;
        queue_stamps(env, &result.stamps, source)?;
    }
    Ok(())
}

#[cfg(test)]
mod user_mod_tests {
    fn grup(label: u32, kind: i32, children: &[u8]) -> Vec<u8> {
        [&b"GRUP"[..], &((children.len() + 24) as u32).to_le_bytes(), &label.to_le_bytes(), &kind.to_le_bytes(), &[0; 8], children].concat()
    }

    fn record(sig: &[u8; 4], form_id: u32, subs: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let payload: Vec<u8> = subs.iter().flat_map(|(sig, data)| [&sig[..], &(data.len() as u16).to_le_bytes(), data].concat()).collect();
        [&sig[..], &(payload.len() as u32).to_le_bytes(), &0u32.to_le_bytes(), &form_id.to_le_bytes(), &[0; 8], &payload].concat()
    }

    fn world(world: u32, cell: u32, land: bool) -> Vec<u8> {
        let land = if land { grup(cell, 9, &record(b"LAND", cell + 1, &[])) } else { Vec::new() };
        let cell_children = grup(cell, 6, &land);
        let block = grup(0, 4, &grup(0, 5, &[record(b"CELL", cell, &[]), cell_children].concat()));
        [record(b"WRLD", world, &[]), grup(world, 1, &block)].concat()
    }

    #[test]
    fn a_user_mod_builds_only_the_cells_of_its_own_worlds_with_land() {
        let hedr = [0, 0, 0x80, 0x3F, 0, 0, 0, 0, 0, 8, 0, 0];
        let header = record(b"TES4", 0, &[(b"HEDR", &hedr), (b"MAST", b"FNV.esm\0"), (b"DATA", &[0; 8])]);
        let worlds = [
            world(0x0000_0F11, 0x0000_1000, true),  // a base world the mod edits
            world(0x0100_0800, 0x0100_0810, true),  // its own world with land
            world(0x0100_0900, 0x0100_0910, false), // its own world without land
        ]
        .concat();
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("Mod.esm");
        std::fs::write(&path, [header, grup(u32::from_le_bytes(*b"WRLD"), 0, &worlds)].concat()).unwrap();
        assert_eq!(super::user_mod_land_world_cells(&path).unwrap(), [0x0100_0810]);
    }
}
