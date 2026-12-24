//! The CLI (`cli.rs`) and the BACUP UI (`real_driver`) both build a [`RunRequest`] and call [`RegenConfig::new`]; the
//! options, phases and overrides policy lives only here.

use std::collections::BTreeSet;
use std::path::PathBuf;

use serde_json::Value;

use crate::api::{DriverError, LodMode, PairId, PapyrusCompiler, RunMode, RunRequest};
use crate::model::models::PhaseSelection;
pub use crate::model::models::auto_conversion_worker_count as default_workers;
use crate::model::source_pairs::{
    SourcePair, get_pair, required_exclude_signatures,
};
use crate::model::upgrade_manifest::bundled_upgrade_manifest;
use crate::regen::types::UNLIMITED_ARCHIVE_MAX_BYTES;
use crate::regen::{Ba2Mode, BuildOptionOverrides, FullRegenArgs, RegenOptions, RegenPaths, RegenResources};

const UPGRADE_MANIFEST_IN_RESOURCES: &str = "conversion/upgrade_manifest.yaml";
const EXPANDED_ARCHIVE_GB: f64 = 16.0;
pub const RECORDS_AND_LAND_ALONE: &str = "--records-and-land is a full-mode run on its own: it cannot be combined with \
    --records-only, --re-use-land, --write-land-cache, deploy, upgrade, archive streaming or another partial mode";

#[derive(Clone, Debug, PartialEq)]
pub struct RegenConfig {
    pub mode: RunMode,
    pub pair: &'static SourcePair,
    pub paths: RegenPaths,
    /// Already adjusted for `mode` (deploy off for scripts/pack-only, the mode's LOD mode, ...).
    pub options: RegenOptions,
    pub phases: PhaseSelection,
    pub overrides: BuildOptionOverrides,
    pub lod_settings: Option<Value>,
    pub plugin_names: Vec<String>,
    /// The request's workers, else the RAM-aware recommendation.
    pub workers: usize,
    pub papyrus_compiler: PapyrusCompiler,
    pub clear_assets: bool,
}

impl RegenConfig {
    /// `lod_settings` is loaded by the caller when [`RegenConfig::needs_lod_settings`] says so.
    pub fn new(request: &RunRequest, paths: RegenPaths, lod_settings: Option<Value>) -> Result<Self, DriverError> {
        let pair = get_pair(request.pair);
        let mut options = regen_options(request)?;
        if request.mode == RunMode::NifsOnly {
            if request.pair != PairId::Fo76Fo4 {
                return Err(DriverError::InvalidRequest("--nifs-only supports fo76:fo4".into()));
            }
            options.nif_record_inputs = Some(paths.output_root.join(crate::unified::nif_record_inputs::RELATIVE_PATH));
        }
        Ok(Self {
            mode: request.mode,
            pair,
            paths,
            workers: options.workers.unwrap_or_else(default_workers),
            options,
            phases: phase_selection(request),
            overrides: build_option_overrides(request),
            lod_settings,
            plugin_names: vec![match &request.user_mod {
                Some(user_mod) => user_mod.plugin.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                None => pair.output_plugin_name().to_owned(),
            }],
            papyrus_compiler: request.papyrus_compiler,
            clear_assets: request.clear_assets,
        })
    }

    pub fn needs_lod_settings(request: &RunRequest) -> bool {
        // fo4:starfield object LOD is the record-track `starfield_object_lod` phase, not lodgen.
        // London's decouple run generates no LOD: London ships its own.
        if matches!(request.pair, PairId::Fo4Starfield | PairId::FolonFo4) {
            return false;
        }
        match request.mode {
            RunMode::LodOnly => true,
            RunMode::Full | RunMode::Upgrade | RunMode::ResumeFrom(_) => effective_lod_mode(request).is_generated(),
            _ => false,
        }
    }

    pub fn full_args(&self) -> FullRegenArgs {
        FullRegenArgs {
            pair: Some(self.pair),
            phases: self.phases.clone(),
            lod_settings: self.lod_settings.clone(),
            lod_worldspaces: None,
            timing: None,
            build_option_overrides: self.overrides.clone(),
            terrain_graft_esm: None,
        }
    }
}

