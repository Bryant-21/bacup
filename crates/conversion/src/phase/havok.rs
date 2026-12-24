use conv_core::error::ConversionError;
// Phase: convert_havok. Converts .hkx files to the target Havok version under mod_path/data/...
// Params (JSON): source_game, target_game, target_version_id (null = copy as-is), hkx_assets [{source_path, resolved_path,
// asset_type}], nif_assets, target_behaviors, additional_source_asset_roots and overwrite_existing. Base-game-skipped counts as records_dropped.

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use rayon::prelude::*;
use regen_core::{AssetJob, DataPath, ItemFailure, JobCx, JobKey, JobKind, Jobs};
use serde_json::Value as JsonValue;

use crate::anim_namespace::namespaced_anim_path;
use crate::fo76_behaviors::assets::{clip_project_dir, clip_rig_bones};
use crate::phase::progress::ProgressReporter;
use havok_native::convert::fo76::{Fo76MigrationOptions, Fo76RigBones};
use crate::phase::{Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};

pub struct ConvertHavokPhase;

impl Phase for ConvertHavokPhase {
    fn name(&self) -> &'static str {
        "convert_havok"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        let p = ctx.params;

        let target_version_id: Option<String> = p
            .get("target_version_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());

        let _asset_prefix = p
            .get("asset_prefix")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let overwrite_existing = p
            .get("overwrite_existing")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);

        // Target-game behavior paths (lower-case, forward-slash); assets already there are skipped.
        let target_behaviors: HashSet<String> = p
            .get("target_behaviors")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str())
                    .map(|s| s.replace('\\', "/").to_lowercase())
                    .collect()
            })
            .unwrap_or_default();

        // Whole-plugin runs set `convert_all`: enumerate every source `.hkx` under `<source_extracted_dir>/Meshes`.
        // The dependency graph reaches only actor behaviors, so it is for bounded / cell-slice runs.
        let convert_all = p
            .get("convert_all")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let mut assets = if convert_all {
            let source_roots = convert_all_source_roots(ctx.source_extracted_dir, p);
            let found = enumerate_source_hkx_assets_from_roots_with_inventory(
                &source_roots,
                ctx.run.source_asset_inventory.as_deref(),
            );
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                phase: "convert_havok",
                level: crate::phase::LogLevel::Info,
                message: format!(
                    "HKX convert-all: enumerated {} source .hkx from {} ordered root(s), primary={}",
                    found.len(),
                    source_roots.len(),
                    ctx.source_extracted_dir.display()
                ),
            });
            found
        } else {
            parse_hkx_assets(p)?
        };
        let fo76_to_fo4 = is_fo76_to_fo4(p);
        if fo76_to_fo4 {
            append_fo76_to_fo4_creature_animation_aliases(&mut assets);
        }
        let nif_assets = parse_nif_assets(p)?;
        let nif_lookup = nif_asset_lookup(&nif_assets);
        let total = assets.len() as u32;
        let mod_path = ctx.mod_path.to_path_buf();
        let classify_setup_only_cloth = is_fo4_havok_target(target_version_id.as_deref());
        let data_root = mod_path.join("data");
        let mut sink_failures: u32 = 0;

        let mut remapped = 0u32;
        let mut to_convert: Vec<HkxAsset> = Vec::new();

        for asset in assets {
            let target_collision = target_contains_asset(&target_behaviors, &asset.source_path);
            // Eligible weapon and first-person collisions are written under the namespace; unique clips keep their paths.
            if fo76_to_fo4
                && target_collision
                && namespaced_anim_path(&mesh_relative_asset_path(&asset.source_path)).is_some()
            {
                to_convert.push(asset);
            } else if target_collision {
                remapped += 1;
            } else {
                to_convert.push(asset);
            }
        }

        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: "convert_havok",
            level: crate::phase::LogLevel::Info,
            message: format!(
                "HKX phase: {} to convert, {} base-game-remapped",
                to_convert.len(),
                remapped
            ),
        });

        if to_convert.is_empty() {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Progress {
                phase: "convert_havok",
                current: total,
                total,
                item: None,
            });
            return Ok(PhaseReport {
                assets_written: 0,
                warnings: 0,
                records_dropped: remapped,
                ..Default::default()
            });
        }

        // One job per output, in plan order; missing sources and skipped cloth never become jobs.
        let mut jobs: Vec<HkxJob> = Vec::with_capacity(to_convert.len());
        let mut planned: HashSet<String> = HashSet::new();
        let mut early_warnings: u32 = 0;
        let mut early_item_failures: u32 = 0;

        // Consume cloth decisions in plan order before claiming output paths.
        let cancel = ctx.cancel;
        let cloth_decisions: Vec<Option<SetupOnlyClothDecision>> = to_convert
            .par_iter()
            .map(|asset| {
                let resolved = Path::new(&asset.resolved_path);
                if !classify_setup_only_cloth || cancel.load(Ordering::Relaxed) || !source_vfs::exists(&resolved) {
                    return None;
                }
                match catch_unwind(AssertUnwindSafe(|| {
                    setup_only_cloth_decision(asset, resolved, &nif_lookup)
                })) {
                    Ok(decision) => decision,
                    Err(payload) => Some(SetupOnlyClothDecision::Warn {
                        message: format!(
                            "HKX setup-only cloth warning: {}; companion inspection panicked ({}); converting anyway",
                            asset.source_path,
                            panic_payload_to_string(&*payload)
                        ),
                    }),
                }
            })
            .collect();
        ctx.check_cancel()?;

        for (asset, decision) in to_convert.into_iter().zip(cloth_decisions) {
            let resolved = Path::new(&asset.resolved_path);
            if !source_vfs::exists(&resolved) {
                let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                    phase: "convert_havok",
                    level: crate::phase::LogLevel::Error,
                    message: format!("HKX not found: {}", asset.source_path),
                });
                early_warnings += 1;
                early_item_failures += 1;
                continue;
            }
            match decision {
                Some(SetupOnlyClothDecision::Skip { message }) => {
                    let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                        phase: "convert_havok",
                        level: crate::phase::LogLevel::Warn,
                        message,
                    });
                    early_warnings += 1;
                    continue;
                }
                Some(SetupOnlyClothDecision::Warn { message }) => {
                    let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                        phase: "convert_havok",
                        level: crate::phase::LogLevel::Warn,
                        message,
                    });
                    early_warnings += 1;
                }
                None => {}
            }
            let output_source_path =
                if fo76_to_fo4 && target_contains_asset(&target_behaviors, &asset.source_path) {
                    namespaced_anim_path(&mesh_relative_asset_path(&asset.source_path))
                        .unwrap_or_else(|| asset.source_path.clone())
                } else {
                    asset.source_path.clone()
                };
            let at = match DataPath::new(&hkx_data_relative_path(&output_source_path)) {
                Ok(at) => at,
                Err(error) => {
                    let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                        phase: "convert_havok",
                        level: crate::phase::LogLevel::Error,
                        message: format!("HKX failed: {}: {error}", asset.source_path),
                    });
                    early_warnings += 1;
                    early_item_failures += 1;
                    continue;
                }
            };
            // Two entries naming one output: the first in plan order writes it.
            if !planned.insert(at.key()) {
                continue;
            }
            let existing = !overwrite_existing && source_vfs::exists(&data_root.join(at.as_str()));
            let rewrite_spline =
                fo76_to_fo4 && should_rewrite_fo76_gauss_pistol_locomotion(&asset.source_path);
            let input_bytes = source_vfs::len(resolved).unwrap_or(0);
            jobs.push(HkxJob {
                source_path: asset.source_path,
                source: resolved.to_path_buf(),
                at,
                existing,
                version: target_version_id.clone(),
                fo76_to_fo4,
                rewrite_spline,
                rig_bones: None,
                input_bytes,
            });
        }

        // Clip tracks bind to bone indices of their authoring rig, and FO76 rigs order bones differently from FO4's.
        if let (true, Some(target_root)) = (fo76_to_fo4, ctx.target_extracted_dir) {
            let source = crate::fo76_behaviors::meshes(ctx.source_extracted_dir);
            let target = crate::fo76_behaviors::meshes(target_root);
            let mut clip_rigs: HashMap<String, Option<Arc<Fo76RigBones>>> = HashMap::new();
            for job in jobs.iter_mut().filter(|job| !job.existing) {
                if let Some(dir) = clip_project_dir(&mesh_relative_asset_path(&job.source_path)) {
                    job.rig_bones = clip_rigs
                        .entry(dir)
                        .or_insert_with_key(|dir| clip_rig_bones(&source, &target, dir).map(Arc::new))
                        .clone();
                }
            }
        }

        let reporter =
            ProgressReporter::new("convert_havok", jobs.len() as u32, ctx.run.event_tx.clone());
        let jobs_core = crate::phase::sounds::asset_jobs_core(ctx);
        let runner = Jobs {
            workers: ctx.run.config.conversion_workers,
            budget: &jobs_core.budget,
            sink: &jobs_core.sink,
            gpu: None,
            cancel: ctx.cancel,
        };
        let results = runner.run_with(&jobs, || reporter.inc(1));
        reporter.finish();

        let mut assets_written: u32 = 0;
        let mut warnings: u32 = early_warnings;
        let mut items_failed: u32 = early_item_failures;
        let mut cancelled = false;
        for (job, result) in jobs.iter().zip(results) {
            match result {
                Ok(HkxOutcome::Converted(job_warnings)) => {
                    assets_written += 1;
                    for warning in job_warnings {
                        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                            phase: "convert_havok",
                            level: crate::phase::LogLevel::Warn,
                            message: format!("HKX warning: {}: {}", job.source_path, warning),
                        });
                        warnings += 1;
                    }
                }
                Ok(HkxOutcome::Existing) => {}
                Err(ItemFailure::Cancelled) => cancelled = true,
                Err(ItemFailure::Failed(message)) => {
                    let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                        phase: "convert_havok",
                        level: crate::phase::LogLevel::Error,
                        message,
                    });
                    warnings += 1;
                    items_failed += 1;
                }
            }
        }
        if let Err(error) =
            regen_core::sink::store_receipts(ctx.mod_path, &jobs_core.sink.receipts())
        {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                phase: "convert_havok",
                level: crate::phase::LogLevel::Error,
                message: format!("convert_havok: receipt store: {error}"),
            });
            sink_failures += 1;
        }
        if cancelled {
            return Err(PhaseError::Cancelled);
        }

        let _ = ctx.run.event_tx.try_send(PhaseEvent::Progress {
            phase: "convert_havok",
            current: total,
            total,
            item: None,
        });

        Ok(PhaseReport {
            assets_written,
            warnings,
            records_dropped: remapped,
            items_failed: items_failed + sink_failures,
            ..Default::default()
        })
    }
}

