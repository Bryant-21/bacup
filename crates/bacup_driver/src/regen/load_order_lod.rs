//! LOD for worldspaces several plugins change: every active plugin applied in load order, written to one output folder
//! (a mod placed last) at the worlds' own LOD paths. Used by the BACUP "Load Order LOD" tool, `bacup-regen
//! load-order-lod`, and a user mod's "Regenerate master LOD".

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

pub use lodgen_native::input::LoadOrderWorld;
use lodgen_native::input::{LoadOrderPlugins, MergedWorld};
use lodgen_native::progress::{LodJobs, LodPaths, Progress};
use serde_json::{Value, json};

use crate::api::PairId;
use crate::regen::RegenError;
use crate::regen::lod::{clear_world_lod_outputs, lod_settings_from_value};

/// Archive kinds that never hold LOD inputs; skipping them keeps the archive index small.
const NON_LOD_ARCHIVE_KINDS: [&str; 6] = ["voices", "sounds", "animations", "interface", "shaders", "nvflex"];

fn native(message: impl std::fmt::Display) -> RegenError {
    RegenError::Native(message.to_string())
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoadOrderInputs {
    pub plugins: Vec<PathBuf>,
    /// Loose folders, highest priority first (lodgen takes the first hit), then archives in load order
    /// (lodgen takes the last hit).
    pub data_dirs: Vec<PathBuf>,
}

/// The MO2 profile's load order over its instance's mods, overwrite and the game's Data folder.
/// `game_root` None reads the instance's `ModOrganizer.ini` `gamePath`.
pub fn mo2_inputs(profile_dir: &Path, game_root: Option<&Path>) -> Result<LoadOrderInputs, RegenError> {
    let instance = profile_dir.parent().and_then(Path::parent).unwrap_or(Path::new("."));
    let game_root = match game_root {
        Some(root) => root.to_path_buf(),
        None => previs_sources::mo2_game_path(instance)
            .ok_or_else(|| RegenError::Invalid(format!("{} names no game folder; give the game folder", instance.display())))?,
    };
    let order = previs_sources::from_mo2_profile(profile_dir, &game_root).map_err(native)?;
    let mut data_dirs: Vec<PathBuf> = order.loose_roots().into_iter().rev().collect();
    data_dirs.extend(order.archives_except(&NON_LOD_ARCHIVE_KINDS));
    Ok(LoadOrderInputs { plugins: order.plugins, data_dirs })
}

pub fn list_worlds(plugins: &[PathBuf]) -> Result<Vec<LoadOrderWorld>, RegenError> {
    Ok(LoadOrderPlugins::open(plugins).map_err(native)?.worlds())
}

/// The worlds worth a load-order LOD by default: those more than one plugin changes.
pub fn preselected(worlds: &[LoadOrderWorld]) -> Vec<String> {
    worlds.iter().filter(|w| w.plugins.len() > 1).map(|w| w.editor_id.clone()).collect()
}

/// The pair whose converted base plugin is `plugin` (e.g. `FNV.esm` -> `fnv:fo4`): its LOD profile suits the
/// worlds that plugin defines.
pub fn pair_for_plugin(plugin: &str) -> Option<PairId> {
    crate::model::source_pairs::source_pairs()
        .iter()
        .find(|pair| pair.output_plugin_name().eq_ignore_ascii_case(plugin))
        .map(|pair| pair.pair_id)
}

/// LOD settings for a load-order world: the pair's shipped profile when given, else the engine defaults;
/// the grid always comes from the world's winning WRLD.
pub fn settings_for(pair: Option<PairId>, workers: usize) -> Result<Value, RegenError> {
    let fo4_defaults: Value = serde_json::from_str(&lodgen_native::settings::default_settings_json())
        .map_err(|e| RegenError::Invalid(format!("lodgen defaults: {e}")))?;
    let mut settings = match pair {
        Some(pair) => {
            let roots = [mk_core::paths::AppPaths::discover().code_root().to_path_buf()];
            crate::util::lod_settings::load_profile_settings(&roots, Some("auto"), "generate", pair.as_str(), &fo4_defaults)
                .map_err(|e| RegenError::Invalid(e.to_string()))?
        }
        None => crate::util::lod_settings::cross_game_default_settings(&fo4_defaults),
    };
    let root = settings.as_object_mut().ok_or_else(|| native("lod settings must be an object"))?;
    root.remove("_pair_id");
    let global = root.entry("global").or_insert_with(|| json!({}));
    for key in ["stride", "southwest_cell", "bounds"] {
        global[key] = Value::Null;
    }
    global["workers"] = json!(workers);
    global["generate_trees"] = json!(true);
    let objects = root.entry("objects").or_insert_with(|| json!({}));
    objects["source"] = json!("records");
    root.entry("trees").or_insert_with(|| json!({}))["trees_3d"] = json!(true);
    Ok(settings)
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorldLod {
    pub world: String,
    /// A plugin after the world's first changes its LAND, so terrain LOD was generated too.
    pub terrain: bool,
    pub btr: u32,
    pub bto: u32,
    pub dds: u32,
    pub seconds: f64,
}

struct LogProgress<'a> {
    world: &'a str,
    log: &'a mut dyn FnMut(&str),
}

impl Progress for LogProgress<'_> {
    fn report(&mut self, msg: &str, _frac: f32) {
        (self.log)(&format!("{}: {msg}", self.world));
    }
}