/// The request's LOD mode, else the pair default: `hybrid-atlas` consumes FO76 BTO tiles, every
/// other pair generates from records.
pub fn effective_lod_mode(request: &RunRequest) -> LodMode {
    request.lod_mode.unwrap_or(if request.pair == PairId::Fo76Fo4 { LodMode::HybridAtlas } else { LodMode::Generate })
}

/// The shipped upgrade manifest: beside the exe when packaged, else the checkout.
pub fn upgrade_manifest_path() -> Result<PathBuf, DriverError> {
    let resources = RegenResources::active().map_err(|error| DriverError::Other(error.to_string()))?;
    Ok(resources.bacup_resources.join(UPGRADE_MANIFEST_IN_RESOURCES))
}

fn archive_max_bytes(request: &RunRequest, standard_archives: bool) -> Result<u64, DriverError> {
    match request.archive_max_size_gb {
        Some(gb) => mk_build::archive_plan::gib_to_bytes(gb).map_err(|e| DriverError::InvalidRequest(e.to_string())),
        None if standard_archives => Ok(UNLIMITED_ARCHIVE_MAX_BYTES),
        None => mk_build::archive_plan::gib_to_bytes(EXPANDED_ARCHIVE_GB)
            .map_err(|e| DriverError::InvalidRequest(e.to_string())),
    }
}

pub fn regen_options(request: &RunRequest) -> Result<RegenOptions, DriverError> {
    if (request.ba2_lz4 || request.ba2_faster_archives)
        && (request.stream_archives || request.deploy_loose || request.pair == PairId::Fo4Starfield)
    {
        return Err(DriverError::InvalidRequest("LZ4 requires packed Fallout 4 archives without archive streaming".into()));
    }
    if request.ba2_lz4 && request.ba2_faster_archives {
        return Err(DriverError::InvalidRequest("Pick one BA2 compression: Starfield LZ4 or Faster Archives".into()));
    }
    if request.records_and_land
        && (request.mode != RunMode::Full
            || request.records_only
            || request.re_use_land
            || request.write_land_cache
            || request.deploy
            || request.deploy_to_mo2.is_some()
            || request.stream_archives)
    {
        return Err(DriverError::InvalidRequest(RECORDS_AND_LAND_ALONE.into()));
    }
    let standard_archives = !request.deploy_loose && !request.expanded_archives;
    let upgrade = request.mode == RunMode::Upgrade;
    let mod_version = request
        .upgrade
        .mod_version
        .clone()
        .or_else(|| bundled_upgrade_manifest().ok().map(|manifest| manifest.current));
    let lod_mode = match request.mode {
        RunMode::PrevisOnly | RunMode::ScriptsOnly | RunMode::AssetsOnly | RunMode::UpgradeMaterialsOnly | RunMode::PackOnly => {
            LodMode::None
        }
        _ => effective_lod_mode(request),
    };

    let options = RegenOptions {
        deploy: (request.deploy || request.deploy_to_mo2.is_some())
            && !matches!(request.mode, RunMode::ScriptsOnly | RunMode::PackOnly),
        ba2_mode: if standard_archives { Ba2Mode::Packed } else { Ba2Mode::Expanded },
        archive_max_bytes: archive_max_bytes(request, standard_archives)?,
        ba2_compression_level: request.ba2_compression_level,
        ba2_lz4: request.ba2_lz4,
        ba2_faster_archives: request.ba2_faster_archives,
        deploy_loose: request.deploy_loose,
        workers: request.workers.filter(|&n| n > 0).map(|n| n as usize),
        asset_workers: request.asset_workers.filter(|&n| n > 0).map(|n| n as usize),
        serialize_tracks: request.serialize_tracks,
        lod_mode,
        pbr_carry: request.pbr_carry,
        texture_landscape_mip_flooding: request.texture_landscape_mip_flooding,
        native_assets: request.native_assets,
        replace_fo4_materials: request.replace_fo4_materials,
        frame_power_armor: request.frame_power_armor,
        upgrade_fo4_materials: request.upgrade_fo4_materials,
        bake_lighting: request.bake_lighting,
        bake_world: request.bake_world,
        write_lodl: request.write_lodl,
        re_use_land: request.re_use_land,
        write_land_cache: request.write_land_cache,
        records_only: request.records_only,
        records_and_land: request.records_and_land,
        carry_interior_previs: request.carry_interior_previs,
        fail_on_duplicate_form_ids: request.fail_on_duplicate_form_ids,
        interior_cdx_only: request.interior_cdx_only,
        previs_gpu: request.previs_gpu,
        fo4_faces: request.fo4_faces,
        fo76_menu_video: request.fo76_menu_video.clone(),
        build_precombines: request.build_precombines,
        generate_previs: request.generate_previs,
        emit_btd4: Some(request.emit_btd4.unwrap_or(request.pair == PairId::Fo76Fo4)),
        lod_terrain_btd: request.dense_land(),
        generate_anim_text_data: request.generate_anim_text_data && request.mode != RunMode::PrevisOnly,
        anim_text_data_native: request.anim_text_data_native,
        validate_collision: request.validate_collision,
        validate_output: request.validate_output,
        validation_warn_only: request.validation_warn_only,
        max_asset_failures: request.max_asset_failures.and_then(|n| u32::try_from(n).ok()),
        continue_on_error: request.continue_on_error,
        max_seconds: request.max_seconds,
        deep_invariants: request.deep_invariants,
        export_yaml: request.export_yaml,
        cpu_textures: request.cpu_textures,
        asset_cache: regen_core::CacheMode::from_flags(request.cache, request.verify_cache),
        remove_stale_outputs: request.remove_stale_outputs,
        memory_report: request.memory_report,
        direct_deploy_archives: !request.deploy_loose,
        stream_archives: request.stream_archives && !upgrade,
        delete_while_packing: request.delete_while_packing,
        source_archives: request.source_archives,
        // Starfield reads no Fallout4Custom.ini: never edit one for fo4:starfield.
        update_runtime_ini: request.pair != PairId::Fo4Starfield && (!request.expanded_archives || request.deploy_loose || request.install.add_archives_to_ini),
        upgrade,
        hydrate_upgrade_from_deployed: upgrade,
        mod_version,
        upgrade_from: request.upgrade.from_version.clone(),
        upgrade_manifest_path: upgrade
            .then(|| request.upgrade.manifest_path.clone().map_or_else(upgrade_manifest_path, Ok))
            .transpose()?,
        ..RegenOptions::default()
    };
    if request.mode == RunMode::NifsOnly {
        return Ok(RegenOptions {
            post_phases_only: Some(Vec::new()),
            export_yaml: false,
            ..super::assets_only::assets_only_options(options)
        });
    }
    Ok(options)
}

