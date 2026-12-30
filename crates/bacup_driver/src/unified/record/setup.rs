use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use conversion_native::asset_collection::discover_legacy_music_json;
use conversion_native::source_inventory::SourceAssetInventory;
use conversion_native::full_plugin::{AssetPhaseFlags, WarningPolicy};
use conversion_native::legacy_pack_preflight as native_legacy;
use conversion_native::game::Game;
use conversion_native::run::{LegacyMusicTrackRow, RunConfig, TargetRecordPreflightRow};
use conversion_native::target_assets::TargetAssetHandle;
use conversion_native::target_preflight::{
    build_asset_index, build_record_preflight, relocation_namespace, relocation_roots, required_masters,
};
use esp_authoring_core::plugin_runtime::{
    plugin_handle_close_native, plugin_handle_load_index_native, plugin_handle_master_names_no_py,
};
use serde_json::{Value, json};

use crate::api::{LogLevel, PairId};
use crate::model::models::{ConversionContext, ConversionSummary, PluginPortOptions, PluginPortRequest};
use crate::model::source_pairs::{
    STARFIELD_EXCLUDE_SIGNATURES, creature_corpus_policy_payload,
};
use crate::record::translation_map_data::material_overrides_from_yaml;
use crate::system::target_assets::TargetAssetStore;
use crate::system::target_masters::{
    MasterSearch, resolve_official_target_master_paths, resolve_required_target_master_path,
    resolve_target_master_plugin_paths,
};
use crate::unified::context::{TargetAssetPreflight, TargetPreflightInfo, UnifiedCtx};
use crate::unified::error::{UnifiedError, UnifiedResult};
use crate::unified::events::Runner;
use crate::unified::sources::{resolved_mod_root, source_archive_dirs};
use crate::util::timing_report::TimingReport;

const PLACED_RECORD_SIGNATURES: [&str; 9] = ["REFR", "ACHR", "PHZD", "PGRE", "PMIS", "PARW", "PBAR", "PBEA", "PCON"];

