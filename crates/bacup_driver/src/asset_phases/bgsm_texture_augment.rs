//! The phase wrappers (`run_phase`, summary folds) belong to the phase table.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use materials_native::{bgem, bgsm};

use crate::api::LogLevel;
use crate::assets::normalize_asset_source_path;
use crate::model::models::{AssetRef, ConversionContext, ConversionSummary, DependencyGraph};

const RAW_MATERIAL_TEXTURE_FIELDS: [&str; 18] = [
    "DiffuseTexture",
    "NormalTexture",
    "SmoothSpecTexture",
    "GreyscaleTexture",
    "GlowTexture",
    "WrinklesTexture",
    "EnvmapTexture",
    "InnerLayerTexture",
    "DisplacementTexture",
    "SpecularTexture",
    "LightingTexture",
    "FlowTexture",
    "DistanceFieldAlphaTexture",
    "BaseTexture",
    "GrayscaleTexture",
    "EnvmapMaskTexture",
    "GlassRoughnessScratch",
    "GlassDirtOverlay",
];

const HEURISTIC_CUBEMAPS: [&str; 11] = [
    "Shared/Cubemaps/mipblur_DefaultOutside1.dds",
    "Shared/Cubemaps/mipblur_DefaultOutside1_dielectric.dds",
    "Shared/Cubemaps/mipblur_DefaultOutside1_Copper.dds",
    "Shared/Cubemaps/mipblur_DefaultOutside1_bronze.dds",
    "Shared/Cubemaps/MetalChrome01Cube_e.dds",
    "Shared/Cubemaps/MetalCopperShine01Cube_e.dds",
    "Shared/Cubemaps/MetalBronzeCube_e.dds",
    "Shared/Cubemaps/MetalBrushedGold_e.dds",
    "Shared/Cubemaps/MetalBrushed01Cube_e.dds",
    "Shared/Cubemaps/EyeCubeMap.dds",
    "Shared/Cubemaps/Oil_e.dds",
];

const UNRESOLVED_TEXTURE_REASON: &str = "Texture referenced by source material was not found";

pub type LogFn<'a> = &'a mut dyn FnMut(LogLevel, &str);

/// `TargetDedupe` implements it.
pub trait RawMaterialHost {
    fn target_has_asset(&mut self, asset: &AssetRef) -> Result<bool, String>;
    fn track_asset(&mut self, asset: &AssetRef, strategy: &str, reason: &str);
    fn output_subpath(&self, asset: &AssetRef) -> String;
}

fn is_fo76_to_fo4(ctx: &ConversionContext) -> bool {
    ctx.source_game.to_lowercase() == "fo76" && ctx.target_game.to_lowercase() == "fo4"
}

pub fn is_bgsm_or_bgem_asset(asset: &AssetRef) -> bool {
    let lower = asset.source_path.to_lowercase();
    lower.ends_with(".bgsm") || lower.ends_with(".bgem")
}

