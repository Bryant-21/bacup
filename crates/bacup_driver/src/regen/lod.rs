//! Tree billboards go through `RegenBackend::generate_fo76_bto_tree_billboards`.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use esp_authoring_core::plugin_runtime::ParsedPlugin;
use lodgen_native::progress::{LodJobs, LodPaths, Progress};
use lodgen_native::{BuiltPlugin, HeldPlugin, LodWorldSource};
use lodgen_native::settings::LodSettings;
use mk_build::archive_plan::{ArchiveEntry, plan_archive_outputs};
use mk_core::py_json::dumps_indent2_sorted;
use regen_core::{DataPath, JobKey, JobKind, JobRef, Sink, SinkError};
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::{LogLevel, PhaseProgress, PhaseStatus};
use crate::regen::billboards::BillboardError;
use crate::pipeline::terrain::{fo76_worldspace_editor_id_from_btd, resolve_fo76_btd_paths};
use crate::regen::land_cache::{restore_land_cache_terrain_assets_through, snapshot_land_cache};
use crate::api::{LodMode, PairId};
use crate::regen::types::Ba2Mode;
use crate::regen::user_mod::UserModPaths;
use crate::regen::{RegenBackend, RegenError, RegenOptions, RegenPaths};
use crate::unified::Runner;

pub const DEFAULT_PAIR_ID: &str = "fo76:fo4";
const FO76_BTO_SOURCES: [&str; 3] = ["fo76_bto", "fo76_bto_atlas", "fo76_bto_instanced"];

fn native(message: impl std::fmt::Display) -> RegenError {
    RegenError::Native(message.to_string())
}

fn value_of<T: Serialize>(value: &T) -> Value {
    serde_json::from_str(&serde_json::to_string(value).expect("serialize")).expect("reparse")
}

/// Python truthiness of a JSON value.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn lower_str(value: Option<&Value>, default: &str) -> String {
    match value {
        None => default.to_lowercase(),
        Some(Value::String(s)) => s.to_lowercase(),
        Some(other) => other.to_string().to_lowercase(),
    }
}

fn object_entry<'a>(parent: &'a mut Map<String, Value>, key: &str) -> &'a mut Map<String, Value> {
    let slot = parent.entry(key).or_insert_with(|| json!({}));
    slot.as_object_mut().expect("settings section is an object")
}


pub fn should_register_runtime_archives(options: &RegenOptions) -> bool {
    options.ba2_mode == Ba2Mode::Expanded && !options.deploy_loose
}

fn tmp_beside(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".tmp");
    PathBuf::from(name)
}

fn unlink_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

pub fn remove_object_lod_overlay(path: &Path) -> io::Result<()> {
    unlink_if_present(path)?;
    unlink_if_present(&tmp_beside(path))
}

/// Clears the overlay on entry and again on drop, also when the body panics.
pub struct ObjectLodOverlayScope(PathBuf);

impl ObjectLodOverlayScope {
    pub fn new(path: &Path) -> io::Result<Self> {
        remove_object_lod_overlay(path)?;
        Ok(Self(path.to_path_buf()))
    }
}

impl Drop for ObjectLodOverlayScope {
    fn drop(&mut self) {
        let _ = remove_object_lod_overlay(&self.0);
    }
}

fn py_repr(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "None".into(),
        Some(Value::Bool(true)) => "True".into(),
        Some(Value::Bool(false)) => "False".into(),
        Some(Value::String(s)) => py_str_repr(s),
        Some(other) => other.to_string(),
    }
}

fn py_str_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') { '"' } else { '\'' };
    let mut out = String::from(quote);
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// Stamps the plugin's size and mtime into the overlay so lodgen can reject a stale overlay.
pub fn bind_object_lod_overlay_to_plugin(path: &Path, plugin_path: &Path) -> Result<(), RegenError> {
    let mut document: Value = serde_json::from_str(&crate::util::named_fs::source::read_to_string(path)?)
        .map_err(|e| RegenError::Invalid(format!("JSONDecodeError: {e}")))?;
    let plugin_file_name = plugin_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let plugin_name = document.get("plugin_name");
    let matches = plugin_name.and_then(Value::as_str).is_some_and(|n| n.to_lowercase() == plugin_file_name.to_lowercase());
    if !matches {
        return Err(native(format!(
            "object LOD overlay plugin {} does not match {}",
            py_repr(plugin_name),
            py_str_repr(&plugin_file_name)
        )));
    }
    let metadata = crate::util::named_fs::metadata(plugin_path)?;
    let mtime_ns = metadata
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| native(e.to_string()))?
        .as_nanos() as u64;
    document["plugin_size"] = json!(metadata.len());
    document["plugin_mtime_ns"] = json!(mtime_ns);
    let temporary = tmp_beside(path);
    unlink_if_present(&temporary)?;
    let text = dumps_indent2_sorted(&document);
    // Python's text-mode write_text turns "\n" into "\r\n" on Windows.
    let text = if cfg!(windows) { text.replace('\n', "\r\n") } else { text };
    let written = fs::write(&temporary, text).and_then(|()| fs::rename(&temporary, path));
    let _ = unlink_if_present(&temporary);
    Ok(written?)
}