pub fn plugin_name(source_plugin: &Path) -> String {
    source_plugin.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn output_plugin_name(request: &PluginPortRequest, source_name: &str) -> String {
    request.output_plugin_name.as_deref().unwrap_or(source_name).to_owned()
}

pub fn is_target_master(name: &str) -> bool {
    let lowered = name.to_lowercase();
    lowered == "fallout4.esm" || lowered.starts_with("dlc") || lowered.starts_with("cc")
}

/// The plugin name, then its stem or `.esm`/`.esp` forms, deduplicated case-insensitively in first-seen order.
pub fn source_name_candidates(plugin_name: &str) -> Vec<String> {
    let path = Path::new(plugin_name);
    let mut candidates = vec![plugin_name.to_string()];
    match path.extension() {
        Some(_) => candidates.extend(path.file_stem().map(|s| s.to_string_lossy().into_owned())),
        None => candidates.extend([format!("{plugin_name}.esm"), format!("{plugin_name}.esp")]),
    }
    let mut seen = BTreeSet::new();
    candidates.retain(|candidate| seen.insert(candidate.to_lowercase()));
    candidates
}

/// Direct-ESP builds start from an empty authoring tree.
pub fn clean_stale_authoring_for_direct_esp(mod_path: &Path) -> io::Result<()> {
    let yaml_dir = mod_path.join("yaml");
    let records_dir = yaml_dir.join("records");
    if source_vfs::exists(&records_dir) {
        crate::util::named_fs::remove_dir_all(&records_dir)?;
    }
    let plugin_yaml = yaml_dir.join("plugin.yaml");
    if source_vfs::exists(&plugin_yaml) {
        crate::util::named_fs::remove_file(&plugin_yaml)?;
    }
    std::fs::create_dir_all(&yaml_dir)
}

pub fn emit_authoring_yaml_for_build(ctx: &ConversionContext, runner: &Runner) -> bool {
    if ctx.emit_authoring_yaml && ctx.is_whole_plugin {
        runner.emit_log(LogLevel::Info, "whole-plugin build: skipping authoring YAML export");
        return false;
    }
    ctx.emit_authoring_yaml
}

/// Prior-handle source for the terrain graft: the deployed ESM in upgrade mode, else the run-local `.regen_land_cache.esm`.
pub fn terrain_graft_source(opts: &PluginPortOptions, mod_path: &Path) -> PathBuf {
    opts.terrain_graft_esm.clone().unwrap_or_else(|| mod_path.join(".regen_land_cache.esm"))
}

pub fn resolve_source_strings_dir(source_plugin: &Path, configured_roots: &[Option<&Path>]) -> Option<PathBuf> {
    let mut candidates = vec![source_plugin.parent().unwrap_or(Path::new("")).join("Strings")];
    for root in configured_roots.iter().flatten().filter(|root| !root.as_os_str().is_empty()) {
        let is_strings = root.file_name().is_some_and(|name| name.to_string_lossy().to_lowercase() == "strings");
        candidates.push(if is_strings { root.to_path_buf() } else { root.join("Strings") });
    }
    candidates.into_iter().find(|candidate| source_vfs::is_dir(&candidate))
}

/// The native save names localized-strings files after the output stem, so saving through a temp
/// path leaves `Strings/<temp stem>_<lang>.*` orphans that the rename never moves.
pub fn cleanup_temp_save_strings(temp_plugin_path: &Path) {
    let Some(parent) = temp_plugin_path.parent() else { return };
    let strings_dir = parent.join("Strings");
    let Some(stem) = temp_plugin_path.file_stem().map(|s| format!("{}_", s.to_string_lossy().to_lowercase())) else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(strings_dir) else { return };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().to_lowercase().starts_with(&stem) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

pub fn has_asset_phases(opts: &PluginPortOptions) -> bool {
    opts.convert_nifs
        || opts.convert_textures
        || opts.convert_materials
        || opts.convert_havok
        || opts.convert_animations
        || opts.copy_sounds
}

/// Placed-record signatures (when placed conversion is off) plus the excluded ones, sorted.
pub fn skip_record_signatures_payload(convert_placed_records: bool, exclude_signatures: &BTreeSet<String>) -> Vec<String> {
    let mut signatures: BTreeSet<String> = BTreeSet::new();
    if !convert_placed_records {
        signatures.extend(PLACED_RECORD_SIGNATURES.iter().map(|s| s.to_string()));
    }
    signatures.extend(exclude_signatures.iter().map(|s| s.to_uppercase()));
    signatures.into_iter().collect()
}

/// True only for whole-plugin FO76 -> FO4 worldspace runs, where the cell-slice copy re-inserts
/// placed children after the fixups (pairs the deferral with `repair_placed_child_refs`).
pub fn defers_placed_child_ref_class(request: &PluginPortRequest, ctx: &ConversionContext) -> bool {
    request.options.translate_records
        && request.options.convert_terrain
        && ctx.is_whole_plugin
        && request.source_game == Game::Fo76
        && request.target_game == Game::Fo4
}

fn pair_id_of(request: &PluginPortRequest) -> Option<PairId> {
    match (request.source_game, request.target_game) {
        (Game::Fnv, Game::Fo4) => Some(PairId::FnvFo4),
        (Game::Fo3, Game::Fo4) => Some(PairId::Fo3Fo4),
        (Game::SkyrimSe, Game::Fo4) => Some(PairId::SkyrimSeFo4),
        (Game::Oblivion, Game::Fo4) => Some(PairId::OblivionRemasteredFo4),
        _ => None,
    }
}

/// Folds `addon_node_index_remap` decisions (`message` = `"old->new"`) into the NIF phase's map.
pub fn merge_addon_index_map(ctx: &mut ConversionContext, decisions: &[Value]) {
    for decision in decisions {
        if decision.get("kind").and_then(Value::as_str) != Some("addon_node_index_remap") {
            continue;
        }
        let Some(message) = decision.get("message").and_then(Value::as_str) else { continue };
        let Some((old, new)) = message.split_once("->") else { continue };
        if let (Ok(old), Ok(new)) = (old.trim().parse::<i64>(), new.trim().parse::<i64>()) {
            ctx.addon_index_map.insert(old, new);
        }
    }
}

/// Empty when the file is missing or unreadable.
pub fn read_master_chain(source_plugin: &Path, game: &str) -> Vec<String> {
    if !source_vfs::is_file(&source_plugin) {
        return Vec::new();
    }
    let loaded = plugin_handle_load_index_native(&source_plugin.to_string_lossy(), Some(game), None, None);
    let handle = match loaded {
        Ok(handle) => handle,
        Err(error) => {
            log::debug!("Could not read native master chain for {}: {error}", source_plugin.display());
            return Vec::new();
        }
    };
    let masters = plugin_handle_master_names_no_py(handle).unwrap_or_default();
    plugin_handle_close_native(handle);
    masters
}

pub fn topo_sort_with(plugins: &[PathBuf], runner: &Runner, read_masters: impl Fn(&Path) -> Vec<String>) -> Vec<PathBuf> {
    let names: Vec<String> = plugins.iter().map(|path| plugin_name(path)).collect();
    let mut path_by_name: BTreeMap<&str, &PathBuf> = BTreeMap::new();
    let mut alias_to_name: HashMap<String, &str> = HashMap::new();
    for (path, name) in plugins.iter().zip(&names) {
        path_by_name.insert(name, path);
        for alias in source_name_candidates(name) {
            alias_to_name.insert(alias, name);
        }
    }
    // First occurrence of each name keeps its position; a repeated name adopts the later path.
    let mut order: Vec<&str> = Vec::new();
    for name in &names {
        if !order.contains(&name.as_str()) {
            order.push(name);
        }
    }
    let masters_by_name: HashMap<&str, Vec<String>> = plugins
        .iter()
        .zip(&names)
        .map(|(path, name)| {
            let masters = read_masters(path)
                .into_iter()
                .map(|master| alias_to_name.get(&master).map_or(master, |canonical| (*canonical).to_string()))
                .collect();
            (name.as_str(), masters)
        })
        .collect();

    for name in &order {
        for master in &masters_by_name[name] {
            if !path_by_name.contains_key(master.as_str()) && !is_target_master(master) {
                runner.emit_log(
                    LogLevel::Warn,
                    &format!(
                        "{name} requires master {master} which is not selected; cross-plugin references may fall back to vanilla-by-EID lookup"
                    ),
                );
            }
        }
    }

    fn visit<'a>(
        name: &'a str,
        masters_by_name: &'a HashMap<&str, Vec<String>>,
        path_by_name: &BTreeMap<&'a str, &PathBuf>,
        visiting: &mut BTreeSet<&'a str>,
        visited: &mut BTreeSet<&'a str>,
        ordered: &mut Vec<&'a str>,
    ) {
        if visited.contains(name) || visiting.contains(name) {
            return;
        }
        visiting.insert(name);
        for master in masters_by_name.get(name).into_iter().flatten() {
            if let Some((key, _)) = path_by_name.get_key_value(master.as_str()) {
                visit(key, masters_by_name, path_by_name, visiting, visited, ordered);
            }
        }
        visiting.remove(name);
        visited.insert(name);
        ordered.push(name);
    }

    let (mut visiting, mut visited, mut ordered) = (BTreeSet::new(), BTreeSet::new(), Vec::new());
    for name in &names {
        visit(name, &masters_by_name, &path_by_name, &mut visiting, &mut visited, &mut ordered);
    }
    ordered.into_iter().map(|name| path_by_name[name].clone()).collect()
}

pub fn topo_sort(plugins: &[PathBuf], source_game: &str, runner: &Runner) -> Vec<PathBuf> {
    topo_sort_with(plugins, runner, |path| read_master_chain(path, source_game))
}

/// Explicit target masters plus every master the pair requires (`required_masters`: XDI for dialogue menus).
pub fn conversion_target_master_inputs(request: &PluginPortRequest) -> UnifiedResult<Vec<PathBuf>> {
    let mut paths = request.target_master_paths.clone();
    let required = required_masters(request.source_game.as_str(), request.target_game.as_str(), request.options.translate_records);
    for (master_name, error_message) in required {
        let search = MasterSearch {
            target_master_paths: &paths,
            target_data_dir: request.target_data_dir.as_deref(),
            target_extracted_dir: None,
            official_allowlist: &[],
        };
        let found = resolve_required_target_master_path(&master_name, &search)
            .map_err(|_| UnifiedError::Io(io::Error::new(io::ErrorKind::NotFound, error_message)))?;
        let key = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()).to_string_lossy().to_lowercase();
        let known: BTreeSet<String> = paths.iter().filter(|p| source_vfs::is_file(&p)).map(|p| key(p)).collect();
        if !known.contains(&key(&found)) {
            // Ahead of a converted master (a user mod's FNV.esm, itself mastered on XDI.esm): its records keep
            // their FormIDs in the output only when its own masters come first, in its order.
            let converted = paths.iter().position(|path| {
                path.file_name().is_some_and(|name| request.converted_masters.iter().any(|m| name.to_string_lossy().eq_ignore_ascii_case(m)))
            });
            paths.insert(converted.unwrap_or(paths.len()), found);
        }
    }
    Ok(paths)
}