type Fields = Vec<(&'static str, Option<String>)>;

fn bgsm_fields(bytes: &[u8]) -> Option<Fields> {
    let m = bgsm::parse(bytes).ok()?;
    Some(vec![
        ("DiffuseTexture", Some(m.DiffuseTexture)),
        ("NormalTexture", Some(m.NormalTexture)),
        ("SmoothSpecTexture", Some(m.SmoothSpecTexture)),
        ("GreyscaleTexture", Some(m.GreyscaleTexture)),
        ("EnvmapTexture", m.EnvmapTexture),
        ("GlowTexture", m.GlowTexture),
        ("InnerLayerTexture", m.InnerLayerTexture),
        ("WrinklesTexture", m.WrinklesTexture),
        ("DisplacementTexture", m.DisplacementTexture),
        ("SpecularTexture", m.SpecularTexture),
        ("LightingTexture", m.LightingTexture),
        ("FlowTexture", m.FlowTexture),
        ("DistanceFieldAlphaTexture", m.DistanceFieldAlphaTexture),
    ])
}

fn bgem_fields(bytes: &[u8]) -> Option<Fields> {
    let m = bgem::parse(bytes).ok()?;
    Some(vec![
        ("BaseTexture", Some(m.BaseTexture)),
        ("GrayscaleTexture", Some(m.GrayscaleTexture)),
        ("EnvmapTexture", Some(m.EnvmapTexture)),
        ("NormalTexture", Some(m.NormalTexture)),
        ("EnvmapMaskTexture", Some(m.EnvmapMaskTexture)),
        ("SpecularTexture", m.SpecularTexture),
        ("LightingTexture", m.LightingTexture),
        ("GlowTexture", m.GlowTexture),
        ("GlassRoughnessScratch", m.GlassRoughnessScratch),
        ("GlassDirtOverlay", m.GlassDirtOverlay),
    ])
}

/// `(field, cleaned value)` pairs in field order; empty for unreadable files.
pub fn read_raw_material_texture_refs(material_path: &Path) -> Vec<(String, String)> {
    let Ok(bytes) = source_vfs::read(material_path) else { return Vec::new() };
    let extension = material_path.extension().and_then(|ext| ext.to_str()).unwrap_or("").to_lowercase();
    let fields = match extension.as_str() {
        "bgsm" => bgsm_fields(&bytes),
        "bgem" => bgem_fields(&bytes),
        _ => None,
    }
    .unwrap_or_default();
    RAW_MATERIAL_TEXTURE_FIELDS
        .iter()
        .filter_map(|name| {
            let value = fields.iter().find(|(field, _)| field == name)?.1.as_deref()?;
            let cleaned = value.replace('\0', "");
            let cleaned = cleaned.trim();
            (!cleaned.is_empty()).then(|| ((*name).to_string(), cleaned.to_string()))
        })
        .collect()
}

pub fn texture_source_path_from_material_ref(texture_ref: &str) -> String {
    let rel_path = normalize_asset_source_path(texture_ref);
    if !rel_path.is_empty() && !rel_path.to_lowercase().starts_with("textures/") {
        return format!("Textures/{rel_path}");
    }
    rel_path
}

pub fn texture_asset_key(source_path: &str) -> String {
    texture_source_path_from_material_ref(source_path).to_lowercase()
}

pub fn resolve_material_texture_ref(source_root: &Path, texture_ref: &str) -> Option<AssetRef> {
    let source_path = texture_source_path_from_material_ref(texture_ref);
    if source_path.is_empty() {
        return None;
    }
    let relative: PathBuf = source_path.split('/').collect();
    for root in [source_root.to_path_buf(), source_root.join("Data")] {
        let candidate = root.join(&relative);
        if source_vfs::is_file(&candidate) {
            return Some(AssetRef {
                asset_type: "texture".into(),
                source_path,
                resolved_path: Some(candidate.to_string_lossy().into_owned()),
                ..AssetRef::default()
            });
        }
    }
    Some(AssetRef {
        asset_type: "texture".into(),
        source_path,
        resolution_error: Some(UNRESOLVED_TEXTURE_REASON.into()),
        ..AssetRef::default()
    })
}

/// First candidate (`source_data_dir`, `source_extracted_dir`, `extracted_dir`)
/// that has a `materials` dir, or is itself one (then its parent).
pub fn source_material_root(candidates: &[&Path]) -> Option<PathBuf> {
    for root in candidates.iter().filter(|root| !root.as_os_str().is_empty()) {
        if source_vfs::is_dir(&root.join("materials")) {
            return Some(root.to_path_buf());
        }
        let is_materials_dir = root.file_name().is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case("materials"));
        if is_materials_dir && source_vfs::is_dir(&root) {
            return root.parent().map(Path::to_path_buf);
        }
    }
    None
}

/// The context carries only `source_data_dir`; callers that also know the orchestrator's
/// `source_extracted_dir`/`extracted_dir` append them.
pub fn context_source_roots(ctx: &ConversionContext) -> Vec<&Path> {
    ctx.source_data_dir.as_deref().into_iter().collect()
}

pub fn material_asset_key(source_path: &str) -> String {
    let rel_path = normalize_asset_source_path(source_path).replace('\\', "/");
    let lower = rel_path.to_lowercase();
    let lower = lower.trim_start_matches('/');
    lower.strip_prefix("materials/").unwrap_or(lower).to_string()
}

fn asset_force_priority(asset: &AssetRef) -> u8 {
    let signature = asset.provenance.as_ref().map(|p| p.added_by_record_sig.trim()).unwrap_or("");
    u8::from(!signature.is_empty())
}