/// One `.hkx`: converted to the target Havok version (or copied when there is none) and written
/// through the sink; an output already on disk is adopted when the stage does not overwrite.
struct HkxJob {
    source_path: String,
    source: PathBuf,
    at: DataPath,
    existing: bool,
    version: Option<String>,
    fo76_to_fo4: bool,
    rewrite_spline: bool,
    rig_bones: Option<Arc<Fo76RigBones>>,
    input_bytes: u64,
}

enum HkxOutcome {
    Converted(Vec<String>),
    Existing,
}

impl AssetJob for HkxJob {
    const KIND: JobKind = JobKind::Hkx;
    type Out = HkxOutcome;

    fn key(&self) -> JobKey {
        // The remap rig enters as the bone lists the converter reads (what the skeletons supply).
        let params = format!(
            "{}\n{}\n{}\n{:?}\n{}\n{}\n{:?}",
            self.source_path,
            self.at,
            self.existing,
            self.version,
            self.fo76_to_fo4,
            self.rewrite_spline,
            self.rig_bones.as_deref()
        );
        JobKey::new(Self::KIND, params.as_bytes(), &[regen_core::jobs::input_fingerprint(&self.source)])
    }

    fn estimate(&self) -> u64 {
        Self::KIND.estimate(self.input_bytes)
    }