pub struct NativeTargetAssetStore(pub TargetAssetHandle);

impl TargetAssetStore for NativeTargetAssetStore {
    fn has_asset(&self, path: &str) -> bool {
        self.0.has_asset(path)
    }
    fn has_asset_for_type(&self, path: &str, asset_type: &str) -> bool {
        self.0.has_asset_for_type(path, asset_type)
    }
    fn list_assets(&self, prefix: &str, suffix: &str) -> Vec<String> {
        self.0.list_assets(prefix, suffix)
    }
    fn dependency_closure(&self, paths: &[String]) -> Vec<String> {
        self.0.dependency_closure(paths.to_vec())
    }
    fn resolve(&self, path: &str) -> Option<PathBuf> {
        self.0.resolve(path)
    }
    fn data_root(&self) -> PathBuf {
        self.0.data_root()
    }
    fn archive_paths(&self) -> Vec<PathBuf> {
        self.0.archive_paths()
    }
    fn asset_count(&self) -> u64 {
        self.0.asset_count() as u64
    }
    fn warnings(&self) -> Vec<String> {
        self.0.warnings()
    }
    fn stats(&self) -> BTreeMap<String, u64> {
        self.0.stats().into_iter().collect()
    }
    fn open_timings(&self) -> BTreeMap<String, f64> {
        self.0.open_timings()
    }
}