fn graph_material_assets_by_key(graph: Option<&DependencyGraph>) -> HashMap<String, &AssetRef> {
    let mut selected: HashMap<String, &AssetRef> = HashMap::new();
    for asset in graph.map(|graph| graph.all_assets.as_slice()).unwrap_or(&[]) {
        if asset.asset_type != "material" {
            continue;
        }
        let key = material_asset_key(&asset.source_path);
        if key.is_empty() {
            continue;
        }
        match selected.get(&key) {
            Some(existing) if asset_force_priority(asset) <= asset_force_priority(existing) => {}
            _ => {
                selected.insert(key, asset);
            }
        }
    }
    selected
}

/// Every BGSM/BGEM under `<root>/materials`, graph provenance merged in, sorted by lower-cased source path.
pub fn iter_raw_bgsm_assets(source_roots: &[&Path], graph: Option<&DependencyGraph>) -> Vec<AssetRef> {
    let Some(root) = source_material_root(source_roots) else { return Vec::new() };
    let graph_materials = graph_material_assets_by_key(graph);
    let mut assets = Vec::new();
    for path in source_vfs::walk_files(root.join("materials")) {
        let path = path.as_path();
        let extension = path.extension().and_then(|ext| ext.to_str()).unwrap_or("").to_lowercase();
        if extension != "bgsm" && extension != "bgem" {
            continue;
        }
        let rel_path = path
            .strip_prefix(&root)
            .unwrap_or(path)
            .components()
            .map(|part| part.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        let mut asset = AssetRef {
            asset_type: "material".into(),
            source_path: rel_path.clone(),
            resolved_path: Some(path.to_string_lossy().into_owned()),
            ..AssetRef::default()
        };
        if let Some(graph_asset) = graph_materials.get(&material_asset_key(&rel_path)) {
            if !graph_asset.source_path.is_empty() {
                asset.source_path = graph_asset.source_path.clone();
            }
            asset.provenance = graph_asset.provenance.clone();
            asset.force_convert = graph_asset.force_convert;
            asset.force_reason = graph_asset.force_reason.clone();
            asset.output_subpath = graph_asset.output_subpath.clone();
        }
        assets.push(asset);
    }
    assets.sort_by_key(|asset| asset.source_path.to_lowercase());
    assets
}

fn unresolved_log_path(ctx: &ConversionContext) -> PathBuf {
    let base = ctx.diagnostics_root.as_deref().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or(&ctx.mod_path);
    base.join("debug").join("raw_material_unresolved_textures.json")
}

/// Writes (or, when empty, removes) the log; each row is `(material, field, texture_ref, source_path, reason)`.
/// The JSON is indented with sorted keys and unescaped non-ASCII, with a trailing newline.
fn write_raw_material_unresolved_texture_log(
    ctx: &ConversionContext,
    entries: &[[String; 5]],
) -> std::io::Result<Option<PathBuf>> {
    let path = unresolved_log_path(ctx);
    if entries.is_empty() {
        return match std::fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(None),
        };
    }
    let rows: Vec<BTreeMap<&str, &str>> = entries
        .iter()
        .map(|[material, field, texture_ref, source_path, reason]| {
            BTreeMap::from([
                ("field", field.as_str()),
                ("material", material.as_str()),
                ("reason", reason.as_str()),
                ("source_path", source_path.as_str()),
                ("texture_ref", texture_ref.as_str()),
            ])
        })
        .collect();
    if let Some(parent) = path.parent() {
        crate::util::named_fs::create_dir_all(parent)?;
    }
    let mut text = serde_json::to_string_pretty(&rows).unwrap_or_default();
    text.push('\n');
    crate::util::named_fs::write(&path, text)?;
    Ok(Some(path))
}