    fn run(&self, cx: &JobCx<'_>) -> Result<HkxOutcome, ItemFailure> {
        let failed = |error: String| ItemFailure::Failed(format!("HKX failed: {}: {error}", self.source_path));
        if self.existing {
            cx.sink().adopt(&self.at, cx.by()).map_err(|e| failed(e.to_string()))?;
            return Ok(HkxOutcome::Existing);
        }
        let Some(version) = &self.version else {
            cx.sink().put_file(&self.at, &self.source, cx.by()).map_err(|e| failed(format!("copy: {e}")))?;
            return Ok(HkxOutcome::Converted(Vec::new()));
        };
        let converted = catch_unwind(AssertUnwindSafe(|| -> Result<_, ConversionError> {
            let data = source_vfs::read(&self.source)
                .map_err(|e| ConversionError::context(format!("I/O error at {}: read: {e}", self.source.display()), e))?;
            let options = if self.fo76_to_fo4 {
                Fo76MigrationOptions {
                    decompress_spline: self.rewrite_spline,
                    recompress: self.rewrite_spline,
                    rig_bones: self.rig_bones.clone(),
                    ..Default::default()
                }
            } else {
                Fo76MigrationOptions::default()
            };
            havok_native::api::havok_convert_bytes_report_with_fo76_options(&data, version, options).map_err(ConversionError::external)
        }))
        .unwrap_or_else(|payload| {
            Err(ConversionError::InvalidData(format!("native HKX converter panicked: {}", panic_payload_to_string(&*payload))))
        })
        .map_err(|error| failed(error.to_string()))?;
        cx.sink().put(&self.at, &converted.bytes, cx.by()).map_err(|e| failed(e.to_string()))?;
        Ok(HkxOutcome::Converted(converted.warnings))
    }

    /// An adopted existing file is not this job's product; a conversion with warnings would lose them.
    fn cacheable(&self, out: &HkxOutcome) -> bool {
        matches!(out, HkxOutcome::Converted(warnings) if warnings.is_empty())
    }

    fn cached(&self, _outputs: &[regen_core::Receipt]) -> Option<HkxOutcome> {
        Some(HkxOutcome::Converted(Vec::new()))
    }
}


fn panic_payload_to_string(payload: &(dyn Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&'static str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "<unknown payload>".to_string()
    }
}

struct HkxAsset {
    source_path: String,
    resolved_path: String,
    #[allow(dead_code)]
    asset_type: String,
}

struct NifAsset {
    source_path: String,
    resolved_path: String,
}

const FO76_TO_FO4_CREATURE_ANIMATION_ALIASES: &[(&str, &str)] = &[
    (
        "Meshes/Actors/Sheepsquatch/Animations/Ambush.hkx",
        "Meshes/Actors/Sheepsquatch/Animations/Ambush/Ambush_Burrow/Ambush.hkx",
    ),
    (
        "Meshes/Actors/UltraciteAbomination/Animations/Ambush.hkx",
        "Meshes/Actors/UltraciteAbomination/Animations/Ambush/Ambush.hkx",
    ),
];

const FO76_GAUSS_PISTOL_LOCOMOTION_ANIMATIONS: &[&str] = &[
    "actors/character/_1stperson/animations/gausspistol/wpnrunforwardready.hkx",
    "actors/character/_1stperson/animations/gausspistol/wpnrungundown.hkx",
    "actors/character/_1stperson/animations/gausspistol/wpnsprint.hkx",
    "actors/character/_1stperson/animations/gausspistol/wpnwalkforwardsighted.hkx",
];

fn is_fo76_to_fo4(params: &JsonValue) -> bool {
    params
        .get("source_game")
        .and_then(JsonValue::as_str)
        .map(|game| game.eq_ignore_ascii_case("fo76"))
        .unwrap_or(false)
        && params
            .get("target_game")
            .and_then(JsonValue::as_str)
            .map(|game| game.eq_ignore_ascii_case("fo4"))
            .unwrap_or(false)
}

fn should_rewrite_fo76_gauss_pistol_locomotion(source_path: &str) -> bool {
    let path = mesh_relative_hkx_path(source_path).to_ascii_lowercase();
    FO76_GAUSS_PISTOL_LOCOMOTION_ANIMATIONS.contains(&path.as_str())
}

fn append_fo76_to_fo4_creature_animation_aliases(assets: &mut Vec<HkxAsset>) {
    let by_path: HashMap<String, String> = assets
        .iter()
        .map(|asset| {
            (
                asset.source_path.replace('\\', "/").to_ascii_lowercase(),
                asset.resolved_path.clone(),
            )
        })
        .collect();

    for (expected_path, donor_path) in FO76_TO_FO4_CREATURE_ANIMATION_ALIASES {
        let expected_key = expected_path.to_ascii_lowercase();
        if by_path.contains_key(&expected_key) {
            continue;
        }
        let Some(resolved_path) = by_path.get(&donor_path.to_ascii_lowercase()) else {
            continue;
        };
        assets.push(HkxAsset {
            source_path: (*expected_path).to_string(),
            resolved_path: resolved_path.clone(),
            asset_type: "animation".to_string(),
        });
    }
}

enum SetupOnlyClothDecision {
    Skip { message: String },
    Warn { message: String },
}

fn parse_hkx_assets(p: &JsonValue) -> Result<Vec<HkxAsset>, PhaseError> {
    let arr = p
        .get("hkx_assets")
        .and_then(|v| v.as_array())
        .ok_or_else(|| PhaseError::BadParams("missing hkx_assets array".into()))?;

    arr.iter()
        .enumerate()
        .map(|(i, entry)| {
            let source_path = entry["source_path"]
                .as_str()
                .ok_or_else(|| {
                    PhaseError::BadParams(format!(
                        "hkx_assets[{i}].source_path missing or not a string"
                    ))
                })?
                .to_string();
            let resolved_path = entry["resolved_path"]
                .as_str()
                .ok_or_else(|| {
                    PhaseError::BadParams(format!(
                        "hkx_assets[{i}].resolved_path missing or not a string"
                    ))
                })?
                .to_string();
            let asset_type = entry
                .get("asset_type")
                .and_then(|v| v.as_str())
                .unwrap_or("behavior")
                .to_string();
            Ok(HkxAsset {
                source_path,
                resolved_path,
                asset_type,
            })
        })
        .collect()
}

/// Enumerates every `.hkx` under `<source_extracted_dir>/Meshes` for convert-all runs. The caller dedupes against the
/// target behavior set, so this must not pre-filter by role.
fn enumerate_source_hkx_assets(source_extracted_dir: &Path) -> Vec<HkxAsset> {
    let Some(meshes_dir) = resolve_meshes_dir(source_extracted_dir) else {
        return Vec::new();
    };
    let mut assets = Vec::new();
    collect_hkx_recursive(&meshes_dir, &meshes_dir, &mut assets);
    assets.sort_by_cached_key(|asset| asset.source_path.to_ascii_lowercase());
    assets
}