pub fn index_target_assets(
    roots: &[PathBuf],
    workers: usize,
    store: Option<Arc<dyn TargetAssetStore + Send + Sync>>,
) -> UnifiedResult<TargetAssetPreflight> {
    let workers = workers.max(1);
    if let Some(store) = store {
        return Ok(TargetAssetPreflight::from_store(store, workers));
    }
    let roots: Vec<String> =
        roots.iter().filter(|root| !root.as_os_str().is_empty()).map(|root| root.to_string_lossy().into_owned()).collect();
    let index = build_asset_index(&roots, workers).map_err(|error| UnifiedError::Native(error.to_string()))?;
    Ok(TargetAssetPreflight::from_files(index))
}

pub fn build_target_record_preflight(
    target_game: &str,
    target_master_paths: &[PathBuf],
    target_data_dir: Option<&Path>,
) -> UnifiedResult<TargetPreflightInfo> {
    let search = MasterSearch { target_master_paths, target_data_dir, target_extracted_dir: None, official_allowlist: &[] };
    let (paths, missing) = resolve_official_target_master_paths(target_game, &search);
    let path_text: Vec<String> = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    let native = build_record_preflight(target_game, &path_text).map_err(|error| UnifiedError::Native(error.to_string()))?;
    Ok(TargetPreflightInfo {
        rows: native.rows,
        master_names: paths.iter().map(|p| plugin_name(p)).collect(),
        missing_masters: missing,
        warnings: native.warnings,
    })
}

/// Embedded `material_overrides` table of `<source>_to_<target>.yaml`.
pub fn load_translation_map_overrides(source_game: &str, target_game: &str) -> serde_json::Map<String, Value> {
    use conversion_native::embedded as maps;
    let yaml = match (source_game, target_game) {
        // Both legacy Fallout games share one map (the translate stage's `LEGACY_FALLOUT`).
        ("fnv" | "fo3", "fo4") => maps::FNV_TO_FO4,
        ("fo4", "skyrimse") => maps::FO4_TO_SKYRIMSE,
        ("fo4", "starfield") => maps::FO4_TO_STARFIELD,
        ("fo76", "fnv") => maps::FO76_TO_FNV,
        ("fo76", "fo4") => maps::FO76_TO_FO4,
        ("fo76", "skyrimse") => maps::FO76_TO_SKYRIMSE,
        ("skyrimse", "fo4") => maps::SKYRIMSE_TO_FO4,
        ("starfield", "fo4") => maps::STARFIELD_TO_FO4,
        _ => return serde_json::Map::new(),
    };
    material_overrides_from_yaml(yaml)
}