/// Adds the textures the raw FO76 BGSM/BGEM files reference to `graph.all_assets`; returns how many.
/// `augmented` is the orchestrator's raw-material-textures-augmented flag.
pub fn augment_raw_material_texture_assets(
    ctx: &ConversionContext,
    source_roots: &[&Path],
    graph: &mut DependencyGraph,
    augmented: &mut bool,
    log: LogFn,
) -> usize {
    if *augmented || !is_fo76_to_fo4(ctx) {
        return 0;
    }
    let Some(root) = source_material_root(source_roots) else { return 0 };
    let material_assets = iter_raw_bgsm_assets(source_roots, Some(graph));
    if material_assets.is_empty() {
        return 0;
    }

    let mut seen: HashSet<String> = graph
        .all_assets
        .iter()
        .filter(|asset| asset.asset_type == "texture")
        .map(|asset| texture_asset_key(&asset.source_path))
        .collect();
    let mut added = 0;
    let mut unresolved = 0;
    let mut unresolved_entries: Vec<[String; 5]> = Vec::new();
    for material_asset in &material_assets {
        let Some(resolved) = material_asset.resolved_path.as_deref().filter(|p| !p.is_empty()) else { continue };
        for (field_name, texture_ref) in read_raw_material_texture_refs(Path::new(resolved)) {
            let Some(mut texture_asset) = resolve_material_texture_ref(&root, &texture_ref) else { continue };
            texture_asset.provenance = material_asset.provenance.clone();
            if !seen.insert(texture_asset_key(&texture_asset.source_path)) {
                continue;
            }
            added += 1;
            if texture_asset.resolved_path.is_none() {
                unresolved += 1;
                unresolved_entries.push([
                    material_asset.source_path.clone(),
                    field_name,
                    texture_ref,
                    texture_asset.source_path.clone(),
                    texture_asset.resolution_error.clone().unwrap_or_default(),
                ]);
            }
            graph.all_assets.push(texture_asset);
        }
    }

    *augmented = true;
    let log_path = write_raw_material_unresolved_texture_log(ctx, &unresolved_entries).unwrap_or_else(|error| {
        log(LogLevel::Warn, &format!("[Texture] failed writing unresolved texture log: {error}"));
        None
    });
    if added > 0 {
        let suffix = log_path.map(|path| format!("; unresolved_log={}", path.display())).unwrap_or_default();
        log(
            LogLevel::Info,
            &format!(
                "[Texture] raw material texture refs: +{added} texture files from {} BGSM/BGEM files; unresolved={unresolved}{suffix}",
                material_assets.len()
            ),
        );
    }
    added
}

/// `<mod>/data/<subpath>`, with `output_subpath` when the orchestrator has one.
pub fn raw_material_output_path(mod_path: &Path, asset: &AssetRef, output_subpath: Option<&str>) -> PathBuf {
    let subpath = match output_subpath {
        Some(subpath) => subpath.to_string(),
        None => {
            let subpath = asset.source_path.replace('\\', "/");
            if subpath.to_lowercase().starts_with("materials/") { subpath } else { format!("materials/{subpath}") }
        }
    };
    let relative: PathBuf = subpath.split('/').collect();
    mod_path.join("data").join(relative)
}

fn remove_stale_raw_material_output(mod_path: &Path, host: &dyn RawMaterialHost, asset: &AssetRef, log: LogFn) -> bool {
    let output_path = raw_material_output_path(mod_path, asset, Some(&host.output_subpath(asset)));
    if source_vfs::is_file(&output_path) {
        match std::fs::remove_file(&output_path) {
            Ok(()) => return true,
            Err(error) => log(
                LogLevel::Warn,
                &format!("[Texture] failed removing stale material collision {}: {error}", output_path.display()),
            ),
        }
    }
    false
}

/// Drops the raw materials the target game already has (tracking them as base-game skips and
/// removing stale generated copies). Without a host nothing is filtered.
pub fn filter_raw_bgsm_assets_for_texture_phase(
    mod_path: &Path,
    host: Option<&mut dyn RawMaterialHost>,
    summary: &mut ConversionSummary,
    material_assets: Vec<AssetRef>,
    log: LogFn,
) -> Vec<AssetRef> {
    let Some(host) = host else { return material_assets };
    let mut queued = Vec::new();
    let mut skipped = 0;
    let mut removed = 0;
    for asset in material_assets {
        let target_exists = host.target_has_asset(&asset).unwrap_or_else(|error| {
            log(
                LogLevel::Warn,
                &format!("[Texture] target material collision check failed for {}: {error}", asset.source_path),
            );
            false
        });
        if !target_exists {
            queued.push(asset);
            continue;
        }
        skipped += 1;
        host.track_asset(&asset, "base_game_skip", "exists in target game");
        if remove_stale_raw_material_output(mod_path, host, &asset, log) {
            removed += 1;
        }
    }
    if skipped > 0 {
        summary.materials_base_game_skipped += skipped;
        let mut message =
            format!("[Texture] raw material pass skipped {skipped} BGSM/BGEM files already present in target game");
        if removed > 0 {
            message.push_str(&format!("; removed {removed} stale generated file(s)"));
        }
        log(LogLevel::Info, &message);
    }
    queued
}