pub fn phase_selection(request: &RunRequest) -> PhaseSelection {
    if request.mode == RunMode::NifsOnly {
        return PhaseSelection { convert_nifs: true, ..super::assets_only::no_phases() };
    }
    let t = &request.phases;
    PhaseSelection {
        convert_npc_faces: t.convert_npc_faces,
        convert_nifs: t.convert_nifs,
        convert_lod: t.convert_lod,
        convert_textures: t.convert_textures,
        convert_materials: t.convert_materials,
        convert_havok: t.convert_havok,
        synthesize_drivers: t.synthesize_drivers,
        convert_animations: t.convert_animations,
        convert_scripts: t.convert_scripts,
        copy_sounds: t.copy_sounds,
        build_esp: t.build_esp,
        lod_mode: effective_lod_mode(request),
        ..PhaseSelection::default()
    }
}

/// Only values that differ from the derived build option are set: `apply` keeps the derived value
/// for an unset one, so setting a default would be the same run spelled differently.
pub fn build_option_overrides(request: &RunRequest) -> BuildOptionOverrides {
    let exclude: BTreeSet<String> = required_exclude_signatures(request.pair).into_iter().map(str::to_owned).collect();
    let on = |flag: bool| flag.then_some(true);
    BuildOptionOverrides {
        exclude_signatures: (!exclude.is_empty()).then_some(exclude),
        papyrus_compiler: (request.papyrus_compiler != PapyrusCompiler::Native).then_some(request.papyrus_compiler),
        convert_precombined_nifs: on(request.convert_precombined_nifs),
        disable_nif_collision_memo: on(request.disable_nif_collision_memo),
        ..BuildOptionOverrides::default()
    }
}