fn elapsed_text(started_at: Instant) -> String {
    format!("{:.3}s", started_at.elapsed().as_secs_f64())
}

fn python_float_map(timings: &BTreeMap<String, f64>) -> String {
    let body: Vec<String> = timings.iter().map(|(key, value)| format!("'{key}': {value:?}")).collect();
    format!("{{{}}}", body.join(", "))
}

fn nonempty(path: &Option<PathBuf>) -> Option<PathBuf> {
    path.clone().filter(|p| !p.as_os_str().is_empty())
}

pub fn build_context(request: &PluginPortRequest, runner: &Runner) -> UnifiedResult<UnifiedCtx> {
    let source_plugin = request
        .source_plugins
        .first()
        .ok_or_else(|| UnifiedError::Invalid("request has no source plugins".into()))?;
    build_context_for(request, source_plugin, &plugin_name(source_plugin), &resolved_mod_root(request)?, runner)
}

pub fn build_context_for(
    request: &PluginPortRequest,
    source_plugin: &Path,
    plugin_name: &str,
    mod_path: &Path,
    runner: &Runner,
) -> UnifiedResult<UnifiedCtx> {
    let opts = &request.options;
    let timing = request.timing.clone().unwrap_or_else(|| std::sync::Arc::new(std::sync::Mutex::new(TimingReport::new())));
    let record_setup_timing = |name: &str, started_at: Instant, fields: &[(&str, Value)]| {
        let mut all = vec![("plugin", json!(plugin_name))];
        all.extend(fields.iter().map(|(k, v)| (*k, v.clone())));
        timing.lock().unwrap_or_else(|e| e.into_inner()).record(name, started_at.elapsed().as_secs_f64(), &all);
    };

    let started = Instant::now();
    let target_master_paths = conversion_target_master_inputs(request)?;
    record_setup_timing("setup_master_inputs", started, &[]);

    let started = Instant::now();
    let material_overrides = load_translation_map_overrides(request.source_game.as_str(), request.target_game.as_str());
    record_setup_timing("setup_translation_maps", started, &[]);

    let mut target_extracted_dir = request.target_extracted_dir.clone();
    let mut target_asset_store: Option<Arc<dyn TargetAssetStore + Send + Sync>> = None;
    if matches!(request.target_game, Game::Fo4 | Game::Starfield)
        && let Some(data_dir) = request.target_data_dir.as_deref()
    {
        let started = Instant::now();
        let root = conversion_native::target_assets::mount_root(target_extracted_dir.as_deref(), data_dir);
        let handle = TargetAssetHandle::open(data_dir, &root).map_err(|error| UnifiedError::Native(error.to_string()))?;
        let store_timings = handle.open_timings();
        record_setup_timing("setup_target_asset_store", started, &[("components", json!(store_timings))]);
        runner.emit_log(LogLevel::Info, &format!("Target asset store timings: {}", python_float_map(&store_timings)));
        target_extracted_dir = Some(root);
        target_asset_store = Some(Arc::new(NativeTargetAssetStore(handle)));
    }

    let mut target_asset_index = None;
    if has_asset_phases(opts) {
        let roots: Vec<PathBuf> = request.target_extracted_dir.iter().cloned().collect();
        let workers = opts.conversion_workers.filter(|w| *w > 0).unwrap_or(1);
        let started = Instant::now();
        let listed: Vec<String> = roots.iter().map(|root| root.display().to_string()).collect();
        runner.emit_log(
            LogLevel::Info,
            &format!("Indexing target asset catalog/overlay: {} (workers={workers})", listed.join(", ")),
        );
        let index = index_target_assets(&roots, workers, target_asset_store.clone())?;
        runner.emit_log(
            LogLevel::Info,
            &format!(
                "Indexed target asset preflight: files={} assets={} warnings={} elapsed={}",
                index.files_scanned,
                index.asset_count,
                index.warnings.len(),
                elapsed_text(started)
            ),
        );
        record_setup_timing(
            "setup_target_asset_preflight",
            started,
            &[
                ("files", json!(index.files_scanned)),
                ("assets", json!(index.asset_count)),
                ("warnings", json!(index.warnings.len())),
                ("workers", json!(workers)),
            ],
        );
        target_asset_index = Some(index);
    }

    let mut preflight = TargetPreflightInfo::default();
    if opts.translate_records {
        let started = Instant::now();
        runner.emit_log(LogLevel::Info, "Building target record preflight from target masters");
        preflight = build_target_record_preflight(request.target_game.as_str(), &target_master_paths, request.target_data_dir.as_deref())?;
        runner.emit_log(
            LogLevel::Info,
            &format!(
                "Built target record preflight: rows={} masters={} missing={} warnings={} elapsed={}",
                preflight.rows.len(),
                preflight.master_names.len(),
                preflight.missing_masters.len(),
                preflight.warnings.len(),
                elapsed_text(started)
            ),
        );
        record_setup_timing(
            "setup_target_record_preflight",
            started,
            &[
                ("rows", json!(preflight.rows.len())),
                ("masters", json!(preflight.master_names.len())),
                ("missing", json!(preflight.missing_masters.len())),
                ("warnings", json!(preflight.warnings.len())),
            ],
        );
    }

    let search = MasterSearch {
        target_master_paths: &target_master_paths,
        target_data_dir: request.target_data_dir.as_deref(),
        target_extracted_dir: None,
        official_allowlist: &[],
    };
    let (target_master_plugin_paths, _) = resolve_target_master_plugin_paths(request.target_game.as_str(), &search);
    let anim_text_data_base_race_path = target_master_plugin_paths
        .iter()
        .find(|path| path.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase() == "fallout4.esm"))
        .cloned();

    let conversion = ConversionContext {
        source_game: request.source_game.as_str().into(),
        target_game: request.target_game.as_str().into(),
        mod_path: mod_path.to_path_buf(),
        output_plugin_name: output_plugin_name(request, plugin_name),
        target_extracted_dir,
        target_data_dir: request.target_data_dir.clone(),
        summary: ConversionSummary { mod_path: mod_path.to_string_lossy().into_owned(), ..ConversionSummary::default() },
        material_overrides,
        terrain_options: Some(opts.terrain.clone()),
        is_whole_plugin: true,
        emit_authoring_yaml: request.emit_authoring_yaml,
        preserve_source_ids: true,
        overwrite_existing: opts.overwrite_existing,
        source_data_dir: request.source_data_dir.clone(),
        source_archive_dirs: source_archive_dirs(request),
        additional_source_asset_roots: request.additional_source_asset_roots.clone(),
        skyrim_quest_runtime_converted_asset_roots: request.skyrim_quest_runtime_converted_asset_roots.clone(),
        legacy_music_tracks: request.legacy_music_tracks.clone(),
        conversion_workers: opts.conversion_workers,
        disable_nif_collision_memo: opts.disable_nif_collision_memo,
        generated_object_id_floor: 0,
        force_cpu_textures: opts.force_cpu_textures,
        pbr_carry: opts.pbr_carry,
        texture_landscape_mip_flooding: opts.texture_landscape_mip_flooding,
        native_assets: opts.native_assets,
        replace_fo4_materials: opts.replace_fo4_materials,
        frame_power_armor: opts.frame_power_armor,
        convert_precombined_nifs: opts.convert_precombined_nifs,
        base_asset_relocation_mesh_roots: relocation_roots(
            request.source_game.as_str(),
            request.target_game.as_str(),
            opts.base_asset_relocation_mesh_roots.clone(),
        ),
        base_asset_namespace: relocation_namespace(request.source_game.as_str(), request.target_game.as_str(), &opts.base_asset_namespace),
        diagnostics_root: request.diagnostics_root.clone(),
        addon_index_map: BTreeMap::new(),
    };

    let mut ctx = UnifiedCtx::new(conversion, source_plugin.to_path_buf());
    ctx.target_preflight = preflight;
    ctx.target_master_plugin_paths = target_master_plugin_paths;
    ctx.anim_text_data_base_race_path = anim_text_data_base_race_path;
    ctx.target_asset_store = target_asset_store;
    ctx.target_asset_index = target_asset_index.map(std::sync::Arc::new);
    ctx.timing = timing;
    ctx.memory = request.memory.clone();
    Ok(ctx)
}