pub fn apply_hybrid_atlas_defaults(settings: &mut Value, objects: &mut Map<String, Value>) {
    let root = settings.as_object_mut().expect("settings is an object");
    object_entry(root, "global").entry("generate_trees").or_insert(json!(false));
    object_entry(root, "trees").entry("trees_3d").or_insert(json!(false));
    for (key, value) in [
        ("fo76_bto_atlas_pages", json!(true)),
        ("fo76_bto_merge_atlassed_shapes", json!(true)),
        ("fo76_bto_atlas_min_tile_size", json!(0)),
        ("fo76_bto_atlas_min_foliage_tile_size", json!(1024)),
        ("fo76_bto_atlas_foliage_page_size", json!(4096)),
        ("fo76_bto_atlas_foliage_max_tile_size", json!(1024)),
        ("fo76_bto_atlas_min_alpha_tested_tile_size", json!(1024)),
        ("fo76_bto_atlas_alpha_tested_page_size", json!(4096)),
        ("fo76_bto_atlas_alpha_tested_max_tile_size", json!(1024)),
        ("fo76_bto_atlas_from_lod", json!(8)),
        ("fo76_bto_tree_billboard_from_lod", Value::Null),
    ] {
        objects.entry(key).or_insert(value);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PreparedLod {
    pub worldspaces: Vec<String>,
    pub settings: Value,
    pub uses_fo76_bto: bool,
    pub discover_worldspaces: bool,
    /// When discovering, the only worlds that get LOD; empty keeps every world the plugin has.
    pub only_worldspaces: Vec<String>,
}

/// `Ok(None)` when `lod_mode` does not generate LOD.
pub fn prepare_lod_generation_settings(
    options: &RegenOptions,
    lod_settings: Option<&Value>,
    lod_worldspaces: Option<&[String]>,
    resolved_workers: usize,
    pair_id: &str,
) -> Result<Option<PreparedLod>, RegenError> {
    let mode = options.lod_mode;
    // fo4:starfield writes its object LOD in the record track (`starfield_object_lod`).
    if !mode.is_generated() || pair_id == PairId::Fo4Starfield.as_str() {
        return Ok(None);
    }
    let mode_name = mode.as_str();
    let Some(source) = lod_settings.filter(|v| truthy(v)) else {
        return Err(native(format!("lod_mode={mode_name} requires lod_settings")));
    };
    let mut settings = source.clone();
    let root = settings.as_object_mut().ok_or_else(|| native("lod_settings must be an object"))?;
    let settings_pair_id = root.remove("_pair_id");
    let is_fo76_pair = pair_id == DEFAULT_PAIR_ID;
    let configured: Vec<String> = root
        .get("global")
        .and_then(|g| g.get("worldspaces"))
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
        .unwrap_or_default();
    let same_pair = settings_pair_id.as_ref().and_then(Value::as_str) == Some(pair_id);
    let use_configured = is_fo76_pair && same_pair && !configured.is_empty();
    let discover = lod_worldspaces.is_none() && !use_configured;
    // Starfield converts to hundreds of 6x6 to 10x10 cell worlds whose LOD took most of the phase;
    // its profile lists the worlds worth it. Other pairs' lists stay unused (Skyrim's names one world).
    let only_worldspaces =
        if discover && same_pair && pair_id == PairId::StarfieldFo4.as_str() { configured.clone() } else { Vec::new() };
    let wss: Vec<String> = match lod_worldspaces {
        Some(given) => given.to_vec(),
        None if use_configured => configured,
        None => Vec::new(),
    };
    if !discover && wss.is_empty() {
        return Err(native(format!("lod_mode={mode_name} requires at least one LOD worldspace")));
    }
    let global = object_entry(root, "global");
    global.insert("workers".into(), json!(resolved_workers));
    global.insert("worldspaces".into(), json!(wss));
    // Detached while the section helpers also need the rest of the settings; reinserted below.
    let mut objects = match root.remove("objects") {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };
    if !is_fo76_pair {
        let defaults = value_of(&LodSettings::fo4_default());
        if !same_pair {
            let global = object_entry(root, "global");
            for key in ["stride", "southwest_cell", "bounds"] {
                global.insert(key.into(), Value::Null);
            }
        }
        object_entry(root, "global").insert("generate_trees".into(), json!(true));
        objects.insert("source".into(), json!("records"));
        for (key, value) in defaults["objects"].as_object().into_iter().flatten() {
            if key.starts_with("fo76_bto_") {
                objects.insert(key.clone(), value.clone());
            }
        }
        object_entry(root, "trees").insert("trees_3d".into(), json!(true));
    } else {
        match mode {
            LodMode::Hybrid => {
                objects.insert("source".into(), json!("fo76_bto"));
            }
            LodMode::HybridAtlas | LodMode::HybridInstanced => {
                let instanced = mode == LodMode::HybridInstanced;
                objects.insert("source".into(), json!(if instanced { "fo76_bto_instanced" } else { "fo76_bto_atlas" }));
                let mut rest = Value::Object(std::mem::take(root));
                apply_hybrid_atlas_defaults(&mut rest, &mut objects);
                *root = rest.as_object().cloned().unwrap_or_default();
                // Hybrid-instanced always asks for BTD; each world falls back to LAND when it has none.
                if instanced || options.lod_terrain_btd {
                    object_entry(root, "terrain").insert("source".into(), json!("btd"));
                }
            }
            _ => {}
        }
    }
    let object_source = lower_str(objects.get("source"), "records");
    let uses_fo76_bto = is_fo76_pair && FO76_BTO_SOURCES.contains(&object_source.as_str());
    if uses_fo76_bto && options.native_assets {
        objects.insert("fo76_bto_pbr_maps".into(), json!(true));
    }
    root.insert("objects".into(), Value::Object(objects));
    Ok(Some(PreparedLod { worldspaces: wss, settings, uses_fo76_bto, discover_worldspaces: discover, only_worldspaces }))
}

fn merge_over(base: &mut Value, over: &Value) {
    match (base, over) {
        (Value::Object(b), Value::Object(o)) => {
            for (key, value) in o {
                match b.get_mut(key) {
                    Some(existing) => merge_over(existing, value),
                    None => {
                        b.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        (slot, value) => *slot = value.clone(),
    }
}

/// Keys the dict leaves out take the FO4 defaults.
pub fn lod_settings_from_value(settings: &Value) -> Result<LodSettings, RegenError> {
    let mut merged = value_of(&LodSettings::fo4_default());
    merge_over(&mut merged, settings);
    serde_json::from_value(merged).map_err(|e| native(format!("invalid LOD settings: {e}")))
}

pub fn resolve_lod_worldspaces(
    configured: &[String],
    discover_from_plugin: bool,
    only: &[String],
    working_esm: &Path,
    held: Option<&dyn LodWorldSource>,
    runner: &Runner,
    backend: &dyn RegenBackend,
) -> Result<Vec<String>, RegenError> {
    let (candidates, source) = if discover_from_plugin {
        let mut found = match held {
            Some(held) => held.worldspaces().map_err(|e| native(e.to_string()))?,
            None => backend.discover_worldspaces(working_esm, "fo4")?,
        };
        let listed = |world: &String| only.iter().any(|name| name.eq_ignore_ascii_case(world.trim()));
        // A plugin with none of the listed worlds (a mod's own worldspaces) keeps them all.
        if found.iter().any(listed) {
            let all = found.len();
            found.retain(listed);
            runner.emit_log(LogLevel::Info, &format!("lodgen: {} worldspace(s) outside the LOD profile's list get no LOD", all - found.len()));
        }
        (found, "discovered")
    } else {
        (configured.to_vec(), "selected")
    };
    let mut worldspaces: Vec<String> = Vec::new();
    for candidate in candidates {
        let worldspace = candidate.trim();
        if worldspace.is_empty() || worldspaces.iter().any(|w| w.to_lowercase() == worldspace.to_lowercase()) {
            continue;
        }
        worldspaces.push(worldspace.to_owned());
    }
    if worldspaces.is_empty() {
        return Err(native(if discover_from_plugin {
            format!("LOD generation found no eligible worldspaces in freshly built plugin: {}", working_esm.display())
        } else {
            "LOD generation requires at least one worldspace".to_owned()
        }));
    }
    runner.emit_log(LogLevel::Info, &format!("lodgen: {source} {} worldspace(s): {}", worldspaces.len(), worldspaces.join(", ")));
    Ok(worldspaces)
}

/// A user mod's LOD worlds: the eligible worldspaces it defines. A base world it only edits keeps the
/// converted base's LOD, which a tile set built from the mod's few cells would replace.
pub fn user_mod_lod_worldspaces(working_esm: &Path, backend: &dyn RegenBackend) -> Result<Vec<String>, RegenError> {
    let edited = master_worldspaces(working_esm)?;
    let mut own = backend.discover_worldspaces(working_esm, "fo4")?;
    own.retain(|world| !edited.iter().any(|base| base.eq_ignore_ascii_case(world)));
    Ok(own)
}

/// All of them with "Regenerate master LOD", else none (the run says where their LOD comes from).
fn master_lod_worlds(user_mod: &UserModPaths, working_esm: &Path, runner: &Runner) -> Result<Vec<String>, RegenError> {
    let Some(base) = user_mod.base_plugin.as_deref().and_then(Path::file_name) else {
        return Ok(Vec::new());
    };
    let worlds = crate::model::user_mod::edited_master_worlds(working_esm, &[base.to_string_lossy().into_owned()])?;
    if !worlds.is_empty() && !user_mod.regen_master_lod {
        runner.emit_log(
            LogLevel::Info,
            &format!(
                "lodgen: the mod changes base worldspace(s) {}; their LOD stays the base conversion's. Turn on \"Regenerate master LOD\" \
                 (--regen-master-lod) to ship it with this mod, or use the Load Order LOD tool (bacup-regen load-order-lod) when several mods change them",
                worlds.join(", ")
            ),
        );
        return Ok(Vec::new());
    }
    Ok(worlds)
}

/// `plugin`'s masters found in `dirs` (first hit), in its master order, then `plugin`: the load order its base worlds'
/// LOD is generated over. A master in none of them (an absent DLC) is left out.
fn master_lod_load_order(plugin: &Path, dirs: &[&Path]) -> Result<Vec<PathBuf>, RegenError> {
    let masters = crate::model::user_mod::read_masters(plugin)?;
    Ok(masters
        .iter()
        .filter_map(|name| dirs.iter().map(|dir| dir.join(name)).find(|path| source_vfs::is_file(&path)))
        .chain([plugin.to_path_buf()])
        .collect())
}

pub fn master_worldspaces(plugin: &Path) -> Result<Vec<String>, RegenError> {
    let plugin = conv_core::plugin::Plugin::open(plugin)?;
    Ok(plugin
        .form_ids(b"WRLD")
        .iter()
        .filter(|id| *id >> 24 != plugin.own_index())
        .filter_map(|id| {
            let rec = plugin.read(*id)?;
            let edid = rec.first(b"EDID")?;
            Some(String::from_utf8_lossy(edid.split(|byte| *byte == 0).next().unwrap_or_default()).into_owned())
        })
        .collect())
}


fn sorted_entries(dir: &Path) -> Vec<fs::DirEntry> {
    let mut entries: Vec<fs::DirEntry> = fs::read_dir(dir).map(|r| r.filter_map(Result::ok).collect()).unwrap_or_default();
    entries.sort_by_key(|e| e.file_name().to_string_lossy().to_lowercase());
    entries
}

pub fn world_btd4_sidecar(mod_root: &Path, world: &str) -> Option<PathBuf> {
    let terrain_dir = mod_root.join("Terrain");
    let wanted = format!("{world}.btd4").to_lowercase();
    sorted_entries(&terrain_dir)
        .into_iter()
        .find(|e| e.file_name().to_string_lossy().to_lowercase() == wanted && source_vfs::is_file(&e.path()))
        .map(|e| e.path())
}

/// The output's own BA2s, so lodgen finds packed assets too.
pub fn output_lod_archives(mod_root: &Path) -> Vec<PathBuf> {
    [mod_root.join("data"), mod_root.to_path_buf()]
        .iter()
        .filter(|folder| source_vfs::is_dir(&folder))
        .flat_map(|folder| sorted_entries(folder))
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("ba2")) && source_vfs::is_file(&p))
        .collect()
}

/// Sums lodgen's per-tile `instance_rejects`; empty when the report is missing or unreadable.
pub fn instance_reject_totals(output_dir: &Path, world: &str) -> String {
    let report = output_dir.join("LODGen").join(format!("{world}.objects.report.json"));
    let Some(document) = source_vfs::read_to_string(report).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) else {
        return String::new();
    };
    let mut totals: BTreeMap<String, i64> = BTreeMap::new();
    for tile in document.get("tiles").and_then(Value::as_array).into_iter().flatten() {
        for (reason, count) in tile.get("instance_rejects").and_then(Value::as_object).into_iter().flatten() {
            *totals.entry(reason.clone()).or_default() += count.as_i64().unwrap_or(0);
        }
    }
    totals.iter().map(|(reason, count)| format!("{reason}={count}")).collect::<Vec<_>>().join(", ")
}

pub type StoreArchives<'a> = &'a dyn Fn(&Path) -> Result<Option<Vec<PathBuf>>, RegenError>;

/// A real extracted FO4 tree (one with `meshes`) when present, else the official archives: lodgen
/// reads loose folders and archives itself, not through the run's archive mount.
pub fn target_lod_asset_dirs_with(paths: &RegenPaths, open_store_archives: StoreArchives) -> Result<Vec<PathBuf>, RegenError> {
    if let Some(dir) = paths
        .target_extracted_dir
        .as_deref()
        .filter(|d| std::fs::metadata(d.join("meshes")).is_ok_and(|meta| meta.is_dir()))
    {
        return Ok(vec![dir.to_path_buf()]);
    }
    Ok(open_store_archives(&paths.target_data_dir)?.unwrap_or_default())
}

pub fn target_lod_asset_dirs(paths: &RegenPaths) -> Result<Vec<PathBuf>, RegenError> {
    target_lod_asset_dirs_with(paths, &|data_dir| {
        conversion_native::target_assets::official_archives(data_dir).map(Some).map_err(native)
    })
}

fn world_texture_dirs(output_dir: &Path, world: &str) -> Vec<PathBuf> {
    let wanted = world.to_lowercase();
    sorted_entries(&output_dir.join("Textures").join("Terrain"))
        .into_iter()
        .map(|e| e.path())
        .filter(|dir| source_vfs::is_dir(&dir) && dir.file_name().map(|n| n.to_string_lossy().to_lowercase()) == Some(wanted.clone()))
        .collect()
}

fn data_relative(output_dir: &Path, path: &Path) -> String {
    path.strip_prefix(output_dir)
        .unwrap_or(path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

fn lod_family_files(output_dir: &Path, world_dir: &Path) -> Result<Vec<PathBuf>, RegenError> {
    let files: Vec<PathBuf> = walkdir::WalkDir::new(world_dir)
        .sort_by_file_name()
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .map(|e| e.into_path())
        .collect();
    let entries: Vec<ArchiveEntry> =
        files.iter().map(|f| ArchiveEntry { relative_path: data_relative(output_dir, f), source_path: f.clone(), size: 0 }).collect();
    let plans = plan_archive_outputs("", &entries, "ba2", "", None, Some("fo4"), true)?;
    let lod_files: std::collections::HashSet<String> =
        plans.iter().filter(|p| p.family == "LOD").flat_map(|p| p.entries.iter().map(|e| e.relative_path.clone())).collect();
    Ok(files.into_iter().filter(|f| lod_files.contains(&data_relative(output_dir, f))).collect())
}

/// Includes `LODSettings/<world>.lod` (what [`remove_world_lod_outputs`] clears) and lodgen's
/// `LODGen/<world>.objects.report.json`.
fn world_lod_outputs(output_dir: &Path, world: &str) -> Result<Vec<PathBuf>, RegenError> {
    let wanted = world.to_lowercase();
    let mut outputs = Vec::new();
    for entry in sorted_entries(&output_dir.join("Meshes").join("Terrain")) {
        if source_vfs::is_dir(&entry.path()) && entry.file_name().to_string_lossy().to_lowercase() == wanted {
            outputs.extend(
                walkdir::WalkDir::new(entry.path())
                    .sort_by_file_name()
                    .into_iter()
                    .filter_map(Result::ok)
                    .filter(|e| e.file_type().is_file())
                    .map(|e| e.into_path()),
            );
        }
    }
    for world_dir in world_texture_dirs(output_dir, world) {
        outputs.extend(lod_family_files(output_dir, &world_dir)?);
    }
    for (dir, name) in [("LODSettings", format!("{world}.lod")), ("LODGen", format!("{world}.objects.report.json"))] {
        let name = name.to_lowercase();
        for entry in sorted_entries(&output_dir.join(dir)) {
            if source_vfs::is_file(&entry.path()) && entry.file_name().to_string_lossy().to_lowercase() == name {
                outputs.push(entry.path());
            }
        }
    }
    Ok(outputs)
}

/// Every LOD file is receipted by a sink at `<mod_root>/data`. With the run's `archive`, each file also goes to the
/// spill as it is written, so the pack step does not read LOD output back.
///
/// Every tile's key folds in what LOD reads besides its world's settings: the plugin, the source BTO tree (FO76 object
/// LOD), and the mod's mesh, texture and material folders it bakes from (LOD's own `Meshes/Terrain` and
/// `Textures/Terrain` output roots left out). The target-game asset dirs are a fixed install and stay out.
/// shortcut: the folders enter by (path, size, mtime), so a stage that rewrites identical bytes every run (precombines,
/// HKX passes) changes the key. LOD tiles are not cached: each world's outputs are cleared before it generates.
pub fn lod_stage_jobs(
    mod_root: &Path,
    source: &dyn LodWorldSource,
    source_data_dir: Option<&Path>,
    archive: Option<Arc<dyn regen_core::ArchiveSink>>,
) -> LodJobs {
    let mut hasher = blake3::Hasher::new();
    hasher.update(&source.fingerprint());
    hasher.update(&tree_fingerprint(&mod_root.join("Terrain"), &[]));
    if let Some(dir) = source_data_dir {
        hasher.update(&tree_fingerprint(&dir.join("Meshes").join("Terrain"), &[]));
    }
    let data = mod_root.join("data");
    for folder in ["Meshes", "Textures", "Materials"] {
        hasher.update(&tree_fingerprint(&data.join(folder), &["meshes/terrain/", "textures/terrain/"]));
    }
    let sink = Arc::new(regen_core::Sink::new(data.clone(), archive));
    LodJobs { sink, inputs: *hasher.finalize().as_bytes(), ..LodJobs::local(&data) }
}

/// blake3 of every file under `root` as (data-relative lowercased path, size, mtime), sorted; files under any `skip`
/// prefix (relative to `root`'s parent, lowercased) are left out. A missing root hashes as empty.
pub fn tree_fingerprint(root: &Path, skip: &[&str]) -> [u8; 32] {
    let base = root.parent().unwrap_or(root);
    let mut hasher = blake3::Hasher::new();
    let skipped = |relative: &str| skip.iter().any(|prefix| relative.starts_with(prefix));
    let mut hash_file = |relative: &str, len: u64, modified: Option<std::time::SystemTime>| {
        let mtime = modified.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).unwrap_or_default();
        hasher.update(relative.as_bytes());
        hasher.update(&len.to_le_bytes());
        hasher.update(&mtime.as_nanos().to_le_bytes());
    };
    if source_vfs::overlaps_mount(root) {
        let mut files = source_vfs::walk_files(root);
        files.sort();
        for path in files {
            let relative = data_relative(base, &path).to_lowercase();
            if !skipped(&relative) && let Ok(len) = source_vfs::len(&path) {
                hash_file(&relative, len, source_vfs::modified(&path).ok());
            }
        }
    } else {
        // Sorting siblings in a depth-first walk visits files in PathBuf's component order.
        let files = walkdir::WalkDir::new(root).sort_by_file_name().into_iter().filter_entry(|entry| {
            if skip.is_empty() || !entry.file_type().is_dir() { return true }
            let mut relative = data_relative(base, entry.path()).to_lowercase();
            relative.push('/');
            !skipped(&relative)
        });
        for entry in files.flatten().filter(|entry| entry.file_type().is_file()) {
            let relative = data_relative(base, entry.path()).to_lowercase();
            if !skipped(&relative) && let Ok(meta) = entry.metadata() {
                hash_file(&relative, meta.len(), meta.modified().ok());
            }
        }
    }
    *hasher.finalize().as_bytes()
}

pub fn store_lod_receipts(mod_root: &Path, jobs: &LodJobs) -> Result<(), RegenError> {
    Ok(regen_core::sink::store_receipts(mod_root, &jobs.sink.receipts())?)
}

/// What a world writes outside its tiles (object BTOs from source tiles, atlas pages, `.lod`,
/// billboards) is receipted under one world job.
fn world_job_ref(world: &str, settings: &Value, jobs: &LodJobs) -> JobRef {
    // The worker count never changes a file's bytes, so it stays out of the key.
    let mut settings = settings.clone();
    if let Some(global) = settings.get_mut("global").and_then(Value::as_object_mut) {
        global.remove("workers");
    }
    let mut hasher = blake3::Hasher::new();
    hasher.update(settings.to_string().as_bytes());
    // The terrain height sources are files the settings name: their bytes, not their paths.
    for name in ["btd_path", "btd4_path"] {
        let file = settings["terrain"][name].as_str().filter(|path| !path.is_empty());
        hasher.update(&file.map_or([0; 32], |path| regen_core::jobs::input_fingerprint(Path::new(path))));
    }
    let settings_key = *hasher.finalize().as_bytes();
    let params = format!("world|{}", world.to_lowercase());
    JobRef { kind: JobKind::LodTile, key: JobKey::new(JobKind::LodTile, params.as_bytes(), &[settings_key, jobs.inputs]) }
}

/// A written file becomes `by`'s; a path a tile already holds keeps its receipt.
fn adopt(sink: &Sink, path: &Path, by: JobRef) -> Result<(), RegenError> {
    let Ok(relative) = path.strip_prefix(sink.data_root()) else { return Ok(()) };
    let at = DataPath::new(&relative.to_string_lossy()).map_err(|e| native(e.to_string()))?;
    match sink.adopt(&at, by) {
        Ok(_) | Err(SinkError::Duplicate { .. }) => Ok(()),
        Err(error) => Err(native(format!("LOD sink: {error}"))),
    }
}

fn remove_world_lod_outputs(output_dir: &Path, world: &str, runner: &Runner) -> Result<(), RegenError> {
    let removed = clear_world_lod_outputs(output_dir, world)?;
    if removed > 0 {
        runner.emit_log(LogLevel::Info, &format!("lodgen {world}: removed {removed} stale world LOD output(s)"));
    }
    Ok(())
}

pub(crate) fn clear_world_lod_outputs(output_dir: &Path, world: &str) -> Result<usize, RegenError> {
    let wanted = world.to_lowercase();
    let mut removed = 0usize;

    let mesh_terrain_root = output_dir.join("Meshes").join("Terrain");
    for entry in sorted_entries(&mesh_terrain_root) {
        if source_vfs::is_dir(&entry.path()) && entry.file_name().to_string_lossy().to_lowercase() == wanted {
            crate::util::named_fs::remove_dir_all(entry.path())?;
            removed += 1;
        }
    }

    for world_dir in world_texture_dirs(output_dir, world) {
        for file in lod_family_files(output_dir, &world_dir)? {
            crate::util::named_fs::remove_file(&file)?;
            removed += 1;
        }
        let mut dirs: Vec<PathBuf> = walkdir::WalkDir::new(&world_dir)
            .min_depth(1)
            .into_iter()
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_dir())
            .map(|e| e.into_path())
            .collect();
        dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
        for dir in dirs {
            let _ = fs::remove_dir(dir);
        }
        let _ = fs::remove_dir(&world_dir);
    }

    let lodsettings_name = format!("{world}.lod").to_lowercase();
    for entry in sorted_entries(&output_dir.join("LODSettings")) {
        if source_vfs::is_file(&entry.path()) && entry.file_name().to_string_lossy().to_lowercase() == lodsettings_name {
            crate::util::named_fs::remove_file(entry.path())?;
            removed += 1;
        }
    }
    Ok(removed)
}

fn resolve_world_btd(
    world_settings: &mut Value,
    world: &str,
    fo76_data_dir: Option<&Path>,
    source_data_dir: Option<&Path>,
    runner: &Runner,
    mod_root: &Path,
) {
    let Some(terrain) = world_settings.get_mut("terrain").and_then(Value::as_object_mut) else { return };
    if let Some(sidecar) = world_btd4_sidecar(mod_root, world).filter(|p| source_vfs::is_file(&p.with_extension("uterrain"))) {
        terrain.insert("source".into(), json!("btd4"));
        terrain.insert("btd4_path".into(), json!(sidecar.to_string_lossy()));
        runner.emit_log(LogLevel::Info, &format!("lodgen {world}: terrain LOD geometry and PBR materials from {}", sidecar.display()));
        return;
    }
    if lower_str(terrain.get("source"), "land") != "btd" {
        return;
    }
    if !terrain.get("btd4_path").is_some_and(truthy)
        && let Some(sidecar) = world_btd4_sidecar(mod_root, world)
    {
        terrain.insert("btd4_path".into(), json!(sidecar.to_string_lossy()));
    }
    if terrain.get("btd_path").is_some_and(truthy) {
        return;
    }
    let found = resolve_fo76_btd_paths(None, source_data_dir, fo76_data_dir);
    let btd = found.paths.iter().find(|p| fo76_worldspace_editor_id_from_btd(p).to_lowercase() == world.to_lowercase());
    match btd {
        None => {
            terrain.insert("source".into(), json!("land"));
            runner.emit_log(LogLevel::Warn, &format!("lodgen {world}: no FO76 BTD for this worldspace; terrain LOD uses LAND"));
        }
        Some(btd) => {
            terrain.insert("btd_path".into(), json!(btd.to_string_lossy()));
            runner.emit_log(LogLevel::Info, &format!("lodgen {world}: terrain LOD heights from {}", btd.display()));
        }
    }
}

fn audit_instanced_lod(output_dir: &Path, world: &str, runner: &Runner, backend: &dyn RegenBackend) -> Result<(), RegenError> {
    let meshes_terrain = output_dir.join("Meshes").join("Terrain");
    let mut objects_dir = meshes_terrain.join(world).join("Objects");
    for entry in sorted_entries(&meshes_terrain) {
        if entry.file_name().to_string_lossy().to_lowercase() == world.to_lowercase() && source_vfs::is_dir(&entry.path().join("Objects")) {
            objects_dir = entry.path().join("Objects");
            break;
        }
    }
    if !source_vfs::is_dir(&objects_dir) {
        return Err(native(format!("lodgen {world}: instanced object LOD wrote no tiles under {}", objects_dir.display())));
    }
    let (summary, _) = backend.audit_object_lod_tiles(&objects_dir)?;
    runner.emit_log(
        LogLevel::Info,
        &format!(
            "lodgen {world}: instance audit: {} tile(s), {} group(s), {} instance(s)",
            summary.tiles, summary.instance_pairs, summary.instances
        ),
    );
    if summary.instance_pairs == 0 {
        let reasons = instance_reject_totals(output_dir, world);
        return Err(native(format!(
            "lodgen {world}: instanced object LOD wrote no instance groups; every object stayed merged (reasons: {})",
            if reasons.is_empty() { "none recorded" } else { &reasons }
        )));
    }
    let problems = summary.with_instance_problems;
    let conflicts = &summary.instance_object_conflicts;
    if problems > 0 || !conflicts.is_empty() {
        let samples = summary.instance_problem_samples.join("; ");
        let ids = conflicts.iter().take(20).map(u32::to_string).collect::<Vec<_>>().join(", ");
        let mut message = format!("lodgen {world}: instanced LOD breaks the engine's instance contract: {problems} tile(s) with problems");
        if !samples.is_empty() {
            message.push_str(&format!(" ({samples})"));
        }
        if !conflicts.is_empty() {
            message.push_str(&format!("; object id(s) {ids} name more than one mesh"));
        }
        return Err(native(message));
    }
    Ok(())
}

/// Lodgen's atlas-map intermediates are baked into the BTOs and must not reach the BA2 packer.
fn remove_atlas_intermediates(output_dir: &Path, world: &str, runner: &Runner) {
    let terrain_root = output_dir.join("Textures").join("Terrain");
    let objects_dir = sorted_entries(&terrain_root)
        .into_iter()
        .filter(|w| source_vfs::is_dir(&w.path()) && w.file_name().to_string_lossy().to_lowercase() == world.to_lowercase())
        .find_map(|w| {
            sorted_entries(&w.path())
                .into_iter()
                .find(|c| source_vfs::is_dir(&c.path()) && c.file_name().to_string_lossy().to_lowercase() == "objects")
                .map(|c| c.path())
        });
    let Some(objects_dir) = objects_dir else { return };
    for (suffix, label) in [(".txt", "atlas-map intermediate"), (".meta.json", "atlas cache metadata")] {
        for entry in sorted_entries(&objects_dir) {
            let name = entry.file_name().to_string_lossy().into_owned();
            let lower = name.to_lowercase();
            if !lower.ends_with(suffix) || lower.ends_with(".instancearray.txt") || !source_vfs::is_file(&entry.path()) {
                continue;
            }
            let _ = fs::remove_file(entry.path());
            runner.emit_log(LogLevel::Info, &format!("lodgen: removed {label} {name}"));
        }
    }
}

/// Its unit is one percent of one worldspace.
pub const LOD_PHASE_NAME: &str = "Generate LOD";
const LOD_WORLD_UNITS: u64 = 100;

/// Folds lodgen's 0..1 fractions into one monotone share of a worldspace. Every pass (terrain, object
/// scan, object conversion) restarts at 0 and the pass count is not known up front, so each pass gets
/// half of what the earlier ones left; the world's last unit is credited when lodgen returns.
#[derive(Default)]
pub struct WorldShare {
    passes_done: i32,
    last: f32,
    best: f64,
}

impl WorldShare {
    pub fn advance(&mut self, frac: f32) -> f64 {
        let frac = frac.clamp(0.0, 1.0);
        if frac + 0.3 < self.last {
            self.passes_done += 1;
        }
        self.last = frac;
        let base = 1.0 - 0.5f64.powi(self.passes_done);
        self.best = self.best.max(base + f64::from(frac) * 0.5f64.powi(self.passes_done + 1));
        self.best
    }
}

/// `(total_items, completed_items)` after `share` (0..=1) of the worldspace at `world_index` of `world_count`.
pub fn lod_item_counts(world_index: usize, world_count: usize, share: f64) -> (u64, u64) {
    let finished = world_index as u64 * LOD_WORLD_UNITS;
    let within = (share.clamp(0.0, 1.0) * LOD_WORLD_UNITS as f64).floor() as u64;
    (world_count as u64 * LOD_WORLD_UNITS, finished + within.min(LOD_WORLD_UNITS))
}

fn emit_lod_items(runner: &Runner, world: &str, world_index: usize, world_count: usize, share: f64, detail: &str) {
    let (total_items, completed_items) = lod_item_counts(world_index, world_count, share);
    runner.emit_item_progress(&PhaseProgress {
        phase_name: LOD_PHASE_NAME.to_string(),
        total_items,
        completed_items,
        current_item: format!("{world}: {detail}"),
        status: PhaseStatus::Running,
        ..PhaseProgress::default()
    });
}

struct LogProgress<'a> {
    runner: &'a Runner<'a>,
    world: &'a str,
    world_index: usize,
    world_count: usize,
    share: WorldShare,
}

impl Progress for LogProgress<'_> {
    fn report(&mut self, msg: &str, frac: f32) {
        self.runner.emit_log(LogLevel::Info, &format!("lodgen {}: {msg} {:.0}%", self.world, f64::from(frac) * 100.0));
        let share = self.share.advance(frac);
        emit_lod_items(self.runner, self.world, self.world_index, self.world_count, share, msg);
    }
}

struct BillboardProgress<'a> {
    runner: &'a Runner<'a>,
    world: &'a str,
}