/// The data folder holding the load order's winning `LODSettings/<world>.lod`: a loose folder, else the
/// file extracted from the last archive carrying it into `staging`. None when no data source has one.
fn winning_lodsettings(inputs: &LoadOrderInputs, world: &str, staging: &Path) -> Option<PathBuf> {
    let member = format!("LODSettings\\{world}.lod");
    let (loose, archives): (Vec<&PathBuf>, Vec<&PathBuf>) =
        inputs.data_dirs.iter().partition(|p| !p.extension().is_some_and(|e| e.eq_ignore_ascii_case("ba2")));
    if let Some(dir) = loose.into_iter().find(|dir| source_vfs::is_file(&dir.join("LODSettings").join(format!("{world}.lod")))) {
        return Some(dir.clone());
    }
    let bytes = archives.into_iter().rev().find_map(|archive| bsarchive_native::extract_one_impl(archive, &member).ok())?;
    let path = staging.join("LODSettings").join(format!("{world}.lod"));
    std::fs::create_dir_all(path.parent()?).ok()?;
    std::fs::write(&path, bytes).ok()?;
    Some(staging.to_path_buf())
}

/// Pins `settings` to the grid of the world's installed `.lod` in `lod_dir` when its terrain LOD is not regenerated:
/// the new object tiles must keep the installed terrain's grid, so refs past it are logged, not widened for.
pub(crate) fn pin_installed_grid(
    settings: &mut Value,
    lod_dir: &Path,
    world: &str,
    merged: &MergedWorld,
    log: &mut dyn FnMut(&str),
) -> Result<(), RegenError> {
    let Some(grid) = lodgen_native::output::lodsettings::read_source(lod_dir, world).map_err(native)? else {
        return Ok(());
    };
    let global = &mut settings["global"];
    global["southwest_cell"] = json!([grid.southwest.0, grid.southwest.1]);
    global["stride"] = json!(grid.stride);
    if let Some((min, max)) = grid.levels {
        global["lod_min"] = json!(min);
        global["lod_max"] = json!(max);
    }
    let input = merged.enumerate(world, &lod_settings_from_value(settings)?).map_err(native)?;
    let inside = |cell: i32, sw: i32| sw <= cell && cell < sw + grid.stride;
    let outside = input
        .refs
        .iter()
        .filter(|r| !r.is_grass && !(inside(r.cell.0, grid.southwest.0) && inside(r.cell.1, grid.southwest.1)))
        .count();
    log(&format!(
        "{world}: keeping the installed LOD grid southwest=({},{}) stride={}{}",
        grid.southwest.0,
        grid.southwest.1,
        grid.stride,
        if outside > 0 { format!("; {outside} LOD ref(s) lie outside it and get no object LOD") } else { String::new() }
    ));
    Ok(())
}