/// Cached manifest, else the configured tracks, else the FNV/FO3 music discovery over the source roots.
pub fn legacy_music_track_manifest(
    request: &PluginPortRequest,
    ctx: &mut UnifiedCtx,
) -> UnifiedResult<Vec<BTreeMap<String, String>>> {
    if let Some(cached) = &ctx.legacy_music_manifest {
        return Ok(cached.clone());
    }
    if !ctx.conversion.legacy_music_tracks.is_empty() {
        let configured = ctx.conversion.legacy_music_tracks.clone();
        ctx.legacy_music_manifest = Some(configured.clone());
        return Ok(configured);
    }
    let primary: Vec<String> = [&ctx.conversion.source_data_dir, &ctx.source_extracted_dir, &request.source_data_dir]
        .into_iter()
        .flatten()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let options = json!({
        "source_game": request.source_game.as_str(),
        "target_game": request.target_game.as_str(),
        "primary_roots": primary,
        "additional_roots": ctx.conversion.additional_source_asset_roots.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>(),
    });
    let text = discover_legacy_music_json(&SourceAssetInventory::default(), &options.to_string()).map_err(|error| UnifiedError::Native(error.to_string()))?;
    let manifest: Vec<BTreeMap<String, String>> = serde_json::from_str(&text).map_err(|e| UnifiedError::Native(e.to_string()))?;
    ctx.legacy_music_manifest = Some(manifest.clone());
    Ok(manifest)
}