impl Progress for BillboardProgress<'_> {
    fn report(&mut self, msg: &str, frac: f32) {
        self.runner.emit_log(LogLevel::Info, &format!("lodgen {}: billboard {msg} {:.0}%", self.world, f64::from(frac) * 100.0));
    }
}


pub struct GenerateLodArgs<'a> {
    pub mod_root: &'a Path,
    pub worldspaces: &'a [String],
    pub working_esm: &'a Path,
    pub asset_dirs: &'a [PathBuf],
    pub settings: &'a Value,
    pub source_data_dir: Option<&'a Path>,
    pub fo76_profile: bool,
    pub object_lod_overlay: Option<&'a Path>,
    pub fo76_data_dir: Option<&'a Path>,
    pub jobs: &'a LodJobs,
    /// The final plugin's records in memory; `None` reads `working_esm`.
    pub held: Option<&'a dyn LodWorldSource>,
}

/// Records come only from `working_esm`; meshes and textures resolve from the output first, then `asset_dirs`.
pub fn run_generate_lod(args: &GenerateLodArgs, runner: &Runner, backend: &dyn RegenBackend) -> Result<(), RegenError> {
    let output_dir = args.mod_root.join("data");
    let mut data_dirs = vec![output_dir.clone()];
    data_dirs.extend(output_lod_archives(args.mod_root));
    data_dirs.extend(args.asset_dirs.iter().cloned());
    let lod_paths = LodPaths { data_dirs, output_dir: output_dir.clone(), source_data_dir: args.source_data_dir.map(Path::to_path_buf) };
    let _asset_sources = lodgen_native::asset_source::retain(&lod_paths.data_dirs);

    for (world_index, world) in args.worldspaces.iter().enumerate() {
        let world_count = args.worldspaces.len();
        emit_lod_items(runner, world, world_index, world_count, 0.0, "starting");
        remove_world_lod_outputs(&output_dir, world, runner)?;
        let mut world_settings = args.settings.clone();
        let root = world_settings.as_object_mut().ok_or_else(|| native("lod settings must be an object"))?;
        object_entry(root, "global").insert("worldspaces".into(), json!([world]));
        object_entry(root, "objects");
        if args.fo76_profile && world.to_lowercase() != "appalachia" {
            let global = object_entry(root, "global");
            for key in ["stride", "southwest_cell", "bounds"] {
                global.insert(key.into(), Value::Null);
            }
        }
        resolve_world_btd(&mut world_settings, world, args.fo76_data_dir, args.source_data_dir, runner, args.mod_root);

        let root = world_settings.as_object_mut().expect("object");
        let object_source = lower_str(root["objects"].get("source"), "records");
        if args.fo76_profile && FO76_BTO_SOURCES.contains(&object_source.as_str()) {
            let source_bto_count = match args.source_data_dir {
                Some(dir) => backend.count_fo76_bto_tiles(dir, world)?,
                None => 0,
            };
            if source_bto_count == 0 {
                object_entry(root, "global").insert("generate_trees".into(), json!(true));
                let objects = object_entry(root, "objects");
                objects.insert("source".into(), json!("records"));
                objects.insert("fo76_bto_atlas_pages".into(), json!(false));
                objects.insert("fo76_bto_merge_atlassed_shapes".into(), json!(false));
                objects.insert("fo76_bto_tree_billboard_from_lod".into(), Value::Null);
                object_entry(root, "trees").insert("trees_3d".into(), json!(true));
                runner.emit_log(LogLevel::Warn, &format!("lodgen {world}: no matching extracted source BTOs; using record object LOD"));
            } else {
                runner.emit_log(
                    LogLevel::Info,
                    &format!("lodgen {world}: using {source_bto_count} extracted source BTO tile(s) for {object_source}"),
                );
            }
        }
        let objects = &world_settings["objects"];
        if lower_str(objects.get("source"), "") == "fo76_bto_atlas"
            && objects.get("fo76_bto_tree_billboard_from_lod").is_some_and(|v| !v.is_null())
            && args.source_data_dir.is_some()
        {
            let source_dir = args.source_data_dir.expect("checked above");
            let mut billboard_dirs = vec![source_dir.to_path_buf(), output_dir.clone()];
            billboard_dirs.extend(args.asset_dirs.iter().cloned());
            let billboard_settings = lod_settings_from_value(&world_settings)?;
            let generated = backend.generate_fo76_bto_tree_billboards(
                world,
                &billboard_settings,
                source_dir,
                &billboard_dirs,
                &output_dir,
                &mut BillboardProgress { runner, world },
            );
            match generated {
                Ok(Some((manifest, species))) => {
                    runner.emit_log(
                        LogLevel::Info,
                        &format!("lodgen {world}: billboard manifest species={species} path={}", manifest.display()),
                    );
                    let by = world_job_ref(world, &world_settings, args.jobs);
                    for path in crate::regen::billboards::billboard_outputs(&output_dir, world, &manifest) {
                        adopt(&args.jobs.sink, &path, by)?;
                    }
                }
                Ok(None) => {}
                Err(BillboardError::Unavailable(reason)) => {
                    runner.emit_log(LogLevel::Warn, &format!("lodgen {world}: billboard manifest not generated: {reason}"));
                }
                Err(BillboardError::Failed(reason)) => return Err(native(reason)),
            }
        }

        runner.emit_log(LogLevel::Info, &format!("lodgen: generating LOD for {world}"));
        let lod_settings = lod_settings_from_value(&world_settings)?;
        let result = backend.generate_lod(
            world,
            &lod_settings,
            Some(args.working_esm),
            args.object_lod_overlay,
            args.held,
            &lod_paths,
            args.jobs,
            &mut LogProgress { runner, world, world_index, world_count, share: WorldShare::default() },
        )?;
        emit_lod_items(runner, world, world_index, world_count, 1.0, "generated");
        runner.emit_log(
            LogLevel::Info,
            &format!(
                "lodgen {world}: btr={} bto={} dds={} lod_written={} warnings={}",
                result.btr,
                result.bto,
                result.dds,
                if result.lod_written { "True" } else { "False" },
                result.warnings.len()
            ),
        );
        let world_global = &world_settings["global"];
        let flag = |key: &str| world_global.get(key).is_none_or(truthy);
        if flag("generate_terrain") && result.btr == 0 {
            return Err(native(format!("lodgen {world}: terrain LOD was enabled but generated no BTR files")));
        }
        if flag("write_lodsettings") && !result.lod_written {
            return Err(native(format!("lodgen {world}: LOD settings output was enabled but no .lod file was written")));
        }
        for warning in &result.warnings {
            runner.emit_log(LogLevel::Warn, &format!("lodgen {world}: {warning}"));
        }
        let objects = &world_settings["objects"];
        if lower_str(objects.get("source"), "") == "fo76_bto_instanced" || objects.get("instance_records").is_some_and(truthy) {
            audit_instanced_lod(&output_dir, world, runner, backend)?;
        }
        remove_atlas_intermediates(&output_dir, world, runner);
        let by = world_job_ref(world, &world_settings, args.jobs);
        let outputs = world_lod_outputs(&output_dir, world)?;
        let workers = world_settings["global"]["workers"].as_u64().map(|w| w as usize);
        // Hashing re-reads every fresh file, so it runs on the pool like the tiles.
        mk_core::worker_pool::install(workers, || {
            use rayon::prelude::*;
            outputs.par_iter().try_for_each(|path| adopt(&args.jobs.sink, path, by))
        })
        .map_err(|e| native(e.to_string()))??;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn run_existing_lodgen(
    paths: &RegenPaths,
    options: &RegenOptions,
    plugin_names: &[String],
    runner: &Runner,
    lod_settings: Option<&Value>,
    lod_worldspaces: Option<&[String]>,
    resolved_workers: usize,
    pair_id: &str,
    backend: &dyn RegenBackend,
) -> Result<(), RegenError> {
    let Some(prepared) = prepare_lod_generation_settings(options, lod_settings, lod_worldspaces, resolved_workers, pair_id)? else {
        return Err(native(format!(
            "Resume from LODGen requires lod_mode generate/hybrid/hybrid-atlas/hybrid-instanced, got {}",
            py_str_repr(options.lod_mode.as_str())
        )));
    };
    let plugin_file = Path::new(&plugin_names[0]).file_name().map(PathBuf::from).unwrap_or_default();
    let working_esm = paths.output_root.join(plugin_file);
    if !source_vfs::is_file(&working_esm) {
        return Err(RegenError::NotFound(format!("LOD generation requires the built plugin before lodgen: {}", working_esm.display())));
    }
    let worldspaces = resolve_lod_worldspaces(&prepared.worldspaces, prepared.discover_worldspaces, &prepared.only_worldspaces, &working_esm, None, runner, backend)?;
    let jobs = lod_stage_jobs(&paths.output_root, &BuiltPlugin { esm: &working_esm, overlay: None, master_dirs: &[] }, Some(&paths.source_extracted_dir), None);
    run_generate_lod(
        &GenerateLodArgs {
            mod_root: &paths.output_root,
            worldspaces: &worldspaces,
            working_esm: &working_esm,
            asset_dirs: &target_lod_asset_dirs(paths)?,
            settings: &prepared.settings,
            source_data_dir: Some(&paths.source_extracted_dir),
            fo76_profile: pair_id == DEFAULT_PAIR_ID,
            object_lod_overlay: None,
            fo76_data_dir: Some(&paths.source_data_dir),
            jobs: &jobs,
            held: None,
        },
        runner,
        backend,
    )?;
    store_lod_receipts(&paths.output_root, &jobs)
}

/// The written plugin keeps the name and extension it is published under: a user mod's `.esp` stays `.esp`.
pub(crate) fn built_plugin_path(mod_root: &Path, plugin_name: &str) -> PathBuf {
    let name = Path::new(plugin_name);
    match (name.file_name(), name.extension()) {
        (Some(file), Some(_)) => mod_root.join(file),
        _ => mod_root.join(format!("{}.esm", name.file_stem().unwrap_or_default().to_string_lossy())),
    }
}

pub struct LodHook<'a> {
    pub paths: &'a RegenPaths,
    pub options: &'a RegenOptions,
    pub plugin_names: &'a [String],
    pub prepared: &'a PreparedLod,
    pub pair_id: &'a str,
    pub object_lod_overlay: &'a Path,
    pub use_object_lod_overlay: bool,
    /// `not port_options.convert_terrain`.
    pub preserve_terrain_assets: bool,
}

impl LodHook<'_> {
    /// `land_cache_snapshotted` is shared with the land-cache hook. `records` are the final plugin's LOD records when
    /// Finalize kept them; LOD then enumerates from memory instead of re-opening the written ESM.
    pub fn run(
        &self,
        mod_root: &Path,
        land_cache_snapshotted: &mut bool,
        runner: &Runner,
        backend: &dyn RegenBackend,
        records: Option<Arc<ParsedPlugin>>,
        archive: Option<Arc<dyn regen_core::ArchiveSink>>,
    ) -> Result<(), RegenError> {
        let source_data = Some(self.paths.source_data_dir.as_path());
        let extracted = &self.paths.source_extracted_dir;
        if self.options.write_land_cache && !self.options.re_use_land && !*land_cache_snapshotted {
            *land_cache_snapshotted = snapshot_land_cache(mod_root, self.plugin_names, source_data, extracted)?;
        }
        let working_esm = built_plugin_path(mod_root, &self.plugin_names[0]);
        if !source_vfs::is_file(&working_esm) {
            return Err(RegenError::NotFound(format!("LOD generation requires the built plugin before lodgen: {}", working_esm.display())));
        }
        let mut overlay_for_lod = None;
        if self.use_object_lod_overlay && source_vfs::is_file(&self.object_lod_overlay) {
            bind_object_lod_overlay_to_plugin(self.object_lod_overlay, &working_esm)?;
            overlay_for_lod = Some(self.object_lod_overlay);
        }
        // Kept beside the plugin (and deployed with it): a later LOD over a load order holding this plugin
        // (the Load Order LOD tool, a user mod's master LOD) gives its refs the same virtual LOD bases.
        let kept_overlay = lodgen_native::input::persisted_object_lod_overlay(&working_esm);
        match overlay_for_lod {
            Some(overlay) => source_vfs::copy(overlay, &kept_overlay).map(drop)?,
            None => unlink_if_present(&kept_overlay)?,
        }
        let user_mod = self.paths.user_mod.as_ref();
        let master_worlds = match user_mod {
            Some(user_mod) => master_lod_worlds(user_mod, &working_esm, runner)?,
            None => Vec::new(),
        };
        let own_worldspaces = match user_mod {
            Some(_) => {
                let own = user_mod_lod_worldspaces(&working_esm, backend)?;
                if own.is_empty() && master_worlds.is_empty() {
                    runner.emit_log(LogLevel::Info, "lodgen: the mod has no worldspace of its own; no LOD to generate");
                    return Ok(());
                }
                Some(own)
            }
            None => None,
        };
        // The converted base the mod masters on resolves the base objects and LTEX its worlds use.
        let base_root = user_mod.and_then(|user_mod| user_mod.base_plugin.as_deref()).and_then(Path::parent);
        let master_dirs: Vec<PathBuf> = base_root.map(Path::to_path_buf).into_iter().collect();
        let held = records
            .map(|records| HeldPlugin::new(records, &working_esm, overlay_for_lod))
            .transpose()
            .map_err(|e| native(e.to_string()))?;
        let built = BuiltPlugin { esm: &working_esm, overlay: overlay_for_lod, master_dirs: &master_dirs };
        let held = match held.as_ref() {
            Some(held) => Some(held as &dyn LodWorldSource),
            None => (!master_dirs.is_empty()).then_some(&built as &dyn LodWorldSource),
        };
        let worldspaces = match &own_worldspaces {
            Some(own) if own.is_empty() => Vec::new(),
            Some(own) => resolve_lod_worldspaces(own, false, &[], &working_esm, held, runner, backend)?,
            None => resolve_lod_worldspaces(
                &self.prepared.worldspaces,
                self.prepared.discover_worldspaces,
                &self.prepared.only_worldspaces,
                &working_esm,
                held,
                runner,
                backend,
            )?,
        };
        let jobs = lod_stage_jobs(mod_root, &built, Some(extracted), archive);
        let base_asset_dirs: Vec<PathBuf> = base_root
            .map(|root| source_vfs::is_dir(&root.join("data")).then(|| root.join("data")).into_iter().chain(output_lod_archives(root)).collect())
            .unwrap_or_default();
        let generated = target_lod_asset_dirs(self.paths).map(|target| [base_asset_dirs, target].concat()).and_then(|asset_dirs| {
            let own = GenerateLodArgs {
                mod_root,
                worldspaces: &worldspaces,
                working_esm: &working_esm,
                asset_dirs: &asset_dirs,
                settings: &self.prepared.settings,
                source_data_dir: Some(extracted),
                fo76_profile: self.pair_id == DEFAULT_PAIR_ID,
                object_lod_overlay: overlay_for_lod,
                fo76_data_dir: source_data,
                jobs: &jobs,
                held,
            };
            if !worldspaces.is_empty() {
                run_generate_lod(&own, runner, backend)?;
            }
            if master_worlds.is_empty() {
                return Ok(());
            }
            let search: Vec<&Path> = [mod_root].into_iter().chain(base_root).chain([self.paths.target_data_dir.as_path()]).collect();
            let plugins = master_lod_load_order(&working_esm, &search)?;
            let order = lodgen_native::input::LoadOrderPlugins::open(&plugins).map_err(native)?;
            for world in &master_worlds {
                let merged = order.world(world).map_err(native)?;
                let mut settings = self.prepared.settings.clone();
                let root = settings.as_object_mut().ok_or_else(|| native("lod settings must be an object"))?;
                object_entry(root, "global").insert("generate_terrain".into(), json!(merged.edits_land));
                if !merged.edits_land
                    && let Some(base_data) = base_root.map(|root| root.join("data"))
                {
                    crate::regen::load_order_lod::pin_installed_grid(&mut settings, &base_data, world, &merged, &mut |line| {
                        runner.emit_log(LogLevel::Info, &format!("lodgen {line}"))
                    })?;
                }
                runner.emit_log(
                    LogLevel::Info,
                    &format!(
                        "lodgen {world}: base world the mod changes; LOD over {} plugins (refs per plugin: {:?}), terrain LOD {}",
                        plugins.len(),
                        merged.refs_by_plugin,
                        if merged.edits_land { "regenerated (the mod changes LAND)" } else { "kept from the base" }
                    ),
                );
                let master = GenerateLodArgs {
                    worldspaces: std::slice::from_ref(world),
                    settings: &settings,
                    object_lod_overlay: None,
                    held: Some(&merged),
                    ..own
                };
                run_generate_lod(&master, runner, backend)?;
            }
            Ok(())
        });
        let cleared = remove_object_lod_overlay(self.object_lod_overlay);
        generated?;
        cleared?;
        if self.preserve_terrain_assets && *land_cache_snapshotted {
            let restored = restore_land_cache_terrain_assets_through(mod_root, &jobs.sink)?;
            if restored > 0 {
                runner.emit_log(LogLevel::Info, &format!("lodgen: restored {restored} pre-existing terrain asset(s)"));
            }
        }
        store_lod_receipts(mod_root, &jobs)
    }
}