/// Replaces the worlds' earlier LOD in `output_dir`. Object LOD always; terrain LOD only where a later plugin changes LAND.
/// `pair` None takes each world's profile from the converted base that defines it (engine defaults otherwise).
pub fn generate(
    inputs: &LoadOrderInputs,
    worlds: &[String],
    pair: Option<PairId>,
    workers: usize,
    output_dir: &Path,
    cancel: Arc<AtomicBool>,
    log: &mut dyn FnMut(&str),
) -> Result<Vec<WorldLod>, RegenError> {
    let started = Instant::now();
    let plugins = LoadOrderPlugins::open(&inputs.plugins).map_err(native)?;
    log(&format!("read {} plugins in {:.1}s", inputs.plugins.len(), started.elapsed().as_secs_f64()));
    crate::util::named_fs::create_dir_all(output_dir)?;
    let mut data_dirs = vec![output_dir.to_path_buf()];
    data_dirs.extend(inputs.data_dirs.iter().cloned());
    let staged_settings = std::env::temp_dir().join(format!("bacup_load_order_lod_{}", std::process::id()));
    let mut results = Vec::new();
    for world in worlds {
        let started = Instant::now();
        let merged = plugins.world(world).map_err(native)?;
        // The grid comes from the world's installed .lod, so the new tiles line up with the terrain LOD and
        // replace every object tile of the world's own LOD.
        let source_data_dir = winning_lodsettings(inputs, world, &staged_settings);
        log(&format!("{world}: LOD grid from {}", source_data_dir.as_ref().map_or("the world's bounds (no installed .lod)".into(), |d| d.display().to_string())));
        let paths = LodPaths { data_dirs: data_dirs.clone(), output_dir: output_dir.to_path_buf(), source_data_dir };
        clear_world_lod_outputs(output_dir, world)?;
        let pair = pair.or_else(|| merged.refs_by_plugin.first().and_then(|(plugin, _)| pair_for_plugin(plugin)));
        log(&format!("{world}: LOD profile {}", pair.map_or("engine defaults", PairId::as_str)));
        let mut world_settings = settings_for(pair, workers)?;
        world_settings["global"]["worldspaces"] = json!([world]);
        world_settings["global"]["generate_terrain"] = json!(merged.edits_land);
        if !merged.edits_land
            && let Some(dir) = &paths.source_data_dir
        {
            pin_installed_grid(&mut world_settings, dir, world, &merged, &mut *log)?;
        }
        let refs: Vec<String> = merged.refs_by_plugin.iter().map(|(plugin, refs)| format!("{plugin} {refs}")).collect();
        log(&format!(
            "{world}: merged in {:.1}s (refs placed/moved/deleted: {}; {} kept virtual LOD base entries); terrain LOD {}",
            started.elapsed().as_secs_f64(),
            refs.join(", "),
            merged.overlay_entries,
            if merged.edits_land { "regenerated (LAND changed)" } else { "kept from the world's own LOD" }
        ));
        let mut jobs = LodJobs::local(output_dir);
        jobs.cancel = Arc::clone(&cancel);
        jobs.inputs = merged.fingerprint();
        let stats = lodgen_native::generate_world(
            world,
            &lod_settings_from_value(&world_settings)?,
            &merged,
            &paths,
            &jobs,
            &mut LogProgress { world, log: &mut *log },
        )
        .map_err(native)?;
        for warning in &stats.warnings {
            log(&format!("{world}: warning: {warning}"));
        }
        results.push(WorldLod {
            world: world.clone(),
            terrain: merged.edits_land,
            btr: stats.btr,
            bto: stats.bto,
            dds: stats.dds,
            seconds: started.elapsed().as_secs_f64(),
        });
    }
    Ok(results)
}

pub fn cli_command() -> clap::Command {
    use clap::{Arg, ArgAction, value_parser};
    clap::Command::new("load-order-lod")
        .about("Generate LOD for worldspaces several plugins change, over an MO2 profile's whole load order, into one output folder (place it last in MO2)")
        .arg(Arg::new("mo2-profile").long("mo2-profile").required(true).value_parser(value_parser!(PathBuf)).help("MO2 profile folder (<instance>/profiles/<name>); read only"))
        .arg(Arg::new("game-root").long("game-root").value_parser(value_parser!(PathBuf)).help("Fallout 4 folder; default: the instance's ModOrganizer.ini gamePath"))
        .arg(Arg::new("output").long("output").value_parser(value_parser!(PathBuf)).help("Output folder (e.g. <instance>/mods/BACUP LOD)"))
        .arg(Arg::new("world").long("world").action(ArgAction::Append).help("Worldspace editor ID; repeat. Default: worlds more than one plugin changes"))
        .arg(Arg::new("list").long("list").action(ArgAction::SetTrue).help("List the load order's worldspaces and the plugins that change them"))
        .arg(Arg::new("pair").long("pair").value_parser(|t: &str| t.parse::<PairId>()).help("Use this pair's shipped LOD profile (default: the profile of the converted base defining each world, else engine defaults)"))
        .arg(Arg::new("workers").long("workers").value_parser(value_parser!(usize)).default_value("8"))
}