#[derive(Debug, PartialEq)]
pub enum RawMaterialPass {
    /// Nothing to run (already converted, wrong pair, no Rust run, no files, or all in the target).
    Skip,
      /// Convert these through `convert_materials_v2` (params: `build_material_params`; source dir:
      /// `source_material_root`), then fold `assets_written` -> converted and `warnings` -> failed.
    Run(Vec<AssetRef>),
}

/// `files_converted` is the raw-material-files-converted flag; it is set here only for the
/// "all already in target" skip.
#[allow(clippy::too_many_arguments)]
pub fn prepare_raw_material_pass(
    ctx: &ConversionContext,
    source_roots: &[&Path],
    graph: Option<&DependencyGraph>,
    has_rust_run: bool,
    files_converted: &mut bool,
    host: Option<&mut dyn RawMaterialHost>,
    summary: &mut ConversionSummary,
    log: LogFn,
) -> RawMaterialPass {
    if *files_converted || !is_fo76_to_fo4(ctx) || !has_rust_run {
        return RawMaterialPass::Skip;
    }
    let all_material_assets = iter_raw_bgsm_assets(source_roots, graph);
    if all_material_assets.is_empty() {
        log(LogLevel::Info, "[Texture] raw material pass skipped: no source BGSM/BGEM files");
        return RawMaterialPass::Skip;
    }
    let total = all_material_assets.len() as u64;
    let queued = filter_raw_bgsm_assets_for_texture_phase(&ctx.mod_path, host, summary, all_material_assets, log);
    summary.materials_total += total;
    if queued.is_empty() {
        *files_converted = true;
        log(LogLevel::Info, "[Texture] raw material pass skipped: all BGSM/BGEM files already exist in target game");
        return RawMaterialPass::Skip;
    }
    log(LogLevel::Info, &format!("[Texture] raw material pass queued {} BGSM/BGEM files", queued.len()));
    RawMaterialPass::Run(queued)
}

/// Listed-path materials: BGSM/BGEM refs are dropped once the texture phase converted the raw files.
pub fn listed_material_assets(graph: &DependencyGraph, raw_files_converted: bool, log: LogFn) -> Vec<AssetRef> {
    let mat_assets: Vec<AssetRef> =
        graph.all_assets.iter().filter(|asset| asset.asset_type == "material").cloned().collect();
    if !raw_files_converted {
        return mat_assets;
    }
    let skipped = mat_assets.iter().filter(|asset| is_bgsm_or_bgem_asset(asset)).count();
    if skipped > 0 {
        log(LogLevel::Info, &format!("[Material] skipped {skipped} BGSM/BGEM refs already covered by texture phase"));
    }
    mat_assets.into_iter().filter(|asset| !is_bgsm_or_bgem_asset(asset)).collect()
}

/// The convert-all branch sends only the graph's non-BGSM/BGEM (CDB) materials.
pub fn graph_cdb_materials(graph: &DependencyGraph) -> Vec<AssetRef> {
    graph
        .all_assets
        .iter()
        .filter(|asset| asset.asset_type == "material" && !is_bgsm_or_bgem_asset(asset))
        .cloned()
        .collect()
}

/// FO76 -> FO4 only (profile ids), skips paths already present.
pub fn register_heuristic_cubemap_assets(source_profile_id: &str, target_profile_id: &str, graph: &mut DependencyGraph) {
    if source_profile_id != "fo76" || target_profile_id != "fo4" {
        return;
    }
    let mut existing: HashSet<String> = graph
        .all_assets
        .iter()
        .filter(|asset| asset.asset_type == "texture")
        .map(|asset| asset.source_path.replace('\\', "/").to_lowercase())
        .collect();
    for cube in HEURISTIC_CUBEMAPS {
        if existing.insert(cube.to_lowercase()) {
            graph.all_assets.push(AssetRef {
                asset_type: "texture".into(),
                source_path: cube.into(),
                ..AssetRef::default()
            });
        }
    }
}
