use std::path::{Path, PathBuf};

use crate::api::{LodMode, LogLevel, ResumePhase};
use crate::model::models::PhaseSelection;
use crate::model::source_pairs::{DEFAULT_PAIR_ID, SourcePair, get_pair};
use crate::regen::deploy::deploy_existing;
use crate::regen::existing_post::{ExistingPostArgs, run_existing_post_phases};
use crate::regen::full::{FullRegenArgs, run_full_regen};
use crate::regen::{
    BuildOptionOverrides, RegenBackend, RegenError, RegenOptions, RegenPaths, RegenResult, SharedTiming,
};
use crate::unified::Runner;

pub struct ResumeArgs {
    pub pair: Option<&'static SourcePair>,
    pub start_phase: ResumePhase,
    pub phases: PhaseSelection,
    pub lod_settings: Option<serde_json::Value>,
    pub lod_worldspaces: Option<Vec<String>>,
    pub timing: Option<SharedTiming>,
    pub plugin_names: Option<Vec<String>>,
}

pub fn existing_plugin_paths(paths: &RegenPaths, plugin_names: &[String]) -> Vec<PathBuf> {
    plugin_names
        .iter()
        .map(|name| paths.output_root.join(Path::new(name).file_name().unwrap_or(name.as_ref())))
        .collect()
}

pub fn require_existing_plugins(paths: &RegenPaths, plugin_names: &[String], start_phase: ResumePhase) -> Result<(), RegenError> {
    let missing: Vec<String> = existing_plugin_paths(paths, plugin_names)
        .into_iter()
        .filter(|path| !source_vfs::is_file(&path))
        .map(|path| path.display().to_string())
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    Err(RegenError::NotFound(format!(
        "Resume from {} requires existing generated plugin(s): {}",
        start_phase.label(),
        missing.join(", ")
    )))
}

/// The asset-phase selection for `start_phase`: every conversion flag off, then that phase and the
/// asset phases downstream of it on. `lod_mode`, precombines and previs pass through.
pub fn resume_phase_selection(start_phase: ResumePhase, phases: &PhaseSelection) -> Result<PhaseSelection, RegenError> {
    let rank = start_phase
        .asset_rank()
        .ok_or_else(|| RegenError::Invalid(format!("'{}' is not an asset resume phase", start_phase.as_str())))?;
    Ok(PhaseSelection {
        translate_records: false,
        convert_placed_records: false,
        convert_npc_faces: false,
        convert_terrain: false,
        convert_lod: false,
        convert_nifs: rank == 0,
        convert_textures: rank <= 1,
        convert_materials: rank <= 2,
        // "drivers" starts at the same flags as "havok".
        convert_havok: rank <= 4,
        synthesize_drivers: rank <= 4,
        convert_animations: rank <= 5,
        convert_scripts: false,
        copy_sounds: true,
        build_esp: false,
        regenerate_modt: false,
        generate_anim_text_data: false,
        ..phases.clone()
    })
}

pub enum ResumeStep<'a> {
    Full(RegenOptions, FullRegenArgs),
    Post(&'a RegenOptions, ExistingPostArgs<'a>),
    Deploy(Vec<String>, &'a RegenOptions, Option<SharedTiming>),
}

pub fn run_resume_from_phase(
    paths: &RegenPaths,
    options: RegenOptions,
    args: ResumeArgs,
    runner: &Runner,
    backend: &dyn RegenBackend,
) -> Result<RegenResult, RegenError> {
    run_resume_with(paths, options, args, runner, &|step| match step {
        ResumeStep::Full(options, args) => run_full_regen(paths, options, args, runner, backend),
        ResumeStep::Post(options, args) => run_existing_post_phases(paths, options, &args, runner, backend),
        // No runner: the resume deploy logs no "Scanning ... for BA2 packing" line.
        ResumeStep::Deploy(plugin_names, options, timing) => {
            deploy_existing(paths, Some(plugin_names), options.update_runtime_ini, Some(options), timing, None, backend)
        }
    })
}

pub fn run_resume_with(
    paths: &RegenPaths,
    options: RegenOptions,
    args: ResumeArgs,
    runner: &Runner,
    run: &dyn Fn(ResumeStep<'_>) -> Result<RegenResult, RegenError>,
) -> Result<RegenResult, RegenError> {
    paths.validate_source_destinations()?;
    let phase = args.start_phase;
    let pair = args.pair.unwrap_or_else(|| get_pair(DEFAULT_PAIR_ID));
    let plugin_names = args
        .plugin_names
        .clone()
        .unwrap_or_else(|| pair.source_plugins.iter().map(|name| (*name).to_owned()).collect());
    let full_rebuild = phase.is_full_rebuild();
    if !full_rebuild {
        require_existing_plugins(paths, &plugin_names, phase)?;
    }
    let full_args = |phases: PhaseSelection| FullRegenArgs {
        pair: Some(pair),
        phases,
        lod_settings: args.lod_settings.clone(),
        lod_worldspaces: args.lod_worldspaces.clone(),
        timing: args.timing.clone(),
        build_option_overrides: BuildOptionOverrides::default(),
        terrain_graft_esm: None,
    };

    if full_rebuild {
        runner.emit_log(
            LogLevel::Info,
            &format!("{} has no durable pre-build checkpoint; restarting from Translate Records", phase.label()),
        );
        return run(ResumeStep::Full(options, full_args(args.phases.clone())));
    }

    let post_args = |start_phase: ResumePhase| ExistingPostArgs {
        start_phase,
        plugin_names: &plugin_names,
        pair_id: pair.pair_id,
        lod_settings: args.lod_settings.as_ref(),
        lod_worldspaces: args.lod_worldspaces.as_deref(),
        timing: args.timing.clone(),
    };

    if phase.asset_rank().is_some() {
        let mut selected = resume_phase_selection(phase, &args.phases)?;
        selected.lod_mode = LodMode::None;
        runner.emit_log(
            LogLevel::Info,
            &format!(
                "Resuming conversion from {}; outputs from this phase onward will be overwritten",
                phase.label()
            ),
        );
        let mut asset_options = options.clone();
        asset_options.deploy = false;
        asset_options.lod_mode = LodMode::None;
        asset_options.generate_anim_text_data = false;
        asset_options.write_land_cache = false;
        let asset_result = run(ResumeStep::Full(asset_options, full_args(selected)))?;
        if !options.continue_on_error && (!asset_result.failures.is_empty() || ![0, 3].contains(&asset_result.exit_code)) {
            return Ok(asset_result);
        }
        let mut post = run(ResumeStep::Post(&options, post_args(ResumePhase::Modt)))?;
        post.warnings = [asset_result.warnings, post.warnings].concat();
        if !asset_result.failures.is_empty() {
            post.failures = [asset_result.failures, post.failures].concat();
            if post.exit_code == 0 {
                post.exit_code = 2;
            }
        }
        return Ok(post);
    }

    if phase == ResumePhase::Deploy {
        runner.emit_log(LogLevel::Info, "Resuming Appalachia conversion from Deploy Mod");
        return run(ResumeStep::Deploy(plugin_names, &options, args.timing.clone()));
    }
    run(ResumeStep::Post(&options, post_args(phase)))
}
