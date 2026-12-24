//! Driver side of the `convert_terrain` phase. Writing the water manifest and the `ConversionRun` hand-off belong to the
//! unified driver.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::model::models::{AssetRef, ConversionContext, TerrainOptions};
use crate::model::{py_str, py_truthy};

const RUST_TRANSLATED_SOURCES: [&str; 4] = ["fnv", "fo3", "skyrimse", "oblivion"];
const BTD_SOURCES: [&str; 2] = ["fo76", "starfield"];

#[derive(Debug, thiserror::Error)]
pub enum TerrainError {
    #[error("FO76 BTD path does not exist: {0}")]
    BtdPathMissing(String),
    #[error("{0}")]
    NotFound(String),
    #[error("convert_terrain: {0} terrain conversion requires TerrainOptions.fo76_data_dir for installed source Data fallback reads")]
    MissingDataDir(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerrainDispatch {
    /// LAND is emitted by the Rust record translation; the phase does nothing.
    RustTranslated,
    Unsupported,
    Btd,
}

pub fn dispatch(source_game: &str) -> TerrainDispatch {
    let source = source_game.to_lowercase();
    if RUST_TRANSLATED_SOURCES.contains(&source.as_str()) {
        TerrainDispatch::RustTranslated
    } else if BTD_SOURCES.contains(&source.as_str()) {
        TerrainDispatch::Btd
    } else {
        TerrainDispatch::Unsupported
    }
}

/// `(level, message)` logged when the phase is skipped; `None` for the BTD path.
pub fn skip_message(source_game: &str) -> Option<(&'static str, String)> {
    let source = source_game.to_lowercase();
    match dispatch(source_game) {
        TerrainDispatch::RustTranslated => {
            Some(("INFO", format!("convert_terrain: {source} LAND is emitted by Rust translate_records")))
        }
        TerrainDispatch::Unsupported => {
            Some(("WARN", format!("convert_terrain: not implemented for source game '{source}', skipping")))
        }
        TerrainDispatch::Btd => None,
    }
}

/// Worldspace EditorID for a BTD file stem (`appalachia` is APPALACHIA, ...); other stems pass through.
pub fn fo76_worldspace_editor_id_from_btd(path: &Path) -> String {
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    match stem.to_lowercase().as_str() {
        "appalachia" => "APPALACHIA".into(),
        "exm1pittworldspace" => "EXM1PittWorldspace".into(),
        _ => stem,
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PathListResolution {
    pub paths: Vec<PathBuf>,
    pub candidates: Vec<PathBuf>,
}

fn unique(paths: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut seen = std::collections::HashSet::new();
    paths.into_iter().filter(|p| seen.insert(p.clone())).collect()
}

/// One `.btd` per worldspace under `Terrain/` of the source data dir, the extracted dir, then the data dir.
pub fn resolve_fo76_btd_paths(
    data_dir: Option<&Path>,
    extracted_dir: Option<&Path>,
    source_data_dir: Option<&Path>,
) -> PathListResolution {
    let roots = unique([source_data_dir, extracted_dir, data_dir].into_iter().flatten().filter(|p| !p.as_os_str().is_empty()).map(Path::to_path_buf));
    let mut candidates = Vec::new();
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut seen_worldspaces = std::collections::HashSet::new();
    for root in &roots {
        for terrain_dir in [root.join("Terrain"), root.join("terrain")] {
            candidates.push(terrain_dir.join("*.btd"));
            let Ok(read) = source_vfs::read_dir(&terrain_dir) else { continue };
            let mut found: Vec<PathBuf> = read
                .into_iter()
                .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("btd")) && source_vfs::is_file(&p))
                .collect();
            found.sort_by_key(|p| p.file_stem().map(|s| s.to_string_lossy().to_lowercase()));
            for path in found {
                if seen_worldspaces.insert(fo76_worldspace_editor_id_from_btd(&path).to_lowercase()) {
                    paths.push(path);
                }
            }
        }
    }
    PathListResolution { paths, candidates }
}

pub fn require_any_resolved(resolution: PathListResolution, label: &str) -> Result<Vec<PathBuf>, TerrainError> {
    if !resolution.paths.is_empty() {
        return Ok(resolution.paths);
    }
    let checked = resolution.candidates.iter().map(|p| format!("  - {}", p.display())).collect::<Vec<_>>().join("\n");
    let suffix = if checked.is_empty() {
        "; no candidate paths were configured".to_string()
    } else {
        format!("; checked:\n{checked}")
    };
    Err(TerrainError::NotFound(format!("{label} not found{suffix}")))
}

#[derive(Clone, Debug, PartialEq)]
pub struct BtdWorkItem {
    pub options: TerrainOptions,
    pub btd_path: PathBuf,
    pub worldspace_editor_id: String,
}

fn require_fo76_btd_paths(ctx: &ConversionContext, opts: &TerrainOptions) -> Result<Vec<PathBuf>, TerrainError> {
    if !opts.btd_path.is_empty() {
        let path = PathBuf::from(&opts.btd_path);
        return if source_vfs::is_file(&path) { Ok(vec![path]) } else { Err(TerrainError::BtdPathMissing(path.display().to_string())) };
    }
    let data_dir = (!opts.fo76_data_dir.is_empty()).then(|| PathBuf::from(&opts.fo76_data_dir));
    require_any_resolved(
        resolve_fo76_btd_paths(data_dir.as_deref(), None, ctx.source_data_dir.as_deref()),
        "FO76 BTD files",
    )
}

/// One work item per BTD worldspace; empty when the context has no terrain options.
pub fn fo76_btd_work_items(ctx: &ConversionContext) -> Result<Vec<BtdWorkItem>, TerrainError> {
    let Some(opts) = &ctx.terrain_options else { return Ok(Vec::new()) };
    let plugin_stem = ctx.output_plugin_name.rsplit_once('.').map_or(ctx.output_plugin_name.as_str(), |(stem, _)| stem);
    require_fo76_btd_paths(ctx, opts)?
        .into_iter()
        .map(|btd_path| {
            let worldspace = if opts.worldspace_editor_id.is_empty() {
                let from_btd = fo76_worldspace_editor_id_from_btd(&btd_path);
                if from_btd.is_empty() { plugin_stem.to_string() } else { from_btd }
            } else {
                opts.worldspace_editor_id.clone()
            };
            let mut options = opts.clone();
            options.btd_path = btd_path.display().to_string();
            options.source_worldspace_editor_id = if opts.source_worldspace_editor_id.is_empty() {
                worldspace.clone()
            } else {
                opts.source_worldspace_editor_id.clone()
            };
            options.worldspace_editor_id = worldspace.clone();
            Ok(BtdWorkItem { options, btd_path, worldspace_editor_id: worldspace })
        })
        .collect()
}

/// `terrain.fo76_btd.write_fo76_water_manifest` arguments; the caller runs it before the phase.
#[derive(Clone, Debug, PartialEq)]
pub struct WaterManifestRequest {
    pub source_worldspace_authoring_dir: String,
    pub output_manifest_path: String,
}

#[derive(Clone, Debug)]
pub struct TerrainRunPlan {
    pub source_extracted_dir: String,
    pub debug_output_dir: PathBuf,
    pub btd4_output_path: String,
    pub water_manifest: Option<WaterManifestRequest>,
    pub params: Map<String, Value>,
}

fn can_auto_write_water_manifest(source_worldspace_authoring_dir: &str) -> bool {
    if source_worldspace_authoring_dir.is_empty() {
        return false;
    }
    let path = Path::new(source_worldspace_authoring_dir);
    source_vfs::is_dir(&path)
        && path.parent().and_then(Path::file_name).is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("WRLD"))
}

/// Builds the native phase request for one work item. `shared_asset_conversion` is the context flag
/// that delegates grass asset conversion to the shared asset phases.
pub fn plan_native_run(
    ctx: &ConversionContext,
    item: &BtdWorkItem,
    shared_asset_conversion: bool,
) -> Result<TerrainRunPlan, TerrainError> {
    let opts = &item.options;
    let source = ctx.source_game.as_str();
    if opts.fo76_data_dir.is_empty() {
        return Err(TerrainError::MissingDataDir(source.to_uppercase()));
    }

    let source_extracted_dir = [
        Some(opts.source_extracted_dir.clone()).filter(|s| !s.is_empty()),
        ctx.source_data_dir.as_ref().map(|p| p.display().to_string()),
    ]
    .into_iter()
    .flatten()
    .next()
    .unwrap_or_default();
    let diagnostics_root = ctx.diagnostics_root.clone().unwrap_or_else(|| ctx.mod_path.clone());
    let terrain_debug_dir = diagnostics_root.join("debug").join("terrain");
    // Starfield worldspaces convert in batches, so each needs its own manifest and reports.
    let debug_output_dir = if source == "starfield" {
        terrain_debug_dir.join("worlds").join(&item.worldspace_editor_id)
    } else {
        terrain_debug_dir.clone()
    };

    let is_fo76 = source == "fo76";
    let authoring_dir = opts.source_worldspace_authoring_dir.clone();
    let water_manifest_path = if is_fo76 && opts.water_manifest_path.is_empty() {
        debug_output_dir.join("water_manifest.json").display().to_string()
    } else {
        opts.water_manifest_path.clone()
    };
    let water_manifest = (is_fo76
        && !water_manifest_path.is_empty()
        && (can_auto_write_water_manifest(&authoring_dir) || !opts.water_manifest_path.is_empty()))
    .then(|| WaterManifestRequest {
        source_worldspace_authoring_dir: authoring_dir.clone(),
        output_manifest_path: water_manifest_path.clone(),
    });

    let btd4_output_path = if opts.emit_btd4 {
        ctx.mod_path.join("Terrain").join(format!("{}.btd4", item.worldspace_editor_id)).display().to_string()
    } else {
        String::new()
    };
    let Value::Object(params) = json!({
        "source_game": ctx.source_game,
        "fo76_data_dir": opts.fo76_data_dir,
        "source_extracted_dir": source_extracted_dir,
        "btd_path": item.btd_path.display().to_string(),
        "output_authoring_dir": ctx.mod_path.join("yaml").display().to_string(),
        "plugin_name": ctx.output_plugin_name,
        "worldspace_editor_id": item.worldspace_editor_id,
        "resample_mode": opts.resample_mode,
        "btd4_output_path": btd4_output_path,
        "debug_output_dir": debug_output_dir.display().to_string(),
        "source_textures_dir": terrain_debug_dir.join("source_textures").display().to_string(),
        "emit_textures": opts.emit_textures,
        "write_materials": !shared_asset_conversion,
        "populate_grass_assets": opts.emit_textures,
        "convert_grass_assets": !shared_asset_conversion,
        "export_heightmap": opts.export_heightmap,
        "debug_flat_land": opts.debug_flat_land,
        "preserve_source_ids": ctx.preserve_source_ids,
        "conversion_workers": ctx.conversion_workers,
        "water_manifest_path": water_manifest_path,
        "source_worldspace_authoring_dir": authoring_dir,
        "heightmap_output_path": "",
    }) else {
        unreachable!("object literal")
    };
    Ok(TerrainRunPlan { source_extracted_dir, debug_output_dir, btd4_output_path, water_manifest, params })
}

/// The `(level, message)` summarising `btd4_verify_<worldspace>.json`.
pub fn btd4_verification_log(report_path: &Path) -> (&'static str, String) {
    let report: Option<Value> = source_vfs::read_to_string(report_path).ok().and_then(|t| serde_json::from_str(&t).ok());
    let Some(report) = report else {
        return ("WARN", format!("convert_terrain: BTD4 verification report missing at {}", report_path.display()));
    };
    let len = |key: &str| report.get(key).and_then(Value::as_array).map_or(0, Vec::len);
    let int = |key: &str| report.get(key).map_or(0, |v| v.as_f64().unwrap_or(0.0) as i64);
    let shown = |key: &str, default: &str| report.get(key).map_or_else(|| default.to_string(), py_str);
    let unresolved = len("unresolved_ltex_ids") + len("unresolved_grass_ids");
    let level = if unresolved == 0 && !report.get("grass_intervals_over_16_types").is_some_and(py_truthy) {
        "INFO"
    } else {
        "WARN"
    };
    (
        level,
        format!(
            "convert_terrain: BTD4 {} cells={} fallback={} edges_checked={} edge_mismatches={} unresolved_refs={unresolved} max_coarse_deviation={:.1} report={}",
            shown("worldspace_editor_id", "?"),
            shown("cells", "0"),
            shown("fallback_cells", "0"),
            shown("edges_checked", "0"),
            int("height_edge_mismatches") + int("color_edge_mismatches"),
            report.get("max_coarse_deviation").and_then(Value::as_f64).unwrap_or(0.0),
            report_path.display(),
        ),
    )
}

fn asset_key(source_path: &str) -> String {
    source_path.replace('\\', "/").trim().to_lowercase()
}

/// Grass assets listed in `texture_manifest.json` that `existing` does not hold yet, to queue for the
/// shared asset phases.
pub fn grass_assets_from_manifest(existing: &[AssetRef], manifest_path: &Path) -> Vec<AssetRef> {
    let Some(manifest) =
        source_vfs::read_to_string(manifest_path).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok())
    else {
        return Vec::new();
    };
    let mut seen: std::collections::HashSet<(String, String)> =
        existing.iter().map(|a| (a.asset_type.to_lowercase(), asset_key(&a.source_path))).collect();
    let text = |item: &Value, key: &str| item.get(key).and_then(Value::as_str).map(|s| s.trim().to_string()).unwrap_or_default();
    let mut added = Vec::new();
    let array = |value: &Value, key: &str| value.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
    for bundle in array(&manifest, "textures") {
        for grass in array(&bundle, "grass") {
            for item in array(&grass, "assets") {
                let (asset_type, source_path) = (text(&item, "asset_type"), text(&item, "source_path"));
                if asset_type.is_empty() || source_path.is_empty() {
                    continue;
                }
                if !seen.insert((asset_type.to_lowercase(), asset_key(&source_path))) {
                    continue;
                }
                let resolved = item.get("resolved_path").and_then(Value::as_str).unwrap_or("");
                added.push(AssetRef {
                    asset_type,
                    source_path: source_path.replace('\\', "/"),
                    resolved_path: (!resolved.is_empty()).then(|| resolved.to_string()),
                    ..Default::default()
                });
            }
        }
    }
    added
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn context(source: &str, mod_path: &Path) -> ConversionContext {
        ConversionContext {
            source_game: source.into(),
            target_game: "fo4".into(),
            mod_path: mod_path.to_path_buf(),
            output_plugin_name: "SeventySix.esm".into(),
            ..Default::default()
        }
    }