#[cfg(test)]
mod user_mod_tests {
    use conv_core::plugin::{Plugin, Rec, Sub};

    fn wrld(form_id: u32, editor_id: &str) -> Rec {
        let edid = Sub { sig: *b"EDID", data: format!("{editor_id}\0").into_bytes() };
        Rec { sig: *b"WRLD", form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: vec![edid] }
    }

    #[test]
    fn the_master_lod_load_order_is_the_masters_found_then_the_mod() {
        let tmp = tempfile::tempdir().unwrap();
        let (game, base, out) = (tmp.path().join("game"), tmp.path().join("base"), tmp.path().join("out"));
        for (dir, name, masters) in [(&game, "Fallout4.esm", vec![]), (&base, "FNV.esm", vec!["Fallout4.esm"]), (&out, "Mod.esm", vec!["Fallout4.esm", "DLCMissing.esm", "FNV.esm"])] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join(name), Plugin::from_records(name, &masters, &[]).unwrap().bytes()).unwrap();
        }
        let order = super::master_lod_load_order(&out.join("Mod.esm"), &[&out, &base, &game]).unwrap();
        assert_eq!(order, [game.join("Fallout4.esm"), base.join("FNV.esm"), out.join("Mod.esm")]);
    }

    #[test]
    fn only_the_worldspaces_a_mastered_plugin_overrides_count_as_edited() {
        let plugin = Plugin::from_records("Mod.esm", &["FNV.esm"], &[wrld(0x0000_0F11, "WastelandNV"), wrld(0x0100_0800, "L15World")]).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("Mod.esm");
        std::fs::write(&path, plugin.bytes()).unwrap();
        assert_eq!(super::master_worldspaces(&path).unwrap(), ["WastelandNV"]);
    }
}