pub fn cli_run(args: &clap::ArgMatches) -> i32 {
    match run_cli(args) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("load-order-lod: {error}");
            1
        }
    }
}

fn run_cli(args: &clap::ArgMatches) -> Result<(), RegenError> {
    let profile = args.get_one::<PathBuf>("mo2-profile").expect("required");
    let inputs = mo2_inputs(profile, args.get_one::<PathBuf>("game-root").map(PathBuf::as_path))?;
    println!("load order: {} plugins, {} data sources", inputs.plugins.len(), inputs.data_dirs.len());
    let given: Vec<String> = args.get_many::<String>("world").map(|w| w.cloned().collect()).unwrap_or_default();
    if args.get_flag("list") || given.is_empty() {
        let worlds = list_worlds(&inputs.plugins)?;
        if args.get_flag("list") {
            for world in &worlds {
                println!("{}\t{}", world.editor_id, world.plugins.join(", "));
            }
            return Ok(());
        }
        return run_worlds(args, &inputs, &preselected(&worlds));
    }
    run_worlds(args, &inputs, &given)
}

fn run_worlds(args: &clap::ArgMatches, inputs: &LoadOrderInputs, worlds: &[String]) -> Result<(), RegenError> {
    let output = args.get_one::<PathBuf>("output").ok_or_else(|| RegenError::Invalid("--output is required to generate".into()))?;
    if worlds.is_empty() {
        return Err(RegenError::Invalid("no worldspace is changed by more than one plugin; name one with --world".into()));
    }
    let (pair, workers) = (args.get_one::<PairId>("pair").copied(), *args.get_one::<usize>("workers").expect("default"));
    let results = generate(inputs, worlds, pair, workers, output, Arc::default(), &mut |line| println!("{line}"))?;
    for r in &results {
        println!("{}: terrain={} btr={} bto={} dds={} in {:.1}s", r.world, r.terrain, r.btr, r.bto, r.dds, r.seconds);
    }
    println!("Place \"{}\" last in MO2's mod list so its LOD wins.", output.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_highest_priority_loose_lod_settings_win() {
        let dir = tempfile::tempdir().unwrap();
        let (high, low) = (dir.path().join("high"), dir.path().join("low"));
        for root in [&high, &low] {
            std::fs::create_dir_all(root.join("LODSettings")).unwrap();
        }
        std::fs::write(low.join("LODSettings/WastelandNV.lod"), [0u8; 16]).unwrap();
        let inputs = LoadOrderInputs { plugins: Vec::new(), data_dirs: vec![high.clone(), low.clone()] };
        assert_eq!(winning_lodsettings(&inputs, "WastelandNV", dir.path()), Some(low.clone()));
        std::fs::write(high.join("LODSettings/WastelandNV.lod"), [0u8; 16]).unwrap();
        assert_eq!(winning_lodsettings(&inputs, "WastelandNV", dir.path()), Some(high));
        assert_eq!(winning_lodsettings(&inputs, "Commonwealth", dir.path()), None);
    }

    #[test]
    fn mo2_loose_folders_are_searched_highest_priority_first() {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("game");
        let instance = dir.path().join("instance");
        let profile = instance.join("profiles").join("Default");
        for folder in [game.join("Data"), profile.clone(), instance.join("mods/A"), instance.join("mods/B"), instance.join("overwrite")] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::fs::write(profile.join("modlist.txt"), "+B\n+A\n").unwrap();
        std::fs::write(profile.join("plugins.txt"), "").unwrap();
        let inputs = mo2_inputs(&profile, Some(&game)).unwrap();
        assert_eq!(inputs.data_dirs, [instance.join("overwrite"), instance.join("mods/B"), instance.join("mods/A"), game.join("Data")]);
    }
}