fn convert_all_source_roots(primary: &Path, params: &JsonValue) -> Vec<PathBuf> {
    let candidates = std::iter::once(primary.to_path_buf()).chain(
        params
            .get("additional_source_asset_roots")
            .and_then(JsonValue::as_array)
            .into_iter()
            .flatten()
            .filter_map(JsonValue::as_str)
            .filter(|path| !path.trim().is_empty())
            .map(PathBuf::from),
    );
    let mut roots = Vec::new();
    let mut seen = HashSet::new();
    for root in candidates {
        let key = root
            .to_string_lossy()
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_ascii_lowercase();
        if seen.insert(key) {
            roots.push(root);
        }
    }
    roots
}

fn enumerate_source_hkx_assets_from_roots(source_roots: &[PathBuf]) -> Vec<HkxAsset> {
    let mut assets = Vec::new();
    let mut seen = HashSet::new();
    for root in source_roots {
        for asset in enumerate_source_hkx_assets(root) {
            let key = asset.source_path.replace('\\', "/").to_ascii_lowercase();
            if seen.insert(key) {
                assets.push(asset);
            }
        }
    }
    assets
}

fn enumerate_source_hkx_assets_from_roots_with_inventory(
    source_roots: &[PathBuf],
    inventory: Option<&crate::source_inventory::SourceAssetInventory>,
) -> Vec<HkxAsset> {
    let Some(inventory) = inventory else {
        return enumerate_source_hkx_assets_from_roots(source_roots);
    };
    try_enumerate_source_hkx_assets_from_inventory(source_roots, inventory)
        .unwrap_or_else(|| enumerate_source_hkx_assets_from_roots(source_roots))
}

fn try_enumerate_source_hkx_assets_from_inventory(
    source_roots: &[PathBuf],
    inventory: &crate::source_inventory::SourceAssetInventory,
) -> Option<Vec<HkxAsset>> {
    let mut assets = Vec::new();
    let mut seen = HashSet::new();
    for root in source_roots {
        let Some(meshes_root) = resolve_meshes_dir(root) else {
            continue;
        };
        let files = inventory.files_if_compatible(&meshes_root, &[".hkx"])?;
        let mut root_assets = files
            .into_iter()
            .filter_map(|path| {
                let rel = path.strip_prefix(&meshes_root).ok()?;
                Some(HkxAsset {
                    source_path: format!("Meshes/{}", rel.to_string_lossy().replace('\\', "/")),
                    resolved_path: path.to_string_lossy().into_owned(),
                    asset_type: "behavior".to_string(),
                })
            })
            .collect::<Vec<_>>();
        root_assets.sort_by_cached_key(|asset| asset.source_path.to_ascii_lowercase());
        for asset in root_assets {
            let key = asset.source_path.replace('\\', "/").to_ascii_lowercase();
            if seen.insert(key) {
                assets.push(asset);
            }
        }
    }
    Some(assets)
}