#[cfg(test)]
mod cache_key_tests {
    use super::tree_fingerprint;

    #[test]
    fn loose_and_mounted_inputs_have_the_same_order_metadata_and_shadowing() {
        use std::fs::{self, File, FileTimes};
        use std::io;
        use std::time::{Duration, SystemTime, UNIX_EPOCH};

        struct Archive(SystemTime);
        impl source_vfs::Source for Archive {
            fn read(&self, key: &str) -> io::Result<Vec<u8>> {
                self.has_file(key).then(|| b"archive".to_vec()).ok_or(io::ErrorKind::NotFound.into())
            }
            fn has_file(&self, key: &str) -> bool { matches!(key, "virtual.nif" | "shadow.nif") }
            fn has_dir(&self, key: &str) -> bool { key.is_empty() }
            fn keys_under(&self, prefix: &str) -> Vec<&str> {
                ["shadow.nif", "virtual.nif"].into_iter().filter(|name| name.starts_with(prefix)).collect()
            }
            fn modified(&self, _: &str) -> io::Result<SystemTime> { Ok(self.0) }
        }

        let tmp = tempfile::tempdir().unwrap();
        let meshes = tmp.path().join("Meshes");
        let skip = ["meshes/terrain/", "meshes/b"];
        fs::create_dir_all(meshes.join("a")).unwrap();
        fs::create_dir_all(meshes.join("Terrain")).unwrap();
        for rel in ["z.nif", "a.z", "a/Nested.nif", "B.nif", "Terrain/Generated.nif", "shadow.nif"] {
            fs::write(meshes.join(rel), rel.as_bytes()).unwrap();
        }
        let time = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let virtual_mesh = meshes.join("virtual.nif");
        fs::write(&virtual_mesh, b"archive").unwrap();
        File::options().write(true).open(&virtual_mesh).unwrap().set_times(FileTimes::new().set_modified(time)).unwrap();
        let loose = tree_fingerprint(&meshes, &skip);
        fs::remove_file(&virtual_mesh).unwrap();
        let _mount = source_vfs::mount(&meshes, std::sync::Arc::new(Archive(time)));
        assert_eq!(tree_fingerprint(&meshes, &skip), loose);
        let file = File::options().write(true).open(meshes.join("shadow.nif")).unwrap();
        file.set_times(FileTimes::new().set_modified(time)).unwrap();
        assert_ne!(tree_fingerprint(&meshes, &skip), loose, "an mtime-only change must invalidate the key");
    }

    #[test]
    fn the_tree_fingerprint_follows_every_file_but_the_skipped_roots() {
        let tmp = tempfile::tempdir().unwrap();
        let meshes = tmp.path().join("Meshes");
        let write = |relative: &str, bytes: &[u8]| {
            let path = tmp.path().join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        };
        write("Meshes/LOD/rock.nif", b"rock");
        let skip = ["meshes/terrain/"];
        let base = tree_fingerprint(&meshes, &skip);
        assert_eq!(base, tree_fingerprint(&meshes, &skip));
        write("Meshes/Terrain/Appalachia/Objects/a.bto", b"lod output");
        assert_eq!(base, tree_fingerprint(&meshes, &skip), "LOD's own outputs stay out");
        write("Meshes/LOD/rock.nif", b"another rock");
        let changed = tree_fingerprint(&meshes, &skip);
        assert_ne!(base, changed, "an input mesh changed");
        write("Meshes/LOD/tree.nif", b"tree");
        assert_ne!(changed, tree_fingerprint(&meshes, &skip), "a new input mesh");
        assert_ne!(tree_fingerprint(&tmp.path().join("missing"), &skip), changed);
    }
}