pub fn converted_master_plugins(target_master_paths: &[PathBuf], converted_masters: &[String]) -> Vec<PathBuf> {
    target_master_paths
        .iter()
        .filter(|path| converted_masters.iter().any(|name| path.file_name().is_some_and(|file| file.eq_ignore_ascii_case(name.as_str()))))
        .cloned()
        .collect()
}

/// Each converted master's `<stem> - Main.ba2`, beside its plugin among the target masters.
pub fn converted_master_archives(target_master_paths: &[PathBuf], converted_masters: &[String]) -> Vec<PathBuf> {
    converted_master_plugins(target_master_paths, converted_masters)
        .iter()
        .map(|path| path.with_file_name(format!("{} - Main.ba2", path.file_stem().unwrap_or_default().to_string_lossy())))
        .collect()
}

fn native_counts(counts: Option<crate::model::models::LegacyPackExpectedCounts>) -> Option<native_legacy::LegacyPackExpectedCounts> {
    counts.map(|c| native_legacy::LegacyPackExpectedCounts { fnv: c.fnv as usize, fo3: c.fo3 as usize })
}

/// The run config handed to `create_run_from_paths`; also stores the active policies on `ctx.policies`.
pub fn native_run_config(request: &PluginPortRequest, ctx: &mut UnifiedCtx) -> UnifiedResult<RunConfig> {
    let opts = &request.options;
    let mut exclude_signatures = opts.exclude_signatures.clone();
    if (request.source_game, request.target_game) == (Game::Oblivion, Game::Fo4) && !opts.convert_scripts {
        exclude_signatures.insert("SCPT".into());
    }
    if (request.source_game, request.target_game) == (Game::Starfield, Game::Fo4) {
        exclude_signatures.extend(STARFIELD_EXCLUDE_SIGNATURES.iter().map(|s| s.to_string()));
    }
    // The creature policy converts whatever creatures the run's plugin holds, a mod's included. A folder of loose
    // assets has none.
    let pair_id = pair_id_of(request).filter(|_| !request.user_mod_assets_only);
    ctx.policies.creature_corpus_policy =
        pair_id.map(creature_corpus_policy_payload).transpose().map_err(UnifiedError::Invalid)?.flatten();

    let legacy_music_tracks = legacy_music_track_manifest(request, ctx)?
        .into_iter()
        .map(|row| serde_json::to_value(row).and_then(serde_json::from_value::<LegacyMusicTrackRow>))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| UnifiedError::Invalid(format!("invalid legacy_music_tracks row: {e}")))?;
    let legacy_pack_origins = serde_json::to_value(&request.legacy_pack_origins)
        .and_then(serde_json::from_value)
        .map_err(|e| UnifiedError::Invalid(format!("invalid legacy_pack_origins row: {e}")))?;

    let conversion = &ctx.conversion;
    let target_data_dir = nonempty(&conversion.target_data_dir).or_else(|| nonempty(&request.target_data_dir));
    Ok(RunConfig {
        use_base_game_assets: true,
        preserve_source_ids: conversion.preserve_source_ids,
        overwrite_existing: conversion.overwrite_existing,
        generated_object_id_floor: conversion.generated_object_id_floor,
        output_plugin_name: conversion.output_plugin_name.clone(),
        is_whole_plugin: conversion.is_whole_plugin,
        mod_path: nonempty(&Some(conversion.mod_path.clone())),
        source_extracted_dir: nonempty(&conversion.source_data_dir).or_else(|| nonempty(&request.source_data_dir)),
        additional_source_asset_roots: conversion.additional_source_asset_roots.clone(),
        legacy_music_tracks,
        target_extracted_dir: nonempty(&conversion.target_extracted_dir).or_else(|| nonempty(&request.target_extracted_dir)),
        target_data_dir,
        conversion_workers: conversion.conversion_workers,
        warning_policy: WarningPolicy::WarnPlayable,
        asset_phases: AssetPhaseFlags {
            terrain: opts.convert_terrain,
            nifs: opts.convert_nifs,
            textures: opts.convert_textures,
            materials: opts.convert_materials,
            havok: opts.convert_havok,
            animations: opts.convert_animations,
            sounds: opts.copy_sounds,
        },
        target_record_preflight: ctx
            .target_preflight
            .rows
            .iter()
            .map(|(editor_id, signature, form_key)| TargetRecordPreflightRow {
                editor_id: editor_id.clone(),
                signature: signature.clone(),
                form_key: form_key.clone(),
            })
            .collect(),
        target_master_names: ctx.target_preflight.master_names.clone(),
        base_asset_namespace: conversion.base_asset_namespace.clone(),
        base_asset_relocation_mesh_roots: conversion.base_asset_relocation_mesh_roots.clone(),
        skip_record_signatures: skip_record_signatures_payload(opts.convert_placed_records, &exclude_signatures),
        defer_placed_child_ref_class: defers_placed_child_ref_class(request, conversion),
        legacy_pack_origins,
        legacy_runtime_origins: request.legacy_runtime_origins.clone(),
        legacy_pack_raw_source_counts: native_counts(request.legacy_pack_raw_source_counts),
        legacy_pack_expected_counts: native_counts(request.legacy_pack_expected_counts),
        legacy_pack_provenance_required: request.legacy_pack_provenance_required,
        native_assets: opts.native_assets,
        replace_fo4_materials: opts.replace_fo4_materials,
        frame_power_armor: opts.frame_power_armor,
        mapper_seed: request.mapper_seed.clone(),
        converted_masters: request.converted_masters.clone(),
        retargeted_source_weapons: request.retargeted_source_weapons.clone(),
        base_overrides: request.base_overrides.clone(),
        user_mod: request.user_mod,
        user_mod_asset_roots: request.user_mod_asset_roots.clone(),
        // The record rules read them too: a mod's alternate textures on their meshes swap their materials.
        converted_master_archives: converted_master_archives(&ctx.target_master_plugin_paths, &request.converted_masters),
        converted_master_plugins: converted_master_plugins(&ctx.target_master_plugin_paths, &request.converted_masters),
        user_mod_base_settings: request.user_mod_base_settings.clone(),
        user_mod_base_body_parts: request.user_mod_base_body_parts.clone(),
        user_mod_base_masters: request.user_mod_base_masters.clone(),
        fnv_runner_files: request.user_mod_runner_files.clone(),
        fnv_udf_files: request.user_mod_udf_files.clone(),
        fnv_descriptions: request.user_mod_descriptions.clone(),
        ..RunConfig::default()
    })
}