/// Resolves the `Meshes` directory case-insensitively so a lower-cased extracted tree still walks.
fn resolve_meshes_dir(source_extracted_dir: &Path) -> Option<PathBuf> {
    for name in ["Meshes", "meshes"] {
        let candidate = source_extracted_dir.join(name);
        if source_vfs::is_dir(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn collect_hkx_recursive(meshes_root: &Path, current: &Path, out: &mut Vec<HkxAsset>) {
    let Ok(read_dir) = source_vfs::read_dir(current) else {
        return;
    };
    for path in read_dir {
        if source_vfs::is_dir(&path) {
            collect_hkx_recursive(meshes_root, &path, out);
            continue;
        }
        let is_hkx = path
            .extension()
            .map(|e| e.eq_ignore_ascii_case("hkx"))
            .unwrap_or(false);
        if !is_hkx {
            continue;
        }
        let Ok(rel) = path.strip_prefix(meshes_root) else {
            continue;
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        out.push(HkxAsset {
            source_path: format!("Meshes/{rel_str}"),
            resolved_path: path.to_string_lossy().into_owned(),
            asset_type: "behavior".to_string(),
        });
    }
}

fn parse_nif_assets(p: &JsonValue) -> Result<Vec<NifAsset>, PhaseError> {
    let Some(value) = p.get("nif_assets") else {
        return Ok(Vec::new());
    };
    let arr = value
        .as_array()
        .ok_or_else(|| PhaseError::BadParams("nif_assets must be an array".into()))?;

    arr.iter()
        .enumerate()
        .map(|(i, entry)| {
            let source_path = entry["source_path"]
                .as_str()
                .ok_or_else(|| {
                    PhaseError::BadParams(format!(
                        "nif_assets[{i}].source_path missing or not a string"
                    ))
                })?
                .to_string();
            let resolved_path = entry["resolved_path"]
                .as_str()
                .ok_or_else(|| {
                    PhaseError::BadParams(format!(
                        "nif_assets[{i}].resolved_path missing or not a string"
                    ))
                })?
                .to_string();
            Ok(NifAsset {
                source_path,
                resolved_path,
            })
        })
        .collect()
}

fn nif_asset_lookup(nif_assets: &[NifAsset]) -> HashMap<String, String> {
    nif_assets
        .iter()
        .map(|asset| {
            (
                mesh_relative_asset_path(&asset.source_path).to_lowercase(),
                asset.resolved_path.clone(),
            )
        })
        .collect()
}

fn setup_only_cloth_decision(
    asset: &HkxAsset,
    resolved_hkx: &Path,
    nif_lookup: &HashMap<String, String>,
) -> Option<SetupOnlyClothDecision> {
    let data = source_vfs::read(resolved_hkx).ok()?;
    if !is_setup_only_hkx_cloth(&data) {
        return None;
    }

    let companion_key = companion_nif_key_for_hkx(&asset.source_path);
    let Some(companion_nif) = nif_lookup.get(&companion_key) else {
        return Some(SetupOnlyClothDecision::Warn {
            message: format!(
                "HKX setup-only cloth warning: {}; no runtime companion NIF in conversion asset graph; converting anyway",
                asset.source_path
            ),
        });
    };

    match nif_has_runtime_cloth(Path::new(companion_nif)) {
        Ok(true) => Some(SetupOnlyClothDecision::Skip {
            message: format!(
                "HKX skipped setup-only cloth: {}; companion NIF contains runtime BSClothExtraData",
                asset.source_path
            ),
        }),
        Ok(false) => Some(SetupOnlyClothDecision::Warn {
            message: format!(
                "HKX setup-only cloth warning: {}; companion NIF has no runtime hclClothData; converting anyway",
                asset.source_path
            ),
        }),
        Err(error) => Some(SetupOnlyClothDecision::Warn {
            message: format!(
                "HKX setup-only cloth warning: {}; could not inspect companion NIF ({error}); converting anyway",
                asset.source_path
            ),
        }),
    }
}

fn is_setup_only_hkx_cloth(data: &[u8]) -> bool {
    // Packfile class names and TAG0 type names are stored verbatim. Every setup class starts with hcl.
    data.windows(3).any(|bytes| bytes == b"hcl")
        && havok_native::api::hkx_class_summary(data).is_ok_and(|summary| summary.is_setup_only_cloth)
}

fn nif_has_runtime_cloth(path: &Path) -> Result<bool, ConversionError> {
    let bytes = source_vfs::read(path).map_err(ConversionError::external)?;
    let blobs =
        nif_core_native::cloth::extract_cloth_blobs(&bytes).map_err(ConversionError::external)?;
    Ok(blobs.iter().any(|blob| {
        havok_native::api::hkx_class_summary(blob)
            .map(|summary| summary.has_cloth_data)
            .unwrap_or(false)
    }))
}

fn is_fo4_havok_target(target_version_id: Option<&str>) -> bool {
    target_version_id.is_some_and(|version| {
        version.eq_ignore_ascii_case("fo4")
            || version == "53"
            || version.eq_ignore_ascii_case("hk_2014.1.0-r1")
    })
}

fn hkx_data_relative_path(source_path: &str) -> String {
    format!("Meshes/{}", mesh_relative_hkx_path(source_path))
}

fn mesh_relative_hkx_path(source_path: &str) -> String {
    mesh_relative_asset_path(source_path)
}

fn mesh_relative_asset_path(source_path: &str) -> String {
    let mut rel = source_path.replace('\\', "/");
    rel = rel.trim_start_matches('/').to_string();
    if let Some(rest) = crate::ascii_case::strip_prefix_ignore_ascii_case(&rel, "data/") {
        rel = rest.to_string();
    }
    if let Some(rest) = crate::ascii_case::strip_prefix_ignore_ascii_case(&rel, "meshes/") {
        rel = rest.to_string();
    }
    strip_known_asset_prefix(&rel).to_string()
}

fn target_contains_asset(target_assets: &HashSet<String>, source_path: &str) -> bool {
    let norm = source_path.replace('\\', "/").to_ascii_lowercase();
    let db_key = norm.strip_prefix("meshes/").unwrap_or(&norm);
    target_assets.contains(db_key) || target_assets.contains(&norm)
}

fn companion_nif_key_for_hkx(source_path: &str) -> String {
    let rel = mesh_relative_asset_path(source_path);
    if let Some(stem) = crate::ascii_case::strip_suffix_ignore_ascii_case(&rel, ".hkx") {
        format!("{stem}.nif").to_lowercase()
    } else {
        format!("{rel}.nif").to_lowercase()
    }
}

fn strip_known_asset_prefix(path: &str) -> &str {
    let Some((first, rest)) = path.split_once('/') else {
        return path;
    };
    if mk_core::asset_path::is_known_asset_prefix(first) {
        rest
    } else {
        path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_hkx(class_name: &str) -> Vec<u8> {
        use havok_native::hkx::descriptors::DescriptorRegistry;
        use havok_native::hkx::{HkxFile, HkxObject, write_hkx};

        let hkx = HkxFile::from_tagxml(
            11,
            "hk_2014.1.0-r1",
            vec![HkxObject {
                name: Some("#0001".to_string()),
                offset: 0,
                signature: 0,
                class_name: class_name.to_string(),
                members: Vec::new(),
            }],
        );
        let mut registry = DescriptorRegistry::for_contents_version("hk_2014.1.0-r1");
        write_hkx(&hkx, &mut registry)
    }

    fn fo76_tag0(class_name: &str) -> Vec<u8> {
        use havok_native::test_support::{file, member, object, string, write_tag0};
        write_tag0(&file(11, "hk_2015.1.0-r1", vec![object(class_name, 0, vec![member("name", string("Test"))])])).unwrap()
    }

    fn havok_samples() -> [Vec<u8>; 5] {
        use havok_native::test_support::{cape_cloth_hkx, fo4_skeleton_hkx, fo76_character_tag0};
        [fo76_character_tag0(), fo76_tag0("hknpRagdollData"), fo4_skeleton_hkx(), fo76_tag0("hclClothData"), cape_cloth_hkx()]
    }

    fn legacy_cloth_classification(data: &[u8]) -> bool {
        havok_native::api::hkx_class_summary(data).is_ok_and(|summary| summary.is_setup_only_cloth)
    }

    #[test]
    fn cloth_prescan_matches_full_classification() {
        let setup = synthetic_hkx("hclClothSetupContainer");
        let runtime = synthetic_hkx("hclClothData");
        assert!(is_setup_only_hkx_cloth(&setup));
        assert!(!is_setup_only_hkx_cloth(&runtime));
        let [character, ragdoll, skeleton, fo76_cloth, fo4_cloth] = havok_samples();
        for data in [
            character.as_slice(),
            &ragdoll,
            &skeleton,
            &fo76_cloth,
            &fo4_cloth,
            &setup,
            &runtime,
            b"not HKX",
            b"not HKX but contains hclClothSetupContainer",
            &setup[..setup.len() / 2],
        ] {
            assert_eq!(is_setup_only_hkx_cloth(data), legacy_cloth_classification(data));
        }
    }

    fn write_runtime_cloth_nif(path: &Path) {
        use nif_core_native::model::NifFile;

        let blob = synthetic_hkx("hclClothData");
        let mut nif = NifFile::new("fo76");
        let nif_bytes = nif.to_bytes().expect("blank NIF serializes");
        let packed = nif_core_native::cloth::pack_cloth_blob(&nif_bytes, &blob)
            .expect("pack runtime cloth blob");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create NIF parent");
        }
        std::fs::write(path, packed).expect("write NIF");
    }

    fn run_convert_havok(
        params: serde_json::Value,
        mod_dir: &Path,
    ) -> (crate::phase::PhaseReport, Vec<crate::phase::PhaseEvent>) {
        run_convert_havok_inner(params, mod_dir, None)
    }

    fn run_convert_havok_with_sink(
        params: serde_json::Value,
        mod_dir: &Path,
        sink: std::sync::Arc<crate::sinks::SinkSet>,
    ) -> (crate::phase::PhaseReport, Vec<crate::phase::PhaseEvent>) {
        run_convert_havok_inner(params, mod_dir, Some(sink))
    }

    fn run_convert_havok_inner(
        params: serde_json::Value,
        mod_dir: &Path,
        sink: Option<std::sync::Arc<crate::sinks::SinkSet>>,
    ) -> (crate::phase::PhaseReport, Vec<crate::phase::PhaseEvent>) {
        use crate::phase::{PhaseCtx, PhaseEvent, PhaseReport};
        use crate::run::{RunConfig, RunError, RunParams, create_run};
        use crate::game::Game;
        use std::sync::atomic::AtomicBool;

        let owned = create_run(RunParams {
            source: Game::Fo76,
            target: Game::Fo4,
            source_handle_id: 9999,
            target_handle_id: 9998,
            master_handle_ids: vec![],
            config: RunConfig {
                output_plugin_name: "Output.esp".into(),
                ..Default::default()
            },
        })
        .unwrap();

        let result = owned.with(|run| -> Result<(PhaseReport, Vec<PhaseEvent>), RunError> {
                if let Some(sink) = sink.clone() {
                    run.output_sink = Some(sink);
                }
                let cancel = std::sync::Arc::new(AtomicBool::new(false));
                let source_dir = mod_dir.join("source");
                let mut ctx = PhaseCtx {
                    run,
                    mod_path: mod_dir,
                    source_extracted_dir: &source_dir,
                    target_extracted_dir: None,
                    target_data_dir: None,
                    params: &params,
                    cancel: &cancel,
                };
                let report = ConvertHavokPhase
                    .run(&mut ctx)
                    .map_err(|e| RunError::InvalidConfig(e.to_string()))?;
                let events = run.event_rx.try_iter().collect();
                Ok((report, events))
            },
        )
        .unwrap();
        drop(owned);
        result
    }

    #[test]
    fn convert_all_dedups_against_target_base_set() {
        let tmp = tempfile::tempdir().unwrap();
        let mod_dir = tmp.path();
        let src = mod_dir.join("source/Meshes/Actors/Foo/Behaviors/foo.hkx");
        std::fs::create_dir_all(src.parent().unwrap()).unwrap();
        std::fs::write(&src, synthetic_hkx("hkbBehaviorGraph")).unwrap();

        let params = serde_json::json!({
            "source_game": "fo76",
            "target_game": "fo4",
            "target_version_id": "hk_2014.1.0-r1",
            "convert_all": true,
            "target_behaviors": ["actors/foo/behaviors/foo.hkx"],
        });
        let (report, _events) = run_convert_havok(params, mod_dir);

        assert_eq!(report.assets_written, 0, "base-game path must not convert");
        assert_eq!(report.records_dropped, 1, "base-game path must be remapped");
    }

    #[test]
    fn fo76_namespaces_only_colliding_weapon_clips() {
        let tmp = tempfile::tempdir().unwrap();
        let mod_dir = tmp.path();
        let unique = [
            "Actors/Character/Animations/Weapon/GatlingPlasma/WpnFireAutoReady.hkx",
            "Actors/Character/_1stPerson/Animations/GatlingPlasma/WpnFireAutoSighted.hkx",
            "Actors/Character/_1stPerson/Animations/AlienRifle/WpnFireSingleSighted.hkx",
        ];
        let colliding =
            "Actors/Character/Animations/Weapon/GripRifleStraight/WpnFireSingleReady.hkx";
        for rel in unique.into_iter().chain([colliding]) {
            let source = mod_dir.join("source/Meshes").join(rel);
            std::fs::create_dir_all(source.parent().unwrap()).unwrap();
            std::fs::write(source, synthetic_hkx("hkaAnimationContainer")).unwrap();
        }

        let params = serde_json::json!({
            "source_game": "fo76",
            "target_game": "fo4",
            "target_version_id": "hk_2014.1.0-r1",
            "convert_all": true,
            "target_behaviors": [colliding.to_ascii_lowercase()],
        });
        let (report, _events) = run_convert_havok(params, mod_dir);

        assert_eq!(report.assets_written, 4);
        for rel in unique {
            assert!(mod_dir.join("data/Meshes").join(rel).exists(), "{rel}");
        }
        for rel in [
            "Actors/Character/Animations/FO76/Weapon/GatlingPlasma/WpnFireAutoReady.hkx",
            "Actors/Character/_1stPerson/Animations/FO76/GatlingPlasma/WpnFireAutoSighted.hkx",
            "Actors/Character/_1stPerson/Animations/FO76/AlienRifle/WpnFireSingleSighted.hkx",
        ] {
            assert!(!mod_dir.join("data/Meshes").join(rel).exists(), "{rel}");
        }
        assert!(mod_dir
            .join("data/Meshes/Actors/Character/Animations/FO76/Weapon/GripRifleStraight/WpnFireSingleReady.hkx")
            .exists());
        assert!(!mod_dir.join("data/Meshes").join(colliding).exists());
    }

    #[test]
    fn convert_all_includes_additional_root_with_primary_collision_precedence() {
        let tmp = tempfile::tempdir().unwrap();
        let mod_dir = tmp.path();
        let primary = mod_dir.join("source");
        let additional = mod_dir.join("extra");
        let collision_rel = "Meshes/Actors/Shared/collision.hkx";
        let additional_only_rel = "Meshes/Actors/Extra/only.hkx";
        for (root, rel, contents) in [
            (&primary, collision_rel, b"fnv-primary".as_slice()),
            (&additional, collision_rel, b"extra-collision".as_slice()),
            (&additional, additional_only_rel, b"extra-only".as_slice()),
        ] {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }

        let params = serde_json::json!({
            "source_game": "fnv",
            "target_game": "fo4",
            "convert_all": true,
            "target_behaviors": [],
            "additional_source_asset_roots": [additional],
        });
        let (report, _events) = run_convert_havok(params, mod_dir);

        assert_eq!(report.assets_written, 2);
        assert_eq!(
            source_vfs::read(mod_dir.join("data").join(collision_rel)).unwrap(),
            b"fnv-primary"
        );
        assert_eq!(
            source_vfs::read(mod_dir.join("data").join(additional_only_rel)).unwrap(),
            b"extra-only"
        );
    }

    #[test]
    fn source_hkx_enumeration_walks_every_subtree_with_direct_root_precedence() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let meshes = root.join("Meshes");
        for rel in [
            "UniqueBehaviors/BroZookaFX/brozookafx.hkx",
            "Actors/Bar/Behaviors/bar.hkx",
            "GenericBehaviors/baz.hkx",
            "Weapons/Foo/Foo.nif", // non-hkx, excluded
            "readme.txt",          // non-hkx, excluded
        ] {
            let p = meshes.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, b"x").unwrap();
        }

        let mut paths: Vec<String> = enumerate_source_hkx_assets(root)
            .into_iter()
            .map(|a| a.source_path)
            .collect();
        paths.sort();
        assert_eq!(
            paths,
            vec![
                "Meshes/Actors/Bar/Behaviors/bar.hkx".to_string(),
                "Meshes/GenericBehaviors/baz.hkx".to_string(),
                "Meshes/UniqueBehaviors/BroZookaFX/brozookafx.hkx".to_string(),
            ],
            "convert-all must enumerate UniqueBehaviors/GenericBehaviors too, not only Actors/"
        );

        let temp = tempfile::tempdir().unwrap();
        let primary = temp.path().join("primary");
        let secondary = temp.path().join("secondary");
        for (root, relative, contents) in [
            (
                &primary,
                "Meshes/Actors/Nested/shared.HKX",
                b"primary".as_slice(),
            ),
            (
                &secondary,
                "Meshes/Actors/Nested/shared.HKX",
                b"secondary".as_slice(),
            ),
            (
                &secondary,
                "Meshes/GenericBehaviors/only.hkx",
                b"only".as_slice(),
            ),
            (&primary, "Meshes/ignore.txt", b"ignore".as_slice()),
        ] {
            let path = root.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }
        let roots = vec![primary, secondary];
        let inventory = crate::source_inventory::SourceAssetInventory::default();
        let direct = enumerate_source_hkx_assets_from_roots(&roots);
        let from_inventory =
            enumerate_source_hkx_assets_from_roots_with_inventory(&roots, Some(&inventory));
        let project = |assets: Vec<HkxAsset>| {
            assets
                .into_iter()
                .map(|asset| (asset.source_path, asset.resolved_path, asset.asset_type))
                .collect::<Vec<_>>()
        };
        assert_eq!(project(from_inventory), project(direct));
    }

    #[test]
    fn attached_sink_registers_hkx_loose_output_when_disabled() {
        use crate::sinks::{Ba2ShardWriter, LooseSink, SinkSet, TerrainSidecarSink};

        let temp = tempfile::tempdir().unwrap();
        let src_hkx = temp
            .path()
            .join("source")
            .join("Meshes/actors/alien/animations/attack1.hkx");
        std::fs::create_dir_all(src_hkx.parent().unwrap()).unwrap();
        std::fs::write(&src_hkx, b"hkx passthrough bytes").unwrap();

        let mod_dir = temp.path().join("mod");
        let sink = std::sync::Arc::new(SinkSet {
            ba2: Some(Ba2ShardWriter::new(temp.path().join("spill")).unwrap()),
            loose: LooseSink {
                enabled: false,
                mod_root: mod_dir.clone(),
            },
            terrain: TerrainSidecarSink::default(),
        });
        let params = serde_json::json!({
            "source_game": "fo76",
            "target_game": "fo4",
            "target_version_id": "",
            "hkx_assets": [{
                "source_path": "Meshes/actors/alien/animations/attack1.hkx",
                "resolved_path": src_hkx.to_string_lossy(),
                "asset_type": "animation"
            }],
            "nif_assets": [],
            "target_behaviors": [],
            "asset_prefix": ""
        });

        let (report, _events) = run_convert_havok_with_sink(params, &mod_dir, sink.clone());

        assert_eq!(report.assets_written, 1);
        assert_eq!(report.warnings, 0);
        assert_eq!(report.items_failed, 0);
        assert!(
            mod_dir
                .join("data/Meshes/actors/alien/animations/attack1.hkx")
                .exists()
        );
        assert_eq!(
            sink.ba2.as_ref().unwrap().streamed_rel_paths(),
            vec!["meshes/actors/alien/animations/attack1.hkx"]
        );
    }

    #[test]
    fn setup_only_cloth_hkx_is_skipped_only_with_runtime_companion() {
        use crate::phase::{LogLevel, PhaseEvent};

        let temp = tempfile::tempdir().unwrap();
        let src_hkx = temp
            .path()
            .join("source")
            .join("Actors/Mirelurk/seaweed.hkx");
        let src_nif = temp
            .path()
            .join("source")
            .join("Actors/Mirelurk/seaweed.nif");
        std::fs::create_dir_all(src_hkx.parent().unwrap()).unwrap();
        std::fs::write(&src_hkx, synthetic_hkx("hclClothSetupContainer")).unwrap();
        write_runtime_cloth_nif(&src_nif);
        assert!(nif_has_runtime_cloth(&src_nif).expect("inspect runtime cloth NIF"));

        let mod_dir = temp.path().join("mod");
        let params = serde_json::json!({
            "source_game": "fo76",
            "target_game": "fo4",
            "target_version_id": "hk_2014.1.0-r1",
            "hkx_assets": [{
                "source_path": "Actors/Mirelurk/seaweed.hkx",
                "resolved_path": src_hkx.to_string_lossy(),
                "asset_type": "behavior"
            }],
            "nif_assets": [{
                "source_path": "Actors/Mirelurk/seaweed.nif",
                "resolved_path": src_nif.to_string_lossy()
            }],
            "target_behaviors": [],
            "asset_prefix": ""
        });

        let (report, events) = run_convert_havok(params.clone(), &mod_dir);

        assert_eq!(report.assets_written, 0);
        assert_eq!(report.warnings, 1);
        assert!(
            !mod_dir
                .join("data/Meshes/Actors/Mirelurk/seaweed.hkx")
                .exists()
        );
        assert!(events.iter().any(|event| matches!(
            event,
            PhaseEvent::Log {
                phase: "convert_havok",
                level: LogLevel::Warn,
                message,
            } if message.contains("HKX skipped setup-only cloth: Actors/Mirelurk/seaweed.hkx")
                && message.contains("companion NIF contains runtime BSClothExtraData")
        )));

        let second = src_hkx.with_file_name("replacement.hkx");
        let expected = synthetic_hkx("hclClothData");
        std::fs::write(&second, &expected).unwrap();
        let mut duplicate_params = params;
        duplicate_params["hkx_assets"].as_array_mut().unwrap().push(serde_json::json!({
            "source_path": "Actors/Mirelurk/seaweed.hkx",
            "resolved_path": second.to_string_lossy(),
            "asset_type": "behavior"
        }));
        let (report, _) = run_convert_havok(duplicate_params, &temp.path().join("duplicate"));
        assert_eq!(report.assets_written, 1);
        assert_eq!(report.warnings, 1);
        assert_eq!(report.items_failed, 0);
        let output = temp.path().join("duplicate/data/Meshes/Actors/Mirelurk/seaweed.hkx");
        assert_eq!(std::fs::read(output).unwrap(), expected);

        let temp = tempfile::tempdir().unwrap();
        let src_hkx = temp
            .path()
            .join("source")
            .join("Actors/Mirelurk/seaweed.hkx");
        std::fs::create_dir_all(src_hkx.parent().unwrap()).unwrap();
        std::fs::write(&src_hkx, synthetic_hkx("hclClothSetupContainer")).unwrap();

        let mod_dir = temp.path().join("mod");
        let params = serde_json::json!({
            "source_game": "fo76",
            "target_game": "fo4",
            "target_version_id": "hk_2014.1.0-r1",
            "hkx_assets": [{
                "source_path": "Actors/Mirelurk/seaweed.hkx",
                "resolved_path": src_hkx.to_string_lossy(),
                "asset_type": "behavior"
            }],
            "nif_assets": [],
            "target_behaviors": [],
            "asset_prefix": ""
        });

        let (report, events) = run_convert_havok(params, &mod_dir);

        assert_eq!(report.assets_written, 1);
        assert_eq!(report.warnings, 1);
        assert!(
            mod_dir
                .join("data/Meshes/Actors/Mirelurk/seaweed.hkx")
                .exists()
        );
        assert!(events.iter().any(|event| matches!(
            event,
            PhaseEvent::Log {
                phase: "convert_havok",
                level: LogLevel::Warn,
                message,
            } if message.contains("HKX setup-only cloth warning: Actors/Mirelurk/seaweed.hkx")
                && message.contains("no runtime companion NIF in conversion asset graph")
        )));
    }

    #[test]
    fn missing_or_invalid_hkx_counts_warnings_and_failures() {
        use crate::phase::{PhaseCtx, PhaseReport};
        use crate::run::{RunConfig, RunError, RunParams, create_run};
        use crate::game::Game;
        use std::sync::atomic::AtomicBool;

        let owned = create_run(RunParams {
            source: Game::Fo4,
            target: Game::Fo4,
            source_handle_id: 9999,
            target_handle_id: 9998,
            master_handle_ids: vec![],
            config: RunConfig {
                output_plugin_name: "Output.esp".into(),
                ..Default::default()
            },
        })
        .unwrap();

        let report = owned.with(|run| -> Result<PhaseReport, RunError> {
            let cancel = std::sync::Arc::new(AtomicBool::new(false));
            let params = serde_json::json!({
                "source_game": "fo76",
                "target_game": "fo4",
                "target_version_id": "hk_2014.1.0-r1",
                "hkx_assets": [
                    {
                        "source_path": "Meshes/Actors/Foo/Behavior.hkx",
                        "resolved_path": "/nonexistent/Behavior.hkx",
                        "asset_type": "behavior"
                    }
                ],
                "target_behaviors": [],
                "asset_prefix": ""
            });
            let source_dir = std::path::PathBuf::from("/nonexistent");
            let mod_dir = std::path::PathBuf::from("/nonexistent");
            let mut ctx = PhaseCtx {
                run,
                mod_path: &mod_dir,
                source_extracted_dir: &source_dir,
                target_extracted_dir: None,
                target_data_dir: None,
                params: &params,
                cancel: &cancel,
            };
            ConvertHavokPhase
                .run(&mut ctx)
                .map_err(|e| RunError::InvalidConfig(e.to_string()))
        })
        .unwrap();

        assert_eq!(report.assets_written, 0);
        assert_eq!(report.warnings, 1);
        drop(owned);

        use crate::phase::{LogLevel, PhaseEvent};

        let temp = tempfile::tempdir().unwrap();
        let src_hkx = temp.path().join("source").join("Meshes/Actors/Foo/bad.hkx");
        std::fs::create_dir_all(src_hkx.parent().unwrap()).unwrap();
        std::fs::write(&src_hkx, b"not hkx").unwrap();

        let mod_dir = temp.path().join("mod");
        let params = serde_json::json!({
            "source_game": "fo76",
            "target_game": "fo4",
            "target_version_id": "hk_2014.1.0-r1",
            "hkx_assets": [{
                "source_path": "Meshes/Actors/Foo/bad.hkx",
                "resolved_path": src_hkx.to_string_lossy(),
                "asset_type": "behavior"
            }],
            "nif_assets": [],
            "target_behaviors": [],
            "asset_prefix": ""
        });

        let (report, events) = run_convert_havok(params, &mod_dir);

        assert_eq!(report.assets_written, 0);
        assert_eq!(report.warnings, 1);
        assert_eq!(report.items_failed, 1);
        assert!(events.iter().any(|event| matches!(
            event,
            PhaseEvent::Log {
                phase: "convert_havok",
                level: LogLevel::Error,
                message,
            } if message.contains("HKX failed: Meshes/Actors/Foo/bad.hkx")
        )));
    }

    #[test]
    fn hkx_job_keys_cover_the_remap_rig_bones_and_the_existing_flag() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("clip.hkx");
        std::fs::write(&source, b"hkx").unwrap();
        let job = |bones: Option<(&[&str], &[&str])>, existing: bool| HkxJob {
            source_path: "meshes/actors/supermutant/animations/clip.hkx".into(),
            source: source.clone(),
            at: DataPath::new("Meshes/Actors/SuperMutant/Animations/clip.hkx").unwrap(),
            existing,
            version: Some("hk_2014".into()),
            fo76_to_fo4: true,
            rewrite_spline: false,
            rig_bones: bones.map(|(source, target)| {
                Arc::new(havok_native::convert::fo76::Fo76RigBones {
                    source: source.iter().map(|s| s.to_string()).collect(),
                    target: target.iter().map(|s| s.to_string()).collect(),
                })
            }),
            input_bytes: 3,
        };
        let base = job(Some((&["Root", "Pelvis"], &["Root", "Pelvis"])), false).key();
        assert_eq!(base, job(Some((&["Root", "Pelvis"], &["Root", "Pelvis"])), false).key());
        assert_ne!(base, job(Some((&["Root", "Pelvis"], &["Pelvis", "Root"])), false).key(), "the target rig's bone order");
        assert_ne!(base, job(None, false).key());
        assert_ne!(base, job(Some((&["Root", "Pelvis"], &["Root", "Pelvis"])), true).key());
    }
}