    fn write_btd(root: &Path, name: &str) -> PathBuf {
        let path = root.join("Terrain").join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"btd").unwrap();
        path
    }

    #[test]
    fn fo76_converts_every_discovered_btd_worldspace() {
        let tmp = tempfile::tempdir().unwrap();
        let source_data = tmp.path().join("extracted/fo76");
        let native_data = tmp.path().join("Fallout76/Data");
        let appalachia = write_btd(&source_data, "Appalachia.btd");
        let pitt = write_btd(&source_data, "EXM1PittWorldspace.btd");

        let mut ctx = context("fo76", tmp.path());
        ctx.source_data_dir = Some(source_data);
        ctx.terrain_options = Some(TerrainOptions {
            fo76_data_dir: native_data.display().to_string(),
            emit_btd4: true,
            ..Default::default()
        });
        let items = fo76_btd_work_items(&ctx).unwrap();
        assert_eq!(items.iter().map(|i| i.btd_path.clone()).collect::<Vec<_>>(), [appalachia, pitt]);
        assert_eq!(items.iter().map(|i| i.worldspace_editor_id.as_str()).collect::<Vec<_>>(), ["APPALACHIA", "EXM1PittWorldspace"]);
        assert_eq!(items[0].options.source_worldspace_editor_id, "APPALACHIA");

        let plans: Vec<_> = items.iter().map(|i| plan_native_run(&ctx, i, false).unwrap()).collect();
        assert_eq!(plans[0].btd4_output_path, tmp.path().join("Terrain").join("APPALACHIA.btd4").display().to_string());
        assert_eq!(plans[1].params["source_worldspace_authoring_dir"], "");
    }

    #[test]
    fn btd_is_found_in_the_source_or_native_data_dir() {
        for in_source in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let source_data = tmp.path().join("extracted/fo76");
            fs::create_dir_all(&source_data).unwrap();
            let native_data = tmp.path().join("Fallout76/Data");
            let btd = write_btd(if in_source { &source_data } else { &native_data }, "Appalachia.btd");

            let mut ctx = context("fo76", tmp.path());
            ctx.source_data_dir = Some(source_data.clone());
            ctx.conversion_workers = Some(16);
            ctx.terrain_options =
                Some(TerrainOptions { fo76_data_dir: native_data.display().to_string(), ..Default::default() });
            let items = fo76_btd_work_items(&ctx).unwrap();
            let plan = plan_native_run(&ctx, &items[0], false).unwrap();
            assert_eq!(plan.params["fo76_data_dir"], native_data.display().to_string());
            assert_eq!(plan.params["source_extracted_dir"], source_data.display().to_string());
            assert_eq!(plan.params["btd_path"], btd.display().to_string());
            assert_eq!(plan.params["write_materials"], true);
            assert_eq!(plan.params["conversion_workers"], 16);
            let manifest = tmp.path().join("debug").join("terrain").join("water_manifest.json").display().to_string();
            assert_eq!(plan.params["water_manifest_path"], manifest);
            // No authoring dir and no configured manifest path: nothing to write.
            assert!(plan.water_manifest.is_none());
        }
    }

    #[test]
    fn starfield_params_have_no_water_manifest() {
        let tmp = tempfile::tempdir().unwrap();
        let source_data = tmp.path().join("extracted/starfield");
        let btd = source_data.join("terrain/akilacity.btd");
        fs::create_dir_all(btd.parent().unwrap()).unwrap();
        fs::write(&btd, b"btd").unwrap();
        let mut ctx = context("starfield", tmp.path());
        ctx.source_data_dir = Some(source_data);
        ctx.terrain_options = Some(TerrainOptions { fo76_data_dir: "D:/Starfield/Data".into(), ..Default::default() });
        let items = fo76_btd_work_items(&ctx).unwrap();
        assert_eq!(items.len(), 1);
        let plan = plan_native_run(&ctx, &items[0], false).unwrap();
        assert_eq!(plan.params["source_game"], "starfield");
        assert_eq!(plan.params["worldspace_editor_id"], "akilacity");
        assert_eq!(plan.params["water_manifest_path"], "");
        assert!(plan.water_manifest.is_none());
    }

    #[test]
    fn water_manifest_for_an_authoring_worldspace() {
        let tmp = tempfile::tempdir().unwrap();
        let source_data = tmp.path().join("extracted/fo76");
        write_btd(&source_data, "Appalachia.btd");
        let world = tmp.path().join("data/fo76_esm_yaml/SeventySix/records/WRLD/APPALACHIA - 25DA15_SeventySix.esm");
        fs::create_dir_all(&world).unwrap();

        let mut ctx = context("fo76", tmp.path());
        ctx.source_data_dir = Some(source_data);
        ctx.terrain_options = Some(TerrainOptions {
            fo76_data_dir: "D:/Fallout76/Data".into(),
            source_worldspace_authoring_dir: world.display().to_string(),
            ..Default::default()
        });
        let items = fo76_btd_work_items(&ctx).unwrap();
        let plan = plan_native_run(&ctx, &items[0], false).unwrap();
        let expected = tmp.path().join("debug").join("terrain").join("water_manifest.json").display().to_string();
        assert_eq!(
            plan.water_manifest,
            Some(WaterManifestRequest {
                source_worldspace_authoring_dir: world.display().to_string(),
                output_manifest_path: expected.clone(),
            })
        );
        assert_eq!(plan.params["water_manifest_path"], expected);
        assert!(plan.params.get("source_min_x").is_none(), "terrain always converts the full grid");
        assert_eq!(plan.params["source_worldspace_authoring_dir"], world.display().to_string());
    }

    #[test]
    fn shared_asset_conversion_delegates_grass() {
        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = context("fo76", tmp.path());
        let item = BtdWorkItem {
            options: TerrainOptions { fo76_data_dir: "D:/x".into(), ..Default::default() },
            btd_path: tmp.path().join("Appalachia.btd"),
            worldspace_editor_id: "APPALACHIA".into(),
        };
        ctx.diagnostics_root = Some(tmp.path().join("diag"));
        let plan = plan_native_run(&ctx, &item, true).unwrap();
        assert_eq!(plan.params["write_materials"], false);
        assert_eq!(plan.params["convert_grass_assets"], false);
        assert_eq!(plan.params["populate_grass_assets"], true);
        assert_eq!(plan.debug_output_dir, tmp.path().join("diag/debug/terrain"));
    }

    #[test]
    fn explicit_data_dir_is_required() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = context("fo76", tmp.path());
        let item = BtdWorkItem {
            options: TerrainOptions::default(),
            btd_path: tmp.path().join("Appalachia.btd"),
            worldspace_editor_id: "APPALACHIA".into(),
        };
        let err = plan_native_run(&ctx, &item, false).unwrap_err();
        assert!(err.to_string().contains("TerrainOptions.fo76_data_dir"));
    }

    #[test]
    fn missing_btd_lists_the_candidates() {
        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = context("fo76", tmp.path());
        ctx.source_data_dir = Some(tmp.path().join("extracted/fo76"));
        ctx.terrain_options = Some(TerrainOptions::default());
        let err = fo76_btd_work_items(&ctx).unwrap_err().to_string();
        assert!(err.contains("FO76 BTD files not found"), "{err}");
        assert!(err.contains("*.btd"), "{err}");

        ctx.terrain_options =
            Some(TerrainOptions { btd_path: tmp.path().join("nope.btd").display().to_string(), ..Default::default() });
        assert!(matches!(fo76_btd_work_items(&ctx), Err(TerrainError::BtdPathMissing(_))));
        ctx.terrain_options = None;
        assert!(fo76_btd_work_items(&ctx).unwrap().is_empty());
    }

    #[test]
    fn grass_assets_are_queued_once() {
        let tmp = tempfile::tempdir().unwrap();
        let manifest = tmp.path().join("texture_manifest.json");
        fs::write(
            &manifest,
            json!({"textures": [{"grass": [{"assets": [
                {"asset_type": "nif", "source_path": "meshes\\landscape\\grass\\a.nif", "resolved_path": "C:/a.nif"},
                {"asset_type": "texture", "source_path": "textures/landscape/grass/a_d.dds", "resolved_path": ""},
                {"asset_type": "texture", "source_path": "Textures/Landscape/Grass/A_D.dds"},
                {"asset_type": "", "source_path": "x"},
            ]}]}]})
            .to_string(),
        )
        .unwrap();
        let added = grass_assets_from_manifest(&[], &manifest);
        assert_eq!(
            added.iter().map(|a| (a.asset_type.as_str(), a.source_path.as_str())).collect::<Vec<_>>(),
            [("nif", "meshes/landscape/grass/a.nif"), ("texture", "textures/landscape/grass/a_d.dds")]
        );
        assert_eq!(added[0].resolved_path.as_deref(), Some("C:/a.nif"));
        assert_eq!(added[1].resolved_path, None);
        assert!(grass_assets_from_manifest(&added, &manifest).is_empty());
        assert!(grass_assets_from_manifest(&[], &tmp.path().join("missing.json")).is_empty());
    }
}
