//! Rayon's global pool is set once per process from here.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::api::{LodMode, PairId, PapyrusCompiler};
use crate::model::models::{PhaseSelection, PluginPortOptions, TerrainOptions, auto_conversion_worker_count};
use crate::model::upgrade_manifest::load_upgrade_manifest;
use crate::regen::RegenError;
use crate::regen::types::{Ba2Mode, RegenOptions, RegenPaths};

/// Build options a caller sets over the derived ones; `None` keeps the derived value.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildOptionOverrides {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exclude_signatures: Option<BTreeSet<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub papyrus_compiler: Option<PapyrusCompiler>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub convert_precombined_nifs: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disable_nif_collision_memo: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skip_animations: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub validate_collision: Option<bool>,
}

impl BuildOptionOverrides {
    pub fn apply(&self, args: &mut BuildOptionsArgs) {
        if let Some(signatures) = &self.exclude_signatures {
            args.exclude_signatures = signatures.clone();
        }
        if let Some(compiler) = self.papyrus_compiler {
            args.papyrus_compiler = compiler;
        }
        for (value, field) in [
            (self.convert_precombined_nifs, &mut args.convert_precombined_nifs),
            (self.disable_nif_collision_memo, &mut args.disable_nif_collision_memo),
            (self.skip_animations, &mut args.skip_animations),
            (self.validate_collision, &mut args.validate_collision),
        ] {
            if let Some(value) = value {
                *field = value;
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct BuildOptionsArgs {
    pub records_only: bool,
    /// With `records_only`: convert terrain too, and leave precombines and previs off.
    pub records_and_land: bool,
    pub conversion_workers: Option<usize>,
    pub validate_output: bool,
    pub validation_fail_on_error: bool,
    pub fo76_data_dir: Option<PathBuf>,
    pub skip_animations: bool,
    pub reuse_terrain_navmesh: bool,
    pub terrain_graft_esm: Option<PathBuf>,
    pub reuse_precombines_from: Option<PathBuf>,
    /// None uses the default `PhaseSelection`.
    pub phases: Option<PhaseSelection>,
    pub overwrite_existing: bool,
    pub exclude_signatures: BTreeSet<String>,
    pub force_cpu_textures: bool,
    pub pbr_carry: bool,
    pub texture_landscape_mip_flooding: bool,
    pub native_assets: bool,
    pub replace_fo4_materials: bool,
    pub frame_power_armor: bool,
    pub upgrade_fo4_materials: bool,
    pub bake_lighting: bool,
    pub bake_world: bool,
    pub write_lodl: bool,
    pub post_phases_only: Option<Vec<String>>,
    pub post_phases_skip: Vec<String>,
    pub convert_precombined_nifs: bool,
    pub disable_nif_collision_memo: bool,
    pub papyrus_compiler: PapyrusCompiler,
    pub emit_btd4: Option<bool>,
    pub generate_anim_text_data: bool,
    pub anim_text_data_native: bool,
    pub validate_collision: bool,
    pub pair_id: Option<PairId>,
}

impl Default for BuildOptionsArgs {
    fn default() -> Self {
        Self {
            records_only: false,
            records_and_land: false,
            conversion_workers: None,
            validate_output: false,
            validation_fail_on_error: true,
            fo76_data_dir: None,
            skip_animations: false,
            reuse_terrain_navmesh: false,
            terrain_graft_esm: None,
            reuse_precombines_from: None,
            phases: None,
            overwrite_existing: false,
            exclude_signatures: BTreeSet::new(),
            force_cpu_textures: false,
            pbr_carry: false,
            texture_landscape_mip_flooding: false,
            native_assets: false,
            replace_fo4_materials: false,
            frame_power_armor: false,
            upgrade_fo4_materials: false,
            bake_lighting: false,
            bake_world: false,
            write_lodl: false,
            post_phases_only: None,
            post_phases_skip: Vec::new(),
            convert_precombined_nifs: false,
            disable_nif_collision_memo: false,
            papyrus_compiler: PapyrusCompiler::Native,
            emit_btd4: None,
            generate_anim_text_data: false,
            anim_text_data_native: false,
            validate_collision: false,
            pair_id: None,
        }
    }
}

pub fn build_port_options(args: BuildOptionsArgs) -> PluginPortOptions {
    let ps = args.phases.clone().unwrap_or_default();
    let pair = args.pair_id;
    let is_fo76_pair = matches!(pair, None | Some(PairId::Fo76Fo4));
    let terrain = TerrainOptions {
        fo76_data_dir: args.fo76_data_dir.as_ref().map_or_else(String::new, |p| p.to_string_lossy().into_owned()),
        lod_mode: ps.lod_mode,
        emit_btd4: args.emit_btd4.unwrap_or(args.native_assets && is_fo76_pair),
        ..TerrainOptions::default()
    };
    let placed = ps.convert_placed_records;
    let skyrim_or_fnv_pair = matches!(pair, Some(PairId::FnvFo4 | PairId::Fo3Fo4 | PairId::SkyrimSeFo4));
    // fo4:starfield object LOD is the record track's `starfield_object_lod` phase.
    let synthesize_object_lod = (ps.lod_mode == LodMode::Generate && pair != Some(PairId::Fo4Starfield))
        || (skyrim_or_fnv_pair
            && matches!(ps.lod_mode, LodMode::Hybrid | LodMode::HybridAtlas | LodMode::HybridInstanced));

    if args.records_only {
        return PluginPortOptions {
            translate_records: ps.translate_records,
            convert_placed_records: placed,
            convert_terrain: args.reuse_terrain_navmesh || (args.records_and_land && ps.convert_terrain),
            reuse_terrain_navmesh: args.reuse_terrain_navmesh,
            // Stamps without this run's precombined meshes and CSG would point at stale geometry.
            build_precombines: !args.records_and_land,
            generate_previs: !args.records_and_land,
            terrain_graft_esm: args.terrain_graft_esm,
            convert_scripts: ps.convert_scripts,
            build_esp: ps.build_esp,
            validate_output: args.validate_output,
            validation_fail_on_error: args.validation_fail_on_error,
            conversion_workers: args.conversion_workers,
            terrain,
            overwrite_existing: args.overwrite_existing,
            exclude_signatures: args.exclude_signatures,
            force_cpu_textures: args.force_cpu_textures,
            pbr_carry: args.pbr_carry,
            texture_landscape_mip_flooding: args.texture_landscape_mip_flooding,
            native_assets: args.native_assets,
            replace_fo4_materials: args.replace_fo4_materials,
            frame_power_armor: args.frame_power_armor,
            convert_precombined_nifs: args.convert_precombined_nifs,
            disable_nif_collision_memo: args.disable_nif_collision_memo,
            papyrus_compiler: args.papyrus_compiler,
            validate_collision: args.validate_collision,
            ..PluginPortOptions::default()
        };
    }

    PluginPortOptions {
        translate_records: ps.translate_records,
        convert_placed_records: placed,
        convert_npc_faces: ps.convert_npc_faces && (skyrim_or_fnv_pair || pair == Some(PairId::OblivionRemasteredFo4)),
        convert_terrain: ps.convert_terrain,
        reuse_terrain_navmesh: args.reuse_terrain_navmesh,
        terrain_graft_esm: args.terrain_graft_esm,
        reuse_precombines_from: args.reuse_precombines_from,
        convert_nifs: ps.convert_nifs,
        synthesize_object_lod,
        convert_textures: ps.convert_textures,
        convert_materials: ps.convert_materials,
        convert_havok: ps.convert_havok,
        synthesize_drivers: ps.synthesize_drivers,
        convert_animations: ps.convert_animations && !args.skip_animations,
        generate_anim_text_data: args.generate_anim_text_data,
        anim_text_data_native: args.anim_text_data_native,
        validate_collision: args.validate_collision,
        convert_scripts: ps.convert_scripts,
        copy_sounds: ps.copy_sounds,
        build_esp: ps.build_esp,
        validate_output: args.validate_output,
        validation_fail_on_error: args.validation_fail_on_error,
        conversion_workers: args.conversion_workers,
        terrain,
        overwrite_existing: args.overwrite_existing,
        exclude_signatures: args.exclude_signatures,
        force_cpu_textures: args.force_cpu_textures,
        pbr_carry: args.pbr_carry,
        texture_landscape_mip_flooding: args.texture_landscape_mip_flooding,
        native_assets: args.native_assets,
        replace_fo4_materials: args.replace_fo4_materials,
        frame_power_armor: args.frame_power_armor,
        upgrade_fo4_materials: args.upgrade_fo4_materials,
        bake_lighting: args.bake_lighting,
        bake_world: args.bake_world,
        write_lodl: args.write_lodl,
        post_phases_only: args.post_phases_only,
        post_phases_skip: args.post_phases_skip,
        convert_precombined_nifs: args.convert_precombined_nifs,
        disable_nif_collision_memo: args.disable_nif_collision_memo,
        papyrus_compiler: args.papyrus_compiler,
        build_precombines: ps.build_precombines,
        generate_previs: ps.generate_previs,
        ..PluginPortOptions::default()
    }
}

pub fn should_register_runtime_archives(options: &RegenOptions) -> bool {
    options.ba2_mode == Ba2Mode::Expanded && !options.deploy_loose
}

pub fn invariant_worker_count_with_cpus(conversion_workers: Option<usize>, cpu_count: Option<usize>) -> usize {
    let workers = conversion_workers.unwrap_or_else(|| cpu_count.filter(|&n| n > 0).unwrap_or(2) / 2);
    workers.clamp(1, 16)
}

pub fn invariant_worker_count(conversion_workers: Option<usize>) -> usize {
    let cpus = std::thread::available_parallelism().ok().map(|n| n.get());
    invariant_worker_count_with_cpus(conversion_workers, cpus)
}

pub fn effective_conversion_workers_with(conversion_workers: Option<usize>, auto: impl FnOnce() -> usize) -> usize {
    conversion_workers.unwrap_or_else(auto)
}

pub fn effective_conversion_workers(conversion_workers: Option<usize>) -> usize {
    effective_conversion_workers_with(conversion_workers, auto_conversion_worker_count)
}

/// The tool-binary dir: explicit when set, else `<output_root>/../../resource`.
pub fn effective_resource_dir(paths: &RegenPaths) -> PathBuf {
    if let Some(dir) = &paths.resource_dir {
        return dir.clone();
    }
    let project_root = paths.output_root.parent().and_then(Path::parent).unwrap_or(Path::new(""));
    project_root.join("resource")
}

/// The TES4 SNAM version: an explicit `mod_version`, else the manifest's `current` when a manifest
/// is configured and present, else None (SNAM stays untouched).
pub fn resolve_stamp_version(options: &RegenOptions) -> Result<Option<String>, RegenError> {
    if let Some(version) = options.mod_version.as_deref().filter(|v| !v.is_empty()) {
        return Ok(Some(version.to_owned()));
    }
    if let Some(manifest) = options.upgrade_manifest_path.as_deref().filter(|p| source_vfs::is_file(&p)) {
        let parsed = load_upgrade_manifest(manifest).map_err(|err| RegenError::Invalid(err.to_string()))?;
        return Ok(Some(parsed.current));
    }
    Ok(None)
}
